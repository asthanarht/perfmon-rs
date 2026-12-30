//! Points, rectangles and colours, in device-independent pixels.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

pub const fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        }
    }

    pub fn width(&self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn center(&self) -> Pt {
        pt(
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    pub fn contains(&self, p: Pt) -> bool {
        (self.left..self.right).contains(&p.x) && (self.top..self.bottom).contains(&p.y)
    }

    /// Shrinks each side; negative amounts grow it.
    pub fn inset(&self, x: f32, y: f32) -> Self {
        Self {
            left: self.left + x,
            top: self.top + y,
            right: self.right - x,
            bottom: self.bottom - y,
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    /// A rectangle of this size in the middle.
    pub fn centered(&self, width: f32, height: f32) -> Self {
        let c = self.center();
        Self::new(c.x - width / 2.0, c.y - height / 2.0, width, height)
    }

    // Each of these slices a strip off one side and returns it.

    pub fn cut_top(&mut self, height: f32) -> Self {
        let cut = Self {
            bottom: self.top + height,
            ..*self
        };
        self.top += height;
        cut
    }

    pub fn cut_bottom(&mut self, height: f32) -> Self {
        let cut = Self {
            top: self.bottom - height,
            ..*self
        };
        self.bottom -= height;
        cut
    }

    pub fn cut_left(&mut self, width: f32) -> Self {
        let cut = Self {
            right: self.left + width,
            ..*self
        };
        self.left += width;
        cut
    }

    pub fn cut_right(&mut self, width: f32) -> Self {
        let cut = Self {
            left: self.right - width,
            ..*self
        };
        self.right -= width;
        cut
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn hex(rgb: u32) -> Self {
        Self {
            r: (rgb >> 16) as u8,
            g: (rgb >> 8) as u8,
            b: rgb as u8,
            a: 255,
        }
    }

    pub const fn alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Moves towards `other` by `amount` of 255.
    pub fn mix(self, other: Self, amount: u8) -> Self {
        let channel = |a: u8, b: u8| {
            let (a, b, t) = (i32::from(a), i32::from(b), i32::from(amount));
            (a + (b - a) * t / 255) as u8
        };
        Self {
            r: channel(self.r, other.r),
            g: channel(self.g, other.g),
            b: channel(self.b, other.b),
            a: channel(self.a, other.a),
        }
    }

    /// An opaque pixel in the byte order Direct2D bitmaps use.
    pub fn bgrx(self) -> u32 {
        u32::from_be_bytes([255, self.r, self.g, self.b])
    }
}
