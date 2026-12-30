//! The scrolling multi-series graph.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

use perfmon_pdh::{Alert, Resource, Snapshot};

use crate::{
    alerting, format,
    profile::{GraphSettings, YAxis},
    ui::{
        canvas::{Align, Font},
        geometry::{Color, Pt, Rect, pt},
        raster::Raster,
        series::{self, View},
        theme::Theme,
        widgets::{TipLine, Ui, id},
    },
};

const MAX_TOOLTIP_ROWS: usize = 12;
const TOOLTIP_PROCESSES: usize = 4;
/// The least time that can be zoomed into, in seconds.
const MIN_SPAN: f64 = 0.5;
/// How much closer one notch of the wheel zooms.
const NOTCH: f64 = 1.23;
const TIME_STEPS: [f64; 19] = [
    0.1, 0.5, 1.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0,
    21_600.0, 43_200.0, 86_400.0, 604_800.0,
];
const TIME_HEIGHT: f32 = 20.0;

pub struct Input<'a> {
    pub views: &'a [View<'a>],
    pub snapshot: &'a Snapshot,
    pub settings: &'a GraphSettings,
    pub selected: Option<&'a str>,
    pub pinned: Option<f64>,
    /// The whole time range on offer; zooming narrows it.
    pub range: (f64, f64),
    /// Zooming and panning only make sense while the graph stands still.
    pub still: bool,
}

#[derive(Default)]
pub struct Graph {
    zoom: Option<(f64, f64)>,
    /// Where a drag began, and what was in view then.
    drag: Option<(f32, (f64, f64))>,
    raster: Raster,
    /// What `raster` shows, so that moving the pointer is cheap and a new sample
    /// only takes a little drawing at the right.
    drawn: Option<Picture>,
    // Reused by every frame.
    points: Vec<[f64; 2]>,
    runs: Vec<Range<usize>>,
    strokes: Vec<Stroke>,
    line: Vec<Pt>,
}

#[derive(Clone, Copy, PartialEq)]
struct Picture {
    /// Identifies everything but the time.
    style: u64,
    /// The time at the right edge, in columns of pixels.
    column: i64,
    /// The time of the newest sample.
    newest: f64,
}

struct Stroke {
    runs: Range<usize>,
    color: Color,
    width: f32,
}

pub(super) struct Marks {
    pub values: Vec<f64>,
    pub step: f64,
}

/// Relates time to horizontal position.
#[derive(Clone, Copy)]
struct TimeAxis {
    from: f64,
    to: f64,
    left: f32,
    width: f32,
}

impl TimeAxis {
    fn x(&self, t: f64) -> f32 {
        self.left + ((t - self.from) / (self.to - self.from)) as f32 * self.width
    }

    fn time(&self, x: f32) -> f64 {
        self.from + f64::from((x - self.left) / self.width) * (self.to - self.from)
    }
}

impl Graph {
    pub fn reset_zoom(&mut self) {
        self.zoom = None;
    }

    pub fn is_zoomed(&self) -> bool {
        self.zoom.is_some()
    }

    /// Draws the graph and returns the moment that was clicked, if any.
    pub fn show(&mut self, ui: &mut Ui, area: Rect, input: &Input<'_>) -> Option<f64> {
        if !input.still {
            self.zoom = None;
        }
        let theme = ui.theme();
        let visible: Vec<&View<'_>> = input.views.iter().filter(|v| v.style.visible).collect();
        let selected = visible
            .iter()
            .copied()
            .find(|v| Some(v.key.as_str()) == input.selected);
        let view = self.zoom.unwrap_or(input.range);
        let bucket = (view.1 - view.0) / f64::from(area.width().max(1.0));
        let (low, high) = self.collect(&visible, selected, view, bucket, theme);
        let (bottom, top) = y_range(input.settings, low, high);

        // The labels decide how much room is left for the graph.
        let height = area.height() - TIME_HEIGHT;
        let marks = value_marks((bottom, top), height);
        let scale = selected.map_or(1.0, |v| v.style.scale());
        let labels = |scale: f64| {
            let label = |v: &f64| format::axis_number(v / scale, marks.step / scale);
            marks.values.iter().map(label).collect::<Vec<_>>()
        };
        let left = labels(1.0);
        let right = selected
            .filter(|_| scale != 1.0)
            .map(|v| (v, labels(scale)));
        let widest = |ui: &mut Ui, labels: &[String]| {
            let widths = labels.iter().map(|l| ui.canvas.text_width(l, Font::Small));
            widths.fold(0.0, f32::max).ceil() + 8.0
        };
        let mut plot = area;
        plot.bottom -= TIME_HEIGHT;
        let left_labels = plot.cut_left(widest(ui, &left).max(34.0));
        let right_labels = right.as_ref().map(|(_, labels)| {
            let width = widest(ui, labels).max(34.0);
            plot.cut_right(width + 16.0)
        });
        plot.left = ui.canvas.snap(plot.left);
        plot.top = ui.canvas.snap(plot.top);
        if plot.width() < 20.0 || plot.height() < 20.0 {
            return None;
        }
        let y = |v: f64| plot.bottom - ((v - bottom) / (top - bottom)) as f32 * plot.height();
        // Whole columns, so that the picture can be scrolled.
        let columns = f64::from(plot.width() * ui.canvas.scale()).round();
        let ((from, to), column) = whole_columns(view, columns);
        let axis = TimeAxis {
            from,
            to,
            left: plot.left,
            width: plot.width(),
        };
        let times = time_marks((from, to), plot.width());

        let picture = Picture {
            style: self.fingerprint(input, &visible, plot, (bottom, top), ui),
            column,
            newest: input.range.1,
        };
        if self.drawn != Some(picture) {
            let oldest = visible.iter().filter_map(|v| v.series.samples.first());
            let oldest = oldest.map(|s| s.t).fold(f64::INFINITY, f64::min);
            let scroll = self.drawn.and_then(|drawn| {
                let by = scrolled(drawn, picture, columns, oldest)?;
                // A band reaches half an interval either side of its sample.
                let interval = input.snapshot.interval.as_secs_f64();
                let since = drawn.newest - 1.5 * interval;
                let first = (axis.x(since) - plot.left - 4.0) * ui.canvas.scale();
                Some((by, first.max(0.0) as usize))
            });
            self.drawn = Some(picture);
            self.rasterize(ui, plot, &axis, y, &times, &marks, scroll);
            let source = selected.as_slice();
            let sources = if source.is_empty() { &visible } else { source };
            if input.settings.anomaly_bands {
                let pixels = ui.canvas.scale();
                let interval = input.snapshot.interval.as_secs_f64();
                for (start, end) in bands(sources, interval, (from, to)) {
                    let x = |t| (axis.x(t) - plot.left) * pixels;
                    self.raster.band(x(start), x(end), theme.anomaly);
                }
            }
            self.draw_lines(ui, plot, &axis, y);
        }
        ui.canvas.plot(plot, &self.raster);

        let weak = theme.text_weak;
        for (value, label) in marks.values.iter().zip(&left) {
            let mut place = left_labels.centered(left_labels.width(), 16.0);
            place.right -= 6.0;
            let at = y(*value);
            (place.top, place.bottom) = (at - 8.0, at + 8.0);
            ui.canvas
                .text(place, label, Font::Small, weak, Align::Right);
        }
        if let (Some((view, labels)), Some(mut room)) = (&right, right_labels) {
            let title = room.cut_right(16.0);
            for (value, label) in marks.values.iter().zip(labels) {
                let at = y(*value);
                let place = Rect::new(room.left + 6.0, at - 8.0, room.width(), 16.0);
                ui.canvas.text(place, label, Font::Small, weak, Align::Left);
            }
            let (center, length) = (title.center(), title.height());
            let color = view.style.color;
            let name = view.short_name();
            ui.canvas
                .text_upwards(center, length, &name, Font::Small, color);
        }
        for t in &times.values {
            let place = Rect::new(axis.x(*t) - 45.0, plot.bottom + 3.0, 90.0, 16.0);
            let label = format::axis_time(*t, times.step);
            ui.canvas
                .text(place, &label, Font::Small, weak, Align::Center);
        }

        let response = ui.touch(id("graph"), plot);
        if input.still {
            self.navigate(ui, plot, response.held, response.hovered, input.range);
        }
        for alert in shown_alerts(input.snapshot, &visible) {
            if (from..=to).contains(&alert.t) {
                let x = axis.x(alert.t);
                let color = theme.error;
                ui.canvas
                    .line(pt(x, plot.top), pt(x, plot.bottom), 1.0, color.alpha(170));
                let flag = Rect::new(x, plot.top, 9.0, 7.0);
                ui.canvas.fill(flag, color);
            }
        }
        if let Some(t) = input.pinned.filter(|t| (from..=to).contains(t)) {
            let x = axis.x(t);
            let ends = (pt(x, plot.top), pt(x, plot.bottom));
            ui.canvas.line(ends.0, ends.1, 1.5, theme.accent);
            let (align, left) = if x > plot.center().x {
                (Align::Right, x - 105.0)
            } else {
                (Align::Left, x + 5.0)
            };
            let place = Rect::new(left, plot.top + 4.0, 100.0, 16.0);
            let label = format::time(t);
            ui.canvas
                .text(place, &label, Font::Small, theme.accent, align);
        }

        let pointer = ui.input.pointer.filter(|_| response.hovered)?;
        if ui.any_popup() || (response.held && ui.is_dragged()) {
            return None;
        }
        let at = axis.time(pointer.x);
        let t = nearest_moment(&visible, at)?;
        let x = axis.x(t);
        ui.push_clip(plot.inset(-4.0, -4.0));
        ui.canvas
            .line(pt(x, plot.top), pt(x, plot.bottom), 1.0, theme.text_weak);
        let tolerance = tolerance(input.snapshot);
        for view in &visible {
            if let Some(sample) = series::nearest_sample(&view.series.samples, t)
                && (sample.t - t).abs() <= tolerance
                && let Some(value) = sample.value
            {
                let position = pt(axis.x(sample.t), y(value * view.style.scale()));
                if plot.inset(-3.0, -3.0).contains(position) {
                    ui.canvas.dot(position, 4.5, theme.graph);
                    ui.canvas.dot(position, 3.5, view.style.color);
                }
            }
        }
        ui.pop_clip();
        ui.tip(pointer, explain(input.snapshot, &visible, selected, t));
        response.clicked.then_some(t)
    }

    /// Gathers the visible lines and returns their lowest and highest value.
    /// The selected line comes last so that it is drawn on top.
    fn collect(
        &mut self,
        visible: &[&View<'_>],
        selected: Option<&View<'_>>,
        (from, to): (f64, f64),
        bucket: f64,
        theme: &Theme,
    ) -> (f64, f64) {
        self.points.clear();
        self.runs.clear();
        self.strokes.clear();
        let is_selected = |v: &View<'_>| selected.is_some_and(|s| s.key == v.key);
        let others = visible.iter().filter(|v| !is_selected(v));
        for view in others.copied().chain(selected) {
            let (color, width) = match (is_selected(view), selected.is_some()) {
                (true, _) => (view.style.color, 3.0),
                (false, true) => (theme.dimmed(view.style.color), 1.2),
                (false, false) => (view.style.color, 1.6),
            };
            let samples = &view.series.samples;
            let samples = &samples[series::window(samples, from, to)];
            let start = self.runs.len();
            let scale = view.style.scale();
            series::segments(samples, scale, bucket, &mut self.points, &mut self.runs);
            let runs = start..self.runs.len();
            self.strokes.push(Stroke { runs, color, width });
        }
        let start = (f64::INFINITY, f64::NEG_INFINITY);
        self.points.iter().fold(start, |(low, high), point| {
            (low.min(point[1]), high.max(point[1]))
        })
    }

    fn fingerprint(
        &self,
        input: &Input<'_>,
        visible: &[&View<'_>],
        plot: Rect,
        y: (f64, f64),
        ui: &Ui,
    ) -> u64 {
        let mut hash = DefaultHasher::new();
        ui.dark.hash(&mut hash);
        ui.canvas.scale().to_bits().hash(&mut hash);
        input.settings.anomaly_bands.hash(&mut hash);
        for v in [plot.left, plot.top, plot.right, plot.bottom] {
            v.to_bits().hash(&mut hash);
        }
        self.zoom.is_some().hash(&mut hash);
        let (from, to) = self.zoom.unwrap_or(input.range);
        // Rounded because the ends of a moving range are not exact.
        for v in [((to - from) * 1e4).round(), y.0, y.1] {
            v.to_bits().hash(&mut hash);
        }
        input.selected.hash(&mut hash);
        for view in visible {
            view.key.hash(&mut hash);
            view.style.color.hash(&mut hash);
            view.style.scale().to_bits().hash(&mut hash);
        }
        hash.finish()
    }

    /// Starts a new picture with the grid, or moves the old one by a number of
    /// columns and continues it from another.
    #[allow(clippy::too_many_arguments)]
    fn rasterize(
        &mut self,
        ui: &Ui,
        plot: Rect,
        axis: &TimeAxis,
        y: impl Fn(f64) -> f32,
        times: &Marks,
        values: &Marks,
        scroll: Option<(usize, usize)>,
    ) {
        let theme = ui.theme();
        let pixels = ui.canvas.scale();
        let width = (plot.width() * pixels).round() as usize;
        let height = (plot.height() * pixels).round() as usize;
        match scroll {
            Some((by, first)) => self.raster.scroll(by, first, theme.graph),
            None => self.raster.reset(width, height, theme.graph),
        }
        for t in &times.values {
            let x = (axis.x(*t) - plot.left) * pixels;
            self.raster.vertical(x, theme.line);
        }
        for value in &values.values {
            let y = (y(*value) - plot.top) * pixels;
            self.raster
                .horizontal(y.min(height as f32 - 1.0), theme.line);
        }
    }

    fn draw_lines(&mut self, ui: &Ui, plot: Rect, axis: &TimeAxis, y: impl Fn(f64) -> f32) {
        let pixels = ui.canvas.scale();
        for stroke in &self.strokes {
            for run in &self.runs[stroke.runs.clone()] {
                self.line.clear();
                let points = self.points[run.clone()].iter();
                self.line.extend(points.map(|p| {
                    let (x, y) = (axis.x(p[0]) - plot.left, y(p[1]) - plot.top);
                    pt(x * pixels, y * pixels)
                }));
                let width = if self.line.len() == 1 {
                    2.0 * stroke.width + 1.0
                } else {
                    stroke.width
                };
                self.raster.line(&self.line, width * pixels, stroke.color);
            }
        }
    }

    /// Drag to pan, wheel to zoom around the pointer, double-click to reset.
    fn navigate(&mut self, ui: &mut Ui, plot: Rect, held: bool, hovered: bool, full: (f64, f64)) {
        let before = self.zoom;
        let view = self.zoom.unwrap_or(full);
        let Some(pointer) = ui.input.pointer else {
            return;
        };
        if hovered && ui.input.double {
            self.zoom = None;
        } else if hovered && ui.input.wheel != 0.0 {
            let share = f64::from((pointer.x - plot.left) / plot.width());
            let factor = NOTCH.powf(f64::from(ui.input.wheel));
            self.zoom = zoomed(view, full, share, factor);
            self.drag = None;
        } else if held {
            let (start, view) = *self.drag.get_or_insert((pointer.x, view));
            if ui.is_dragged() {
                let share = f64::from((pointer.x - start) / plot.width());
                self.zoom = panned(view, full, share);
            }
        }
        if !held || ui.input.released {
            self.drag = None;
        }
        // The picture above was drawn before the view changed.
        if self.zoom != before {
            ui.redraw();
        }
    }
}

/// Moves a view later by less than a column so that it ends on a whole one.
/// Also returns which column that is, counted from the epoch.
fn whole_columns((from, to): (f64, f64), columns: f64) -> ((f64, f64), i64) {
    let span = ((to - from) * 1e4).round() / 1e4;
    if span <= 0.0 {
        return ((from, to), 0);
    }
    let column = (to * columns / span).ceil();
    let to = column * span / columns;
    ((to - span, to), column as i64)
}

/// How many columns `old` must move to become the start of `new`, unless
/// starting afresh is necessary. `oldest` is the time of the oldest sample.
fn scrolled(old: Picture, new: Picture, columns: f64, oldest: f64) -> Option<usize> {
    let by = usize::try_from(new.column - old.column).ok()?;
    // After clearing the graph, no sample in the picture exists any more.
    let continues = old.style == new.style && oldest <= old.newest && old.newest <= new.newest;
    (continues && (by as f64) < columns).then_some(by)
}

/// Zooms by `factor` around the point at `share` of the width.
fn zoomed((from, to): (f64, f64), full: (f64, f64), share: f64, factor: f64) -> Option<(f64, f64)> {
    let span = to - from;
    let anchor = from + share * span;
    let factor = factor.clamp(span / (full.1 - full.0), (span / MIN_SPAN).max(1.0));
    let from = anchor - (anchor - from) / factor;
    inside((from, from + span / factor), full)
}

fn panned((from, to): (f64, f64), full: (f64, f64), share: f64) -> Option<(f64, f64)> {
    let shift = share * (to - from);
    inside((from - shift, to - shift), full)
}

/// Keeps the view inside the data. `None` means everything is in view.
fn inside((from, to): (f64, f64), full: (f64, f64)) -> Option<(f64, f64)> {
    let whole = full.1 - full.0;
    let span = (to - from).min(whole);
    let from = from.clamp(full.0, full.1 - span);
    (span < whole * 0.999).then_some((from, from + span))
}

/// How far apart readings may be and still count as the same moment.
pub fn tolerance(snapshot: &Snapshot) -> f64 {
    (snapshot.interval.as_secs_f64() * 0.75).max(0.05)
}

/// The time of the sample closest to `at` in any of the views.
fn nearest_moment(views: &[&View<'_>], at: f64) -> Option<f64> {
    let times = views
        .iter()
        .filter_map(|v| Some(series::nearest_sample(&v.series.samples, at)?.t));
    times.min_by(|a, b| (a - at).abs().total_cmp(&(b - at).abs()))
}

/// Merged anomalous stretches, each at least one sample wide.
fn bands(views: &[&View<'_>], interval: f64, (from, to): (f64, f64)) -> Vec<(f64, f64)> {
    let half = interval / 2.0;
    let mut bands: Vec<_> = views
        .iter()
        .flat_map(|v| series::anomalies(&v.series.samples))
        .map(|a| (a.start - half, a.end + half))
        .filter(|b| b.1 >= from && b.0 <= to)
        .collect();
    bands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for band in bands {
        match merged.last_mut() {
            Some(last) if band.0 <= last.1 => last.1 = last.1.max(band.1),
            _ => merged.push(band),
        }
    }
    merged
}

pub(super) fn y_range(settings: &GraphSettings, low: f64, high: f64) -> (f64, f64) {
    if settings.y_axis == YAxis::Fixed || low > high {
        // Headroom keeps a line at the limit, and its label, in sight.
        let headroom = 0.03 * (settings.y_max - settings.y_min);
        return (settings.y_min, settings.y_max + headroom);
    }
    let low = low.min(0.0);
    let span = high - low;
    let span = if span > 0.0 { span } else { 1.0 };
    let below = if low < 0.0 { 0.05 * span } else { 0.0 };
    (low - below, low + span * 1.05)
}

/// Marks on round values, spaced so that their labels are easy to tell apart.
pub(super) fn value_marks((low, high): (f64, f64), height: f32) -> Marks {
    let wanted = (high - low) * 40.0 / f64::from(height.max(1.0));
    let power = 10f64.powf(wanted.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * power)
        .find(|s| *s >= wanted)
        .unwrap_or(10.0 * power);
    let first = (low / step - 1e-9).ceil() as i64;
    let last = (high / step + 1e-9).floor() as i64;
    Marks {
        values: (first..=last).map(|i| i as f64 * step).collect(),
        step,
    }
}

/// Marks on round local times, spaced so that their labels fit.
fn time_marks((from, to): (f64, f64), width: f32) -> Marks {
    let wanted = (to - from) * 90.0 / f64::from(width.max(1.0));
    let last = TIME_STEPS[TIME_STEPS.len() - 1];
    let step = TIME_STEPS.into_iter().find(|s| *s >= wanted);
    let step = step.unwrap_or_else(|| (wanted / last).ceil() * last);
    let offset = format::utc_offset(to);
    let first = ((from + offset) / step).ceil() as i64;
    let end = ((to + offset) / step).floor() as i64;
    Marks {
        values: (first..=end).map(|i| i as f64 * step - offset).collect(),
        step,
    }
}

/// What the tooltip says about a moment.
/// The alerts on counters that are drawn.
fn shown_alerts<'a>(
    snapshot: &'a Snapshot,
    views: &'a [&View<'_>],
) -> impl Iterator<Item = &'a Alert> {
    let drawn = |a: &&Alert| views.iter().any(|v| v.series.id == a.series);
    snapshot.alerts.iter().map(|a| &**a).filter(drawn)
}

fn explain(
    snapshot: &Snapshot,
    views: &[&View<'_>],
    focus: Option<&View<'_>>,
    t: f64,
) -> Vec<TipLine> {
    let tolerance = tolerance(snapshot);
    let mut lines = vec![TipLine::Strong(format::date_time(t))];
    for alert in shown_alerts(snapshot, views) {
        if (alert.t - t).abs() <= tolerance {
            lines.push(TipLine::Text(format!("Alert: {}", alerting::title(alert))));
        }
    }
    let mut order = views.to_vec();
    order.sort_by_key(|v| focus.is_none_or(|f| f.key != v.key));
    for view in order.iter().take(MAX_TOOLTIP_ROWS) {
        let sample = series::nearest_sample(&view.series.samples, t)
            .filter(|s| (s.t - t).abs() <= tolerance);
        let anomaly = sample.filter(|s| s.is_anomaly()).and_then(|s| s.z);
        lines.push(TipLine::Row {
            swatch: Some(view.style.color),
            left: view.short_name(),
            right: format::optional(sample.and_then(|s| s.value)),
            alert: anomaly.map(|z| format!("z {z:+.1}")),
        });
    }
    if views.len() > MAX_TOOLTIP_ROWS {
        let more = views.len() - MAX_TOOLTIP_ROWS;
        lines.push(TipLine::Weak(format!("and {more} more")));
    }
    let Some(tick) = series::processes_near(&snapshot.processes, t) else {
        return lines;
    };
    let resource = focus.map_or(Resource::Cpu, |v| {
        Resource::for_counter(&v.series.path.object, &v.series.path.counter)
    });
    let when = if (tick.t - t).abs() > tolerance {
        format!(" at {}", format::time(tick.t))
    } else {
        String::new()
    };
    let kind = format::resource(resource);
    lines.push(TipLine::Rule);
    lines.push(TipLine::Weak(format!("Top processes by {kind}{when}")));
    for process in tick.top(resource).iter().take(TOOLTIP_PROCESSES) {
        lines.push(TipLine::Row {
            swatch: None,
            left: format!("{} ({})", process.name, process.pid),
            right: format::usage(process, resource),
            alert: None,
        });
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use perfmon_pdh::{
        ProcessTick, ProcessUsage, Sample, SeriesId, SeriesSnapshot, Stats, SubscriptionId,
    };

    use super::*;

    #[test]
    fn time_marks_are_round_and_fit() {
        let from = 1_700_000_003.0;
        let marks = time_marks((from, from + 300.0), 900.0).values;
        assert!((4..=10).contains(&marks.len()), "{}", marks.len());
        assert!(marks.iter().all(|m| m % 30.0 == 0.0));
        let year = time_marks((from, from + 3.2e7), 300.0).values;
        assert!((1..=4).contains(&year.len()));
    }

    #[test]
    fn value_marks_are_round_and_fit() {
        let marks = value_marks((0.0, 103.0), 412.0);
        assert_eq!((marks.step, marks.values.len()), (10.0, 11));
        let marks = value_marks((-0.003, 0.05), 200.0);
        assert_eq!(marks.step, 0.02);
        assert_eq!(marks.values, [0.0, 0.02, 0.04]);
    }

    #[test]
    fn a_moving_view_advances_by_whole_columns() {
        let start = 1_798_579_819.37;
        let view = |t: f64| whole_columns((t - 30.0, t), 917.0);
        let (first, column) = view(start);
        assert!(first.1 >= start && first.1 - start <= 30.0 / 917.0 + 1e-6);
        let (second, next) = view(start + 0.1);
        let moved = (second.0 - first.0) * 917.0 / 30.0;
        assert!((moved - (next - column) as f64).abs() < 1e-3);
    }

    #[test]
    fn only_a_continued_picture_is_scrolled() {
        let picture = |style, column, newest| Picture {
            style,
            column,
            newest,
        };
        let old = picture(1, 100, 50.0);
        let try_new = |new, oldest| scrolled(old, new, 900.0, oldest);
        assert_eq!(try_new(picture(1, 103, 51.0), 20.0), Some(3));
        assert_eq!(try_new(picture(2, 103, 51.0), 20.0), None, "restyled");
        assert_eq!(try_new(picture(1, 103, 51.0), 51.0), None, "cleared");
        assert_eq!(try_new(picture(1, 1000, 80.0), 20.0), None, "far off");
        assert_eq!(try_new(picture(1, 99, 49.0), 20.0), None, "backwards");
    }

    #[test]
    fn auto_range_includes_zero_and_survives_flat_data() {
        let auto = GraphSettings {
            y_axis: YAxis::Auto,
            ..Default::default()
        };
        assert_eq!(y_range(&auto, 10.0, 20.0), (0.0, 21.0));
        assert_eq!(y_range(&auto, 0.0, 0.0), (0.0, 1.05));
        assert_eq!(
            y_range(&auto, f64::INFINITY, f64::NEG_INFINITY),
            (0.0, 103.0)
        );
        assert!(y_range(&auto, -10.0, 5.0).0 < -10.0);
    }

    #[test]
    fn zooming_and_panning_stay_inside_the_data() {
        let full = (1000.0, 1100.0);
        let view = zoomed(full, full, 0.5, 2.0);
        assert_eq!(view, Some((1025.0, 1075.0)), "around the pointer");
        assert_eq!(panned((1025.0, 1075.0), full, 0.2), Some((1015.0, 1065.0)));
        assert_eq!(panned((1025.0, 1075.0), full, 9.0), Some((1000.0, 1050.0)));
        assert_eq!(zoomed((1025.0, 1075.0), full, 0.5, 0.1), None);
        let (from, to) = zoomed(full, full, 0.0, 1e9).unwrap();
        assert!((to - from - MIN_SPAN).abs() < 1e-6 && from == full.0);
    }

    #[test]
    fn a_moment_is_explained_with_values_anomalies_and_processes() {
        let samples: Vec<_> = (0..=100)
            .map(|i| Sample {
                t: 1000.0 + f64::from(i),
                value: Some(if i == 50 { 87.5 } else { 10.0 }),
                z: Some(if i == 50 { 9.0 } else { 0.0 }),
            })
            .collect();
        let series = SeriesSnapshot {
            id: SeriesId(0),
            subscription: SubscriptionId(0),
            path: r"\Processor(_Total)\% Processor Time".parse().unwrap(),
            stats: Stats::compute(&samples),
            samples,
            alerting: false,
        };
        let culprit = ProcessUsage {
            pid: 4242,
            name: "culprit.exe".into(),
            cpu_percent: 80.0,
            working_set_bytes: 0,
            io_bytes_per_sec: 0.0,
        };
        let snapshot = Snapshot {
            interval: std::time::Duration::from_secs(1),
            processes: vec![Arc::new(ProcessTick {
                t: 1050.0,
                top_cpu: vec![culprit],
                ..Default::default()
            })],
            ..Default::default()
        };
        let view = View {
            key: series.path.key(),
            series: &series,
            style: series::Style {
                color: Color::hex(0xff0000),
                scale: None,
                auto_scale: 1.0,
                visible: true,
            },
        };
        let axis = TimeAxis {
            from: 1000.0,
            to: 1100.0,
            left: 40.0,
            width: 960.0,
        };
        assert_eq!(nearest_moment(&[&view], axis.time(522.0)), Some(1050.0));
        let found = |t| {
            let mut found = String::new();
            for line in explain(&snapshot, &[&view], None, t) {
                match line {
                    TipLine::Strong(s) | TipLine::Text(s) | TipLine::Weak(s) => found += &s,
                    TipLine::Row {
                        left, right, alert, ..
                    } => found += &format!("{left} {right} {}", alert.unwrap_or_default()),
                    TipLine::Rule => {}
                }
                found += "\n";
            }
            found
        };
        let text = found(1050.0);
        for part in ["87.5", "z +9.0", "culprit.exe (4242)", "by CPU\n"] {
            assert!(text.contains(part), "no {part} in {text}");
        }
        let nearby = found(1054.0);
        assert!(nearby.contains("by CPU at "), "names the time: {nearby}");
        assert!(!found(1090.0).contains("culprit"), "too far away");
    }
}
