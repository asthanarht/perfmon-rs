//! Colours.

use crate::ui::geometry::Color;

/// Series colours, chosen to stay legible on both the light and dark graph.
pub const SERIES: [Color; 10] = [
    Color::hex(0x3b82f6),
    Color::hex(0xe06c2b),
    Color::hex(0x1fa37a),
    Color::hex(0xb65fd6),
    Color::hex(0xc7920a),
    Color::hex(0xe0497a),
    Color::hex(0x1b9ec9),
    Color::hex(0x7c8f2e),
    Color::hex(0x8b78f0),
    Color::hex(0xa8704a),
];

/// The one emphasised action on a surface.
pub const PRIMARY: Color = Color::hex(0x1f66c7);
pub const PRIMARY_HOVER: Color = Color::hex(0x2b74d8);
pub const WHITE: Color = Color::hex(0xffffff);

pub struct Theme {
    pub panel: Color,
    pub graph: Color,
    pub window: Color,
    pub stripe: Color,
    pub line: Color,
    pub control: Color,
    pub control_hover: Color,
    pub control_active: Color,
    pub text: Color,
    pub text_strong: Color,
    pub text_weak: Color,
    pub selection: Color,
    pub accent: Color,
    pub error: Color,
    /// Background of anomalous stretches of the graph.
    pub anomaly: Color,
}

pub static DARK: Theme = Theme {
    panel: Color::hex(0x202225),
    graph: Color::hex(0x16181a),
    window: Color::hex(0x27292d),
    stripe: Color::hex(0x25272b),
    line: Color::hex(0x3a3d42),
    control: Color::hex(0x32353a),
    control_hover: Color::hex(0x3e4248),
    control_active: Color::hex(0x4a4f56),
    text: Color::hex(0xd6d9dd),
    text_strong: Color::hex(0xffffff),
    text_weak: Color::hex(0xa0a6ae),
    selection: Color::hex(0x1d4578),
    accent: Color::hex(0x7cb5ff),
    error: Color::hex(0xff8a80),
    anomaly: Color::hex(0xff8a80).alpha(38),
};

pub static LIGHT: Theme = Theme {
    panel: Color::hex(0xf3f4f6),
    graph: Color::hex(0xffffff),
    window: Color::hex(0xfbfbfc),
    stripe: Color::hex(0xeaecef),
    line: Color::hex(0xd0d4da),
    control: Color::hex(0xe2e5e9),
    control_hover: Color::hex(0xd5d9df),
    control_active: Color::hex(0xc6cbd3),
    text: Color::hex(0x2a2e34),
    text_strong: Color::hex(0x000000),
    text_weak: Color::hex(0x59606a),
    selection: Color::hex(0xc5dcfa),
    accent: Color::hex(0x0b57b8),
    error: Color::hex(0xb3261e),
    anomaly: Color::hex(0xb3261e).alpha(30),
};

impl Theme {
    /// `color` faded towards the graph background, for lines out of focus.
    pub fn dimmed(&self, color: Color) -> Color {
        self.graph.mix(color, 89)
    }
}
