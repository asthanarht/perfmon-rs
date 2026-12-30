//! A safe drawing surface over Direct2D and DirectWrite.
//!
//! The factories and text formats live as long as the window. The render
//! target, its brush and the graph bitmap are replaced only when the device is
//! lost or a size changes. Shaped text is kept while it stays on screen, and
//! so are pixels, which lets a frame repaint just a part of the window.

use std::collections::HashMap;

use windows::{
    Win32::{
        Foundation::{D2DERR_RECREATE_TARGET, HWND, RECT},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
                D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_TYPE_HARDWARE, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory,
                ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
            },
            DirectWrite::{
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
                DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
                DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
                IDWriteTextLayout,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        },
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::{Result, w},
};

use crate::ui::{
    geometry::{Color, Pt, Rect},
    raster::Raster,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Font {
    Body,
    Small,
    Heading,
}

const FONT_SIZES: [f32; 3] = [13.0, 11.5, 16.0];
/// More than any window can show; stands for "do not limit".
const UNLIMITED: f32 = 1e5;
/// Rows of the plot sent to Direct2D at once. A bitmap of the whole plot would
/// be a third copy of it, after the raster and the window's own surface. Each strip costs a
/// flush, though: 32 rows used measurably more CPU than 64, and 128 no less.
const STRIP: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

struct Text {
    layout: IDWriteTextLayout,
    width: f32,
    height: f32,
    limit: f32,
    used: u64,
}

struct Target {
    surface: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// Carries the plot to the screen, [`STRIP`] rows at a time.
    strip: Option<(ID2D1Bitmap, usize)>,
}

pub struct Canvas {
    window: HWND,
    hardware: bool,
    factory: ID2D1Factory,
    write: IDWriteFactory,
    formats: [IDWriteTextFormat; 3],
    target: Option<Target>,
    /// A few rows of the plot on their way to Direct2D.
    strip: Vec<u32>,
    /// Shaped text by font, on one line and then wrapped.
    texts: [HashMap<String, Text>; 6],
    frame: u64,
    scale: f32,
}

impl Canvas {
    /// `window` must outlive the canvas; drawing to a closed one only fails.
    pub fn new(window: HWND, hardware: bool, dpi: u32) -> Result<Self> {
        // SAFETY: plain factory calls on the thread that will use the results.
        let (factory, write): (ID2D1Factory, IDWriteFactory) = unsafe {
            (
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
            )
        };
        let format = |size: f32| -> Result<IDWriteTextFormat> {
            // SAFETY: the strings are literals and outlive the calls.
            unsafe {
                let format = write.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let sign = write.CreateEllipsisTrimmingSign(&format)?;
                format.SetTrimming(&trimming, &sign)?;
                Ok(format)
            }
        };
        let [body, small, heading] = FONT_SIZES;
        let mut canvas = Self {
            window,
            hardware,
            formats: [format(body)?, format(small)?, format(heading)?],
            factory,
            write,
            target: None,
            strip: Vec::new(),
            texts: Default::default(),
            frame: 0,
            scale: dpi as f32 / 96.0,
        };
        canvas.recreate()?;
        Ok(canvas)
    }

    fn pixel_size(&self) -> D2D_SIZE_U {
        let mut rect = RECT::default();
        // SAFETY: `rect` is valid for writes. A dead window leaves it empty.
        let _ = unsafe { GetClientRect(self.window, &mut rect) };
        D2D_SIZE_U {
            width: rect.right.max(1) as u32,
            height: rect.bottom.max(1) as u32,
        }
    }

    /// Builds everything tied to the device.
    pub fn recreate(&mut self) -> Result<()> {
        self.target = None;
        let kind = if self.hardware {
            D2D1_RENDER_TARGET_TYPE_HARDWARE
        } else {
            D2D1_RENDER_TARGET_TYPE_SOFTWARE
        };
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: kind,
            dpiX: self.scale * 96.0,
            dpiY: self.scale * 96.0,
            ..Default::default()
        };
        let place = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd: self.window,
            pixelSize: self.pixel_size(),
            presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS,
        };
        // SAFETY: both structures are valid for the duration of the calls.
        let (surface, brush) = unsafe {
            let surface = self.factory.CreateHwndRenderTarget(&properties, &place)?;
            let brush = surface.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            (surface, brush)
        };
        self.target = Some(Target {
            surface,
            brush,
            strip: None,
        });
        Ok(())
    }

    /// Follows a change of window size or display scale.
    pub fn resize(&mut self, dpi: u32) {
        self.scale = dpi as f32 / 96.0;
        let size = self.pixel_size();
        let resized = self.target.as_ref().is_some_and(|target| {
            // SAFETY: `size` is valid for the duration of the call.
            unsafe {
                target.surface.SetDpi(self.scale * 96.0, self.scale * 96.0);
                target.surface.Resize(&size).is_ok()
            }
        });
        if !resized {
            self.target = None;
        }
    }

    pub fn is_ready(&self) -> bool {
        self.target.is_some()
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The whole window.
    pub fn area(&self) -> Rect {
        let size = self.pixel_size();
        Rect::new(
            0.0,
            0.0,
            size.width as f32 / self.scale,
            size.height as f32 / self.scale,
        )
    }

    /// Moves a coordinate to the nearest pixel edge, keeping lines crisp.
    pub fn snap(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    fn snapped(&self, r: Rect) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.snap(r.left),
            top: self.snap(r.top),
            right: self.snap(r.right),
            bottom: self.snap(r.bottom),
        }
    }

    /// Starts a frame of the whole window.
    pub fn begin(&mut self, background: Color) {
        self.frame += 1;
        let frame = self.frame;
        for texts in &mut self.texts {
            texts.retain(|_, text| text.used + 2 >= frame);
        }
        self.clear(background, None);
    }

    /// Starts a frame that repaints only `part`; the rest stays as it was.
    /// Ends with [`Self::pop_clip`] and [`Self::end`].
    pub fn begin_part(&mut self, background: Color, part: Rect) {
        self.clear(background, Some(part));
    }

    fn clear(&self, background: Color, part: Option<Rect>) {
        if let Some(target) = &self.target {
            // SAFETY: matched by the EndDraw in `end`.
            unsafe { target.surface.BeginDraw() };
            if let Some(part) = part {
                self.push_clip(part);
            }
            // SAFETY: a call between BeginDraw and EndDraw on a live target.
            unsafe { target.surface.Clear(Some(&float(background))) };
        }
    }

    /// Shows the frame. Returns false if the device was lost, in which case
    /// [`Self::recreate`] is needed.
    pub fn end(&mut self) -> bool {
        let Some(target) = &self.target else {
            return false;
        };
        // SAFETY: matches the BeginDraw in `clear`.
        let result = unsafe { target.surface.EndDraw(None, None) };
        let lost = result.is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET);
        if lost {
            self.target = None;
        }
        !lost
    }

    /// Runs `draw` with the target and the brush set to `color`.
    fn paint(&self, color: Color, draw: impl FnOnce(&Target)) {
        if let Some(target) = &self.target {
            // SAFETY: the colour is valid for the duration of the call.
            unsafe { target.brush.SetColor(&float(color)) };
            draw(target);
        }
    }

    pub fn fill(&self, rect: Rect, color: Color) {
        let rect = self.snapped(rect);
        // SAFETY: `rect` is valid for the duration of the call.
        self.paint(color, |t| unsafe {
            t.surface.FillRectangle(&rect, &t.brush);
        });
    }

    pub fn fill_round(&self, rect: Rect, radius: f32, color: Color) {
        let shape = D2D1_ROUNDED_RECT {
            rect: self.snapped(rect),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: `shape` is valid for the duration of the call.
        self.paint(color, |t| unsafe {
            t.surface.FillRoundedRectangle(&shape, &t.brush);
        });
    }

    /// Outlines `rect` just inside its edge.
    pub fn stroke_round(&self, rect: Rect, radius: f32, width: f32, color: Color) {
        let rect = self.snapped(rect);
        let half = width / 2.0;
        let shape = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + half,
                top: rect.top + half,
                right: rect.right - half,
                bottom: rect.bottom - half,
            },
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: `shape` is valid for the duration of the call.
        self.paint(color, |t| unsafe {
            t.surface
                .DrawRoundedRectangle(&shape, &t.brush, width, None);
        });
    }

    pub fn dot(&self, center: Pt, radius: f32, color: Color) {
        let mut shape = D2D1_ELLIPSE {
            radiusX: radius,
            radiusY: radius,
            ..Default::default()
        };
        shape.point.X = center.x;
        shape.point.Y = center.y;
        // SAFETY: `shape` is valid for the duration of the call.
        self.paint(color, |t| unsafe {
            t.surface.FillEllipse(&shape, &t.brush);
        });
    }

    pub fn line(&self, from: Pt, to: Pt, width: f32, color: Color) {
        let point = |p: Pt| {
            let mut shape = D2D1_ELLIPSE::default();
            shape.point.X = p.x;
            shape.point.Y = p.y;
            shape.point
        };
        // SAFETY: a draw call between BeginDraw and EndDraw.
        self.paint(color, |t| unsafe {
            t.surface
                .DrawLine(point(from), point(to), &t.brush, width, None);
        });
    }

    pub fn push_clip(&self, rect: Rect) {
        let rect = self.snapped(rect);
        if let Some(t) = &self.target {
            // SAFETY: `rect` is valid; every push is paired with `pop_clip`.
            unsafe {
                t.surface
                    .PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_ALIASED);
            }
        }
    }

    pub fn pop_clip(&self) {
        if let Some(t) = &self.target {
            // SAFETY: matches an earlier `push_clip`.
            unsafe { t.surface.PopAxisAlignedClip() };
        }
    }

    /// Shapes `text`, or finds it among what was on screen before.
    fn shape(&mut self, text: &str, font: Font, wrap: Option<f32>) -> Option<&Text> {
        let limit = wrap.unwrap_or(UNLIMITED);
        let slot = font as usize + if wrap.is_some() { 3 } else { 0 };
        let known = self.texts[slot].get(text);
        if known.is_none_or(|t| wrap.is_some() && t.limit != limit) {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let mut metrics = DWRITE_TEXT_METRICS::default();
            // SAFETY: the text and `metrics` are valid during the calls.
            let layout = unsafe {
                let format = &self.formats[font as usize];
                let layout = self
                    .write
                    .CreateTextLayout(&wide, format, limit, UNLIMITED)
                    .ok()?;
                if wrap.is_some() {
                    layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP).ok()?;
                }
                layout.GetMetrics(&mut metrics).ok()?;
                layout
            };
            let shaped = Text {
                layout,
                width: metrics.widthIncludingTrailingWhitespace,
                height: metrics.height,
                limit,
                used: 0,
            };
            self.texts[slot].insert(text.to_owned(), shaped);
        }
        let shaped = self.texts[slot].get_mut(text)?;
        shaped.used = self.frame;
        Some(shaped)
    }

    pub fn text_width(&mut self, text: &str, font: Font) -> f32 {
        self.shape(text, font, None).map_or(0.0, |t| t.width)
    }

    pub fn wrapped_size(&mut self, text: &str, font: Font, width: f32) -> (f32, f32) {
        self.shape(text, font, Some(width))
            .map_or((0.0, 0.0), |t| (t.width, t.height))
    }

    /// Draws one line, centred vertically and cut short with "…" to fit.
    pub fn text(&mut self, rect: Rect, text: &str, font: Font, color: Color, align: Align) {
        if text.is_empty() || rect.width() < 1.0 || self.shape(text, font, None).is_none() {
            return;
        }
        let slot = font as usize;
        let Some(shaped) = self.texts[slot].get_mut(text) else {
            return;
        };
        let limit = if shaped.width > rect.width() + 0.5 {
            rect.width()
        } else {
            UNLIMITED
        };
        if shaped.limit != limit {
            // SAFETY: a setter on a layout this canvas owns.
            if unsafe { shaped.layout.SetMaxWidth(limit) }.is_err() {
                return;
            }
            shaped.limit = limit;
        }
        let spare = (rect.width() - shaped.width).max(0.0);
        let x = match align {
            Align::Left => rect.left,
            Align::Center => rect.left + spare / 2.0,
            Align::Right => rect.left + spare,
        };
        let y = rect.top + (rect.height() - shaped.height) / 2.0;
        self.draw(slot, text, x, y, color);
    }

    pub fn wrapped(&mut self, rect: Rect, text: &str, font: Font, color: Color) {
        if self.shape(text, font, Some(rect.width())).is_some() {
            self.draw(font as usize + 3, text, rect.left, rect.top, color);
        }
    }

    fn draw(&self, slot: usize, text: &str, x: f32, y: f32, color: Color) {
        let Some(shaped) = self.texts[slot].get(text) else {
            return;
        };
        let mut origin = D2D1_ELLIPSE::default().point;
        origin.X = self.snap(x);
        origin.Y = self.snap(y);
        // SAFETY: a draw call between BeginDraw and EndDraw.
        self.paint(color, |t| unsafe {
            t.surface.DrawTextLayout(
                origin,
                &shaped.layout,
                &t.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        });
    }

    /// Draws text reading upwards, centred on `center`.
    pub fn text_upwards(&mut self, center: Pt, length: f32, text: &str, font: Font, color: Color) {
        let mut before = Default::default();
        let Some(target) = &self.target else { return };
        // SAFETY: the matrix is valid for writes, and restored below.
        unsafe { target.surface.GetTransform(&mut before) };
        let mut turned = before;
        // A quarter turn anticlockwise about `center`.
        (turned.M11, turned.M12, turned.M21, turned.M22) = (0.0, -1.0, 1.0, 0.0);
        turned.M31 = center.x - center.y;
        turned.M32 = center.y + center.x;
        // SAFETY: the matrix is valid during the call.
        unsafe { target.surface.SetTransform(&turned) };
        let rect = Rect::new(center.x - length / 2.0, center.y - 8.0, length, 16.0);
        self.text(rect, text, font, color, Align::Center);
        if let Some(target) = &self.target {
            // SAFETY: as above.
            unsafe { target.surface.SetTransform(&before) };
        }
    }

    /// Shows `raster` with its top left corner at `rect`'s, pixel for pixel.
    pub fn plot(&mut self, rect: Rect, raster: &Raster) {
        let (width, height) = raster.size();
        let scale = self.scale;
        let (left, top) = (self.snap(rect.left), self.snap(rect.top));
        let Some(target) = &mut self.target else {
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        if target.strip.as_ref().is_none_or(|(_, w)| *w != width) {
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let size = D2D_SIZE_U {
                width: width as u32,
                height: STRIP as u32,
            };
            // SAFETY: no initial data is given, so no pointer is read.
            let bitmap = unsafe { target.surface.CreateBitmap(size, None, 0, &properties) };
            target.strip = bitmap.ok().map(|b| (b, width));
        }
        let Some((bitmap, _)) = &target.strip else {
            return;
        };
        self.strip.resize(width * STRIP, 0);
        for first in (0..height).step_by(STRIP) {
            let count = STRIP.min(height - first);
            let rows = &mut self.strip[..width * count];
            raster.copy_rows(first, rows);
            let filled = D2D_RECT_U {
                left: 0,
                top: 0,
                right: width as u32,
                bottom: count as u32,
            };
            let source = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: width as f32,
                bottom: count as f32,
            };
            let place = D2D_RECT_F {
                left,
                top: top + first as f32 / scale,
                right: left + width as f32 / scale,
                bottom: top + (first + count) as f32 / scale,
            };
            // SAFETY: the buffer holds `count` rows of `width` four-byte
            // pixels, matching `filled` and the bitmap's format. Flushing
            // draws the strip before the next one overwrites it.
            unsafe {
                if bitmap
                    .CopyFromMemory(Some(&filled), rows.as_ptr().cast(), width as u32 * 4)
                    .is_err()
                {
                    return;
                }
                target.surface.DrawBitmap(
                    bitmap,
                    Some(&place),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    Some(&source),
                );
                let _ = target.surface.Flush(None, None);
            }
        }
    }
}

fn float(color: Color) -> D2D1_COLOR_F {
    let channel = |v: u8| f32::from(v) / 255.0;
    D2D1_COLOR_F {
        r: channel(color.r),
        g: channel(color.g),
        b: channel(color.b),
        a: channel(color.a),
    }
}
