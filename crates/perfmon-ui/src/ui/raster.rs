//! Anti-aliased line drawing into a reusable pixel buffer.
//!
//! Direct2D's software renderer needs about 40 ms for fifty 300-point lines.
//! Lines over time never double back, so drawing them here is much cheaper;
//! Direct2D then shows the result as a single bitmap.

use crate::ui::geometry::{Color, Pt};

#[derive(Default)]
pub struct Raster {
    width: usize,
    height: usize,
    /// Columns before this one are finished; drawing leaves them alone.
    first: usize,
    /// Opaque BGRA, column by column: lines over time are mostly steep, so
    /// that is the order in which memory is touched.
    pixels: Vec<u32>,
    /// How much of each pixel the current line covers, column by column from
    /// `first` on.
    coverage: Vec<u8>,
    /// Rows touched by the current line in each column.
    spans: Vec<(u32, u32)>,
}

const UNTOUCHED: (u32, u32) = (u32::MAX, 0);

impl Raster {
    /// Clears the picture, reallocating only when its size changes.
    pub fn reset(&mut self, width: usize, height: usize, background: Color) {
        if (self.width, self.height) != (width, height) {
            (self.width, self.height) = (width, height);
            self.pixels = vec![0; width * height];
            self.spans = vec![UNTOUCHED; width];
        }
        self.draw_from(0);
        self.pixels.fill(background.bgrx());
    }

    /// Moves the picture `by` columns to the left and clears it from column
    /// `first` on, which is where drawing then happens.
    pub fn scroll(&mut self, by: usize, first: usize, background: Color) {
        let by = by.min(self.width);
        self.draw_from(first.min(self.width - by));
        self.pixels.copy_within(by * self.height.., 0);
        self.pixels[self.first * self.height..].fill(background.bgrx());
    }

    fn draw_from(&mut self, first: usize) {
        self.first = first;
        let cells = (self.width - first) * self.height;
        if self.coverage.capacity() > 2 * cells {
            // Scrolling needs far less than a whole picture did.
            self.coverage = Vec::new();
        }
        self.coverage.resize(cells, 0);
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Writes the rows from `top` to `rows`, turning columns back into rows.
    pub fn copy_rows(&self, top: usize, rows: &mut [u32]) {
        let count = rows.len() / self.width.max(1);
        let columns = self.pixels.chunks_exact(self.height.max(1));
        for (x, column) in columns.enumerate() {
            for (y, pixel) in column[top..top + count].iter().enumerate() {
                rows[y * self.width + x] = *pixel;
            }
        }
    }

    pub fn horizontal(&mut self, y: f32, color: Color) {
        let y = y.floor();
        if y >= 0.0 && (y as usize) < self.height {
            let row = self.pixels.iter_mut().skip(y as usize);
            row.step_by(self.height)
                .skip(self.first)
                .for_each(|pixel| *pixel = color.bgrx());
        }
    }

    pub fn vertical(&mut self, x: f32, color: Color) {
        let x = x.floor();
        if x >= self.first as f32 && (x as usize) < self.width {
            let start = x as usize * self.height;
            self.pixels[start..start + self.height].fill(color.bgrx());
        }
    }

    /// Tints whole columns with a translucent colour.
    pub fn band(&mut self, from: f32, to: f32, color: Color) {
        let from = from.round().clamp(self.first as f32, self.width as f32) as usize;
        let to = to.round().clamp(0.0, self.width as f32) as usize;
        if from >= to {
            return;
        }
        for pixel in &mut self.pixels[from * self.height..to * self.height] {
            *pixel = blend(*pixel, color.bgrx(), color.a);
        }
    }

    /// Draws one line with round joins and ends. A single point is a dot.
    pub fn line(&mut self, points: &[Pt], width: f32, color: Color) {
        if let [point] = points {
            self.segment(*point, *point, width);
        }
        for pair in points.windows(2) {
            self.segment(pair[0], pair[1], width);
        }
        self.flush(color.bgrx());
    }

    fn segment(&mut self, a: Pt, b: Pt, width: f32) {
        // Coverage falls from one to zero across the pixel at the edge.
        let reach = width / 2.0 + 0.5;
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let length = dx.hypot(dy);
        if !length.is_finite() {
            return;
        }
        let (ux, uy) = if length > 1e-6 {
            (dx / length, dy / length)
        } else {
            (1.0, 0.0)
        };
        let clamp = |v: f32, limit: usize| v.clamp(0.0, limit as f32) as usize;
        let first = clamp((a.x.min(b.x) - reach).floor(), self.width);
        let last = clamp((a.x.max(b.x) + reach).ceil(), self.width);
        for column in first.max(self.first)..last {
            let px = column as f32 + 0.5 - a.x;
            let (mut low, mut high) = (dy.min(0.0) - reach, dy.max(0.0) + reach);
            if ux.abs() > 1e-4 {
                let middle = px * uy / ux;
                low = low.max(middle - reach / ux.abs());
                high = high.min(middle + reach / ux.abs());
            }
            let top = clamp((a.y + low).floor(), self.height);
            let bottom = clamp((a.y + high).ceil(), self.height);
            if top >= bottom {
                continue;
            }
            let span = &mut self.spans[column];
            *span = (span.0.min(top as u32), span.1.max(bottom as u32));
            let start = (column - self.first) * self.height;
            let cells = &mut self.coverage[start + top..start + bottom];
            // Beyond either end the nearest point is the end itself. In
            // between, the distance changes by the same step on every row.
            let ends = if uy.abs() > 1e-6 {
                let (p, q) = (-px * ux / uy, (length - px * ux) / uy);
                (p.min(q), p.max(q))
            } else if (0.0..=length).contains(&(px * ux)) {
                (f32::MIN, f32::MAX)
            } else {
                (f32::MAX, f32::MAX)
            };
            let row_at = |py: f32| clamp((a.y + py - 0.5).ceil(), self.height).clamp(top, bottom);
            let (from, to) = (row_at(ends.0), row_at(ends.1));
            let round = |row: usize| {
                let py = row as f32 + 0.5 - a.y;
                // The nearer end, avoiding the much slower `hypot`.
                let (qx, qy) = (px - dx, py - dy);
                coverage(reach - (px * px + py * py).min(qx * qx + qy * qy).sqrt())
            };
            let (before, rest) = cells.split_at_mut(from - top);
            let (between, after) = rest.split_at_mut(to - from);
            for (row, cell) in (top..).zip(before) {
                *cell = (*cell).max(round(row));
            }
            for (row, cell) in (to..).zip(after) {
                *cell = (*cell).max(round(row));
            }
            let offset = px * uy - (from as f32 + 0.5 - a.y) * ux;
            ramps(between, reach, offset, -ux);
        }
    }

    /// Paints the covered pixels and forgets the line.
    fn flush(&mut self, color: u32) {
        for (column, span) in self.spans.iter_mut().enumerate() {
            let (top, bottom) = std::mem::replace(span, UNTOUCHED);
            if top >= bottom {
                continue;
            }
            let start = column * self.height;
            let range = start + top as usize..start + bottom as usize;
            let skipped = self.first * self.height;
            let cells = &mut self.coverage[range.start - skipped..range.end - skipped];
            for (pixel, covered) in self.pixels[range].iter_mut().zip(&*cells) {
                *pixel = blend(*pixel, color, *covered);
            }
            cells.fill(0);
        }
    }
}

fn coverage(depth: f32) -> u8 {
    (depth.clamp(0.0, 1.0) * 255.0) as u8
}

/// Covers a column of a straight edge-to-edge stroke, where the signed distance
/// from its centre starts at `offset` and grows by `step` per row. Fixed point
/// keeps this, the busiest loop in the program, to a few integer operations.
/// Distances stay within a few pixels because `segment` skips the rest.
fn ramps(cells: &mut [u8], reach: f32, offset: f32, step: f32) {
    const ONE: f32 = (255 << 16) as f32;
    let fixed = |v: f32| (v * ONE) as i32;
    let (reach, step, mut distance) = (fixed(reach), fixed(step), fixed(offset));
    for cell in cells {
        let covered = ((reach - distance.abs()) >> 16).clamp(0, 255) as u8;
        *cell = (*cell).max(covered);
        distance = distance.wrapping_add(step);
    }
}

/// Mixes two opaque pixels, handling two channels per multiplication.
fn blend(under: u32, over: u32, alpha: u8) -> u32 {
    const PAIR: u32 = 0x00ff_00ff;
    let a = u32::from(alpha) + u32::from(alpha >> 7);
    let mix = |u: u32, o: u32| ((u * (256 - a) + o * a) >> 8) & PAIR;
    mix(under & PAIR, over & PAIR) | mix((under >> 8) & PAIR, (over >> 8) & PAIR) << 8
}

#[cfg(test)]
mod tests {
    use crate::ui::geometry::pt;

    use super::*;

    const BLACK: Color = Color::hex(0);
    const WHITE: Color = Color::hex(0xff_ffff);

    fn draw(points: &[Pt], width: f32) -> Raster {
        let mut raster = Raster::default();
        raster.reset(40, 40, BLACK);
        raster.line(points, width, WHITE);
        raster
    }

    /// The ink in the picture, in fully covered pixels.
    fn ink(raster: &Raster) -> f32 {
        let blue = |p: &u32| (p & 0xff) as f32 / 255.0;
        raster.pixels.iter().map(blue).sum()
    }

    #[test]
    fn ink_matches_length_times_width_at_any_angle() {
        for end in [pt(35.0, 5.0), pt(35.0, 35.0), pt(5.0, 35.0), pt(12.0, 35.0)] {
            let raster = draw(&[pt(5.0, 5.0), end], 2.0);
            let length = (end.x - 5.0).hypot(end.y - 5.0);
            // The round ends add a disc.
            let expected = length * 2.0 + std::f32::consts::PI;
            let ink = ink(&raster);
            assert!((ink / expected - 1.0).abs() < 0.05, "{ink} vs {expected}");
        }
    }

    #[test]
    fn joins_are_not_painted_twice_and_lines_do_not_leak() {
        let whole = draw(&[pt(5.0, 5.3), pt(35.0, 20.3)], 1.6);
        let split = draw(&[pt(5.0, 5.3), pt(20.0, 12.8), pt(35.0, 20.3)], 1.6);
        assert!((ink(&whole) - ink(&split)).abs() < 0.5);
        let mut raster = split;
        raster.reset(40, 40, BLACK);
        raster.line(&[], 1.0, WHITE);
        assert_eq!(ink(&raster), 0.0);
    }

    #[test]
    fn a_scrolled_picture_equals_a_fresh_one() {
        const SHIFT: usize = 7;
        let points: Vec<_> = (0..12u8)
            .map(|i| pt(f32::from(i) * 5.0, f32::from(i * 13 % 37)))
            .collect();
        let moved: Vec<_> = points.iter().map(|p| pt(p.x - SHIFT as f32, p.y)).collect();
        let decorate = |raster: &mut Raster, shift: f32| {
            raster.vertical(38.0 - shift, WHITE);
            raster.horizontal(20.0, WHITE);
            raster.band(20.0 - shift, 45.0 - shift, Color::hex(0xff_0000));
        };
        let mut scrolled = Raster::default();
        scrolled.reset(40, 40, BLACK);
        decorate(&mut scrolled, 0.0);
        // The line ended here when the first picture was made.
        scrolled.line(&points[..8], 2.0, WHITE);
        scrolled.scroll(SHIFT, 35 - SHIFT - 3, BLACK);
        decorate(&mut scrolled, SHIFT as f32);
        scrolled.line(&moved, 2.0, WHITE);
        let mut fresh = Raster::default();
        fresh.reset(40, 40, BLACK);
        decorate(&mut fresh, SHIFT as f32);
        fresh.line(&moved, 2.0, WHITE);
        assert!(scrolled.pixels == fresh.pixels);
    }

    #[test]
    fn rows_come_out_the_right_way_round() {
        let mut raster = Raster::default();
        raster.reset(5, 4, BLACK);
        raster.vertical(3.0, WHITE);
        raster.horizontal(2.0, WHITE);
        let mut rows = [0; 10];
        raster.copy_rows(1, &mut rows);
        let lit = rows.map(|p| p & 0xff != 0);
        assert_eq!(lit[..5], [false, false, false, true, false]);
        assert_eq!(lit[5..], [true; 5]);
    }

    #[test]
    fn far_away_points_are_clipped() {
        // Passes through the middle of the picture, almost upright.
        let raster = draw(&[pt(-50.0, 1e6), pt(90.0, -1e6), pt(200.0, 20.0)], 3.0);
        assert!(ink(&raster) > 0.0);
        assert!(raster.pixels.iter().all(|p| p >> 24 == 255));
    }
}
