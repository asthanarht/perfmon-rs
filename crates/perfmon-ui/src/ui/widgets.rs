//! Immediate-mode controls on top of [`Canvas`].
//!
//! Views say where each control goes and are told at once whether it was used.
//! Overlays are drawn after the views they cover, so hit tests consult where
//! overlays were in the previous frame.

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    ops::RangeInclusive,
    time::{Duration, Instant},
};

use crate::ui::{
    canvas::{Align, Canvas, Font},
    geometry::{Color, Pt, Rect, pt},
    theme::{self, Theme},
    window,
};

pub const CONTROL_HEIGHT: f32 = 24.0;
pub const GAP: f32 = 8.0;
const TIP_DELAY: Duration = Duration::from_millis(350);
const TIP_WIDTH: f32 = 360.0;
const SCROLL_BAR: f32 = 10.0;
/// Pointer travel that turns a click into a drag.
const DRAG_THRESHOLD: f32 = 4.0;

pub mod key {
    pub const BACKSPACE: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const ENTER: u16 = 0x0d;
    pub const ESCAPE: u16 = 0x1b;
    pub const SPACE: u16 = 0x20;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const DELETE: u16 = 0x2e;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id(u64);

/// An identity that stays the same between frames.
pub fn id(source: impl Hash) -> Id {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    Id(hasher.finish())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Text,
    Vertical,
    Horizontal,
}

#[derive(Default)]
pub struct Input {
    pub ctrl: bool,
    pub shift: bool,
    pub pointer: Option<Pt>,
    pub pressed: bool,
    pub released: bool,
    pub down: bool,
    pub double: bool,
    /// Notches turned, away from the user being positive.
    pub wheel: f32,
    pub key: Option<u16>,
    typed: String,
    high_surrogate: Option<u16>,
}

impl Input {
    pub fn push_unit(&mut self, unit: u16) {
        let pair = [self.high_surrogate.take().unwrap_or(unit), unit];
        if (0xd800..0xdc00).contains(&unit) {
            self.high_surrogate = Some(unit);
            return;
        }
        let units = if pair[0] == unit { &pair[1..] } else { &pair };
        let decoded = char::decode_utf16(units.iter().copied());
        self.typed.extend(decoded.filter_map(Result::ok));
    }

    fn clear(&mut self) {
        (self.pressed, self.released, self.double) = (false, false, false);
        self.wheel = 0.0;
        self.key = None;
        self.typed.clear();
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Response {
    pub hovered: bool,
    /// Being held down, possibly with the pointer elsewhere by now.
    pub held: bool,
    pub clicked: bool,
    pub double: bool,
    pub focused: bool,
}

pub enum TipLine {
    Strong(String),
    Text(String),
    Weak(String),
    Rule,
    Row {
        swatch: Option<Color>,
        left: String,
        right: String,
        alert: Option<String>,
    },
}

pub struct Outcome {
    pub wake: Option<Duration>,
    pub shown: bool,
    pub again: bool,
}

#[derive(Clone, Copy)]
pub struct Button<'a> {
    text: &'a str,
    /// Dimmer text at the end, such as a keyboard shortcut.
    note: &'a str,
    hint: &'a str,
    enabled: bool,
    primary: bool,
    selected: bool,
    /// Without a background until hovered, as in menus and lists.
    plain: bool,
    left: bool,
}

impl<'a> Button<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            note: "",
            hint: "",
            enabled: true,
            primary: false,
            selected: false,
            plain: false,
            left: false,
        }
    }

    pub fn primary(text: &'a str) -> Self {
        Self {
            primary: true,
            ..Self::new(text)
        }
    }

    /// One of several choices, highlighted when it is the current one.
    pub fn choice(text: &'a str, selected: bool) -> Self {
        Self {
            selected,
            plain: true,
            ..Self::new(text)
        }
    }

    pub fn menu_item(text: &'a str, selected: bool) -> Self {
        Self {
            left: true,
            ..Self::choice(text, selected)
        }
    }

    pub fn note(self, note: &'a str) -> Self {
        Self { note, ..self }
    }

    pub fn hint(self, hint: &'a str) -> Self {
        Self { hint, ..self }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }
}

struct Popup {
    id: Id,
    anchor: Rect,
    from_keyboard: bool,
}

/// The text field being edited. Positions are byte offsets.
struct Edit {
    id: Id,
    caret: usize,
    anchor: usize,
    offset: f32,
    /// What was typed into a number field, valid or not.
    number: String,
}

struct Tip {
    owner: Option<Id>,
    at: Pt,
    lines: Vec<TipLine>,
}

pub struct Ui {
    pub canvas: Canvas,
    pub dark: bool,
    pub system_dark: bool,
    pub cursor: Cursor,
    pub input: Input,
    layer: u8,
    /// Areas covered in the previous frame, and those drawn so far in this one.
    overlays: Vec<(u8, Rect)>,
    covering: Vec<(u8, Rect)>,
    clips: Vec<Rect>,
    active: Option<Id>,
    pressed_at: Option<Pt>,
    dragged: bool,
    focus: Option<Id>,
    /// Outlines the focused control once the keyboard has been used.
    focus_visible: bool,
    order: Vec<Id>,
    popup: Option<Popup>,
    edit: Option<Edit>,
    scrolls: HashMap<Id, f32>,
    tip: Option<Tip>,
    tip_since: Option<(Id, Option<Instant>)>,
    wake: Option<Duration>,
    again: bool,
}

impl Ui {
    pub fn new(canvas: Canvas) -> Self {
        Self {
            canvas,
            dark: false,
            system_dark: false,
            cursor: Cursor::default(),
            input: Input::default(),
            layer: 0,
            overlays: Vec::new(),
            covering: Vec::new(),
            clips: Vec::new(),
            active: None,
            pressed_at: None,
            dragged: false,
            focus: None,
            focus_visible: false,
            order: Vec::new(),
            popup: None,
            edit: None,
            scrolls: HashMap::new(),
            tip: None,
            tip_since: None,
            wake: None,
            again: false,
        }
    }

    pub fn theme(&self) -> &'static Theme {
        if self.dark {
            &theme::DARK
        } else {
            &theme::LIGHT
        }
    }

    pub fn begin(&mut self) {
        self.canvas.begin(self.theme().panel);
        self.cursor = Cursor::Arrow;
        self.wake = None;
        self.again = false;
        self.order.clear();
        if self.input.pressed {
            self.focus = None;
            self.focus_visible = false;
            self.pressed_at = self.input.pointer;
            self.dragged = false;
            if let (Some(popup), Some(p)) = (&self.popup, self.input.pointer) {
                let inside = self.overlays.iter().any(|(l, r)| *l == 2 && r.contains(p));
                if !inside && !popup.anchor.contains(p) {
                    self.popup = None;
                    self.input.pressed = false;
                }
            }
        }
        // A quick flick can be over before a frame sees it move.
        let holding = self.input.down || self.input.released;
        if let (Some(from), Some(to), true) = (self.pressed_at, self.input.pointer, holding)
            && (to.x - from.x).hypot(to.y - from.y) >= DRAG_THRESHOLD
        {
            self.dragged = true;
        }
        if self.popup.is_some() && self.take_key(key::ESCAPE) {
            self.close_popup();
        }
    }

    pub fn end(&mut self) -> Outcome {
        self.move_focus();
        self.draw_tip();
        debug_assert!(self.clips.is_empty() && self.layer == 0);
        std::mem::swap(&mut self.overlays, &mut self.covering);
        self.covering.clear();
        self.input.clear();
        if !self.input.down {
            self.active = None;
        }
        Outcome {
            wake: self.wake,
            shown: self.canvas.end(),
            again: self.again,
        }
    }

    /// Whether nothing drawn on top of the views, such as a menu or a hint,
    /// could reach `area`. Then it can be repainted on its own.
    pub fn is_clear(&self, area: Rect) -> bool {
        self.popup.is_none()
            && self.overlays.is_empty()
            && self.tip_since.is_none()
            && !self.input.down
            && self.input.pointer.is_none_or(|p| !area.contains(p))
    }

    /// Repaints only `area`, which must satisfy [`Self::is_clear`]. Returns
    /// false if the device was lost.
    pub fn repaint(&mut self, area: Rect, draw: impl FnOnce(&mut Self)) -> bool {
        self.canvas.begin_part(self.theme().panel, area);
        draw(self);
        self.canvas.pop_clip();
        self.canvas.end()
    }

    /// Asks for another frame after `delay`, or sooner.
    pub fn wake_after(&mut self, delay: Duration) {
        self.wake = Some(self.wake.map_or(delay, |w| w.min(delay)));
    }

    /// Asks for another frame at once, because this one is already outdated.
    pub fn redraw(&mut self) {
        self.again = true;
    }

    /// True once if `key` was pressed; later callers do not see it.
    pub fn take_key(&mut self, key: u16) -> bool {
        let taken = self.input.key == Some(key);
        if taken {
            self.input.key = None;
        }
        taken
    }

    pub fn is_dragged(&self) -> bool {
        self.dragged
    }

    // Focus

    pub fn focus(&mut self, id: Id) {
        self.focus = Some(id);
    }

    pub fn is_focused(&self, id: Id) -> bool {
        self.focus == Some(id)
    }

    pub fn has_focus(&self) -> bool {
        self.focus.is_some()
    }

    pub fn clear_focus(&mut self) {
        self.focus = None;
        self.edit = None;
    }

    fn move_focus(&mut self) {
        let editing = self.edit.as_ref().is_some_and(|e| self.focus == Some(e.id));
        let arrows = self.popup.is_some() && !editing;
        let backwards = match self.input.key {
            Some(key::TAB) => self.input.shift,
            Some(key::DOWN) if arrows => false,
            Some(key::UP) if arrows => true,
            _ => return,
        };
        let count = self.order.len();
        if count == 0 {
            return;
        }
        let current = self
            .focus
            .and_then(|f| self.order.iter().position(|o| *o == f));
        let next = match (current, backwards) {
            (Some(i), false) => (i + 1) % count,
            (Some(i), true) => (i + count - 1) % count,
            (None, false) => 0,
            (None, true) => count - 1,
        };
        self.focus = Some(self.order[next]);
        self.focus_visible = true;
        self.edit = None;
        self.again = true;
    }

    // Interaction

    fn covered(&self, p: Pt) -> bool {
        self.overlays
            .iter()
            .any(|(layer, r)| *layer > self.layer && r.contains(p))
    }

    /// Where the pointer is, if it is over this part of the current layer.
    pub fn pointer_in(&self, rect: Rect) -> Option<Pt> {
        let p = self.input.pointer?;
        let clip = self.clips.last().is_none_or(|clip| clip.contains(p));
        (rect.contains(p) && clip && !self.covered(p)).then_some(p)
    }

    /// Handles the pointer for `rect`, without drawing or keyboard focus.
    pub fn touch(&mut self, id: Id, rect: Rect) -> Response {
        let over = self.pointer_in(rect).is_some();
        if over && self.input.pressed {
            self.active = Some(id);
        }
        let held = self.active == Some(id);
        Response {
            hovered: over && (held || self.active.is_none()),
            held,
            clicked: held && over && self.input.released,
            double: over && self.input.double,
            focused: false,
        }
    }

    /// Like [`Self::touch`], and reachable with Tab, Space and Enter.
    pub fn interact(&mut self, id: Id, rect: Rect, enabled: bool) -> Response {
        if !enabled {
            return Response {
                hovered: self.pointer_in(rect).is_some(),
                ..Default::default()
            };
        }
        let mut response = self.touch(id, rect);
        self.register(id);
        response.focused = self.focus == Some(id);
        if response.focused && (self.take_key(key::SPACE) || self.take_key(key::ENTER)) {
            response.clicked = true;
        }
        response
    }

    fn register(&mut self, id: Id) {
        let top = self.overlays.iter().map(|o| o.0).max().unwrap_or(0);
        if self.layer >= top {
            self.order.push(id);
        }
    }

    fn focus_ring(&self, response: Response, rect: Rect, radius: f32) {
        if response.focused && self.focus_visible {
            let color = self.theme().accent;
            self.canvas
                .stroke_round(rect.inset(-2.0, -2.0), radius + 2.0, 1.5, color);
        }
    }

    pub fn push_clip(&mut self, rect: Rect) {
        let clip = self.clips.last().map_or(rect, |c| c.intersect(&rect));
        self.clips.push(clip);
        self.canvas.push_clip(rect);
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
        self.canvas.pop_clip();
    }

    // Text

    pub fn label(&mut self, rect: Rect, text: &str) {
        let color = self.theme().text;
        self.canvas.text(rect, text, Font::Body, color, Align::Left);
    }

    pub fn strong(&mut self, rect: Rect, text: &str) {
        let color = self.theme().text_strong;
        self.canvas.text(rect, text, Font::Body, color, Align::Left);
    }

    pub fn weak(&mut self, rect: Rect, text: &str) {
        let color = self.theme().text_weak;
        self.canvas.text(rect, text, Font::Body, color, Align::Left);
    }

    pub fn width(&mut self, text: &str) -> f32 {
        self.canvas.text_width(text, Font::Body).ceil()
    }

    // Controls

    pub fn button_width(&mut self, button: &Button<'_>) -> f32 {
        let note = if button.note.is_empty() {
            0.0
        } else {
            self.width(button.note) + GAP
        };
        self.width(button.text) + note + 18.0
    }

    pub fn button(&mut self, id: Id, rect: Rect, button: &Button<'_>) -> bool {
        self.button_response(id, rect, button).clicked
    }

    fn button_response(&mut self, id: Id, rect: Rect, button: &Button<'_>) -> Response {
        let theme = self.theme();
        let response = self.interact(id, rect, button.enabled);
        let hot = response.hovered && button.enabled;
        let open = self.popup.as_ref().is_some_and(|p| p.id == id);
        let fill = if button.primary && button.enabled {
            Some(if hot {
                theme::PRIMARY_HOVER
            } else {
                theme::PRIMARY
            })
        } else if button.selected {
            Some(theme.selection)
        } else if open || (response.held && hot) {
            Some(theme.control_active)
        } else if hot {
            Some(theme.control_hover)
        } else {
            (!button.plain).then_some(theme.control)
        };
        let radius = 4.0;
        if let Some(fill) = fill {
            self.canvas.fill_round(rect, radius, fill);
        }
        if hot && !button.plain && !button.primary {
            self.canvas.stroke_round(rect, radius, 1.0, theme.accent);
        }
        let color = if !button.enabled {
            theme.text_weak.mix(theme.panel, 110)
        } else if button.primary {
            theme::WHITE
        } else if hot || open || button.selected {
            theme.text_strong
        } else {
            theme.text
        };
        let padding = if rect.width() < 28.0 { 2.0 } else { 8.0 };
        let mut inner = rect.inset(padding, 0.0);
        if !button.note.is_empty() {
            let width = self.width(button.note);
            let place = inner.cut_right(width);
            inner.right -= GAP;
            let weak = if button.enabled {
                theme.text_weak
            } else {
                color
            };
            self.canvas
                .text(place, button.note, Font::Body, weak, Align::Right);
        }
        let align = if button.left {
            Align::Left
        } else {
            Align::Center
        };
        self.canvas
            .text(inner, button.text, Font::Body, color, align);
        self.focus_ring(response, rect, radius);
        if response.hovered && !button.hint.is_empty() {
            self.hint(id, button.hint);
        }
        response
    }

    /// A button that opens or closes the popup with the same identity.
    pub fn menu_button(&mut self, id: Id, rect: Rect, button: &Button<'_>) {
        let from_keyboard = self.focus == Some(id);
        if self.button_response(id, rect, button).clicked {
            let open = self.popup.as_ref().is_some_and(|p| p.id == id);
            self.popup = (!open).then_some(Popup {
                id,
                anchor: rect,
                from_keyboard,
            });
            self.focus = None;
            self.again = true;
        }
    }

    pub fn checkbox(&mut self, id: Id, rect: Rect, text: &str, on: &mut bool) -> bool {
        let theme = self.theme();
        let response = self.interact(id, rect, true);
        let mut row = rect;
        let slot = row.cut_left(16.0).centered(14.0, 14.0);
        let fill = if *on {
            theme::PRIMARY
        } else if response.hovered {
            theme.control_hover
        } else {
            theme.control
        };
        self.canvas.fill_round(slot, 3.0, fill);
        let edge = if response.hovered {
            theme.accent
        } else {
            theme.text_weak.mix(theme.panel, 100)
        };
        if !*on || response.hovered {
            self.canvas.stroke_round(slot, 3.0, 1.0, edge);
        }
        if *on {
            let at = |x: f32, y: f32| pt(slot.left + x, slot.top + y);
            let white = theme::WHITE;
            self.canvas.line(at(3.2, 7.2), at(6.0, 10.0), 1.6, white);
            self.canvas.line(at(6.0, 10.0), at(11.0, 4.2), 1.6, white);
        }
        row.left += 6.0;
        self.label(row, text);
        self.focus_ring(response, slot, 3.0);
        if response.clicked {
            *on = !*on;
        }
        response.clicked
    }

    /// Returns true when chosen.
    pub fn radio(&mut self, id: Id, rect: Rect, text: &str, on: bool) -> bool {
        let theme = self.theme();
        let response = self.interact(id, rect, true);
        let mut row = rect;
        let slot = row.cut_left(16.0).centered(14.0, 14.0);
        let edge = if response.hovered || on {
            theme.accent
        } else {
            theme.text_weak
        };
        self.canvas.dot(slot.center(), 7.0, theme.control);
        self.canvas.stroke_round(slot, 7.0, 1.0, edge);
        if on {
            self.canvas.dot(slot.center(), 3.5, theme.accent);
        }
        row.left += 6.0;
        self.label(row, text);
        self.focus_ring(response, slot, 7.0);
        response.clicked
    }

    /// The background of a clickable row in a list.
    pub fn list_row(&mut self, id: Id, rect: Rect, selected: bool) -> Response {
        let response = self.touch(id, rect);
        let theme = self.theme();
        if selected {
            self.canvas.fill_round(rect, 3.0, theme.selection);
        } else if response.hovered {
            self.canvas.fill_round(rect, 3.0, theme.control_hover);
        }
        response
    }

    /// Makes a whole list one stop for the Tab key. Call before drawing its
    /// rows, so that they come first for the pointer.
    pub fn list_focus(&mut self, id: Id, rect: Rect) -> Response {
        let response = self.interact(id, rect, true);
        self.focus_ring(response, rect.inset(3.0, 3.0), 2.0);
        Response {
            clicked: response.focused && response.clicked,
            ..response
        }
    }

    pub fn swatch(&self, rect: Rect, color: Color) {
        self.canvas
            .fill_round(rect.centered(12.0, 12.0), 2.0, color);
    }

    pub fn rule(&self, left: f32, right: f32, y: f32) {
        let pixel = 1.0 / self.canvas.scale();
        self.canvas
            .fill(Rect::new(left, y, right - left, pixel), self.theme().line);
    }

    /// A framed box for lists. Returns the space inside.
    pub fn list_frame(&self, rect: Rect) -> Rect {
        let theme = self.theme();
        self.canvas.fill_round(rect, 4.0, theme.graph);
        self.canvas.stroke_round(rect, 4.0, 1.0, theme.line);
        rect.inset(4.0, 4.0)
    }

    /// Returns the value under the pointer while the slider is moved.
    pub fn slider(&mut self, id: Id, rect: Rect, value: f64, range: (f64, f64)) -> Option<f64> {
        let theme = self.theme();
        let response = self.interact(id, rect, true);
        let track = rect.inset(7.0, 0.0);
        let span = (range.1 - range.0).max(f64::MIN_POSITIVE);
        let share = ((value - range.0) / span).clamp(0.0, 1.0) as f32;
        let x = track.left + share * track.width();
        let bar = rect.centered(track.width(), 4.0);
        self.canvas.fill_round(bar, 2.0, theme.control_active);
        let done = Rect { right: x, ..bar };
        self.canvas.fill_round(done, 2.0, theme.accent);
        let radius = if response.hovered || response.held {
            7.5
        } else {
            6.5
        };
        self.canvas
            .dot(pt(x, rect.center().y), radius, theme.accent);
        self.focus_ring(response, rect, 4.0);
        if response.held {
            let p = self.input.pointer?;
            let share = f64::from((p.x - track.left) / track.width().max(1.0));
            return Some(range.0 + share.clamp(0.0, 1.0) * span);
        }
        if response.focused {
            let step = if self.take_key(key::LEFT) {
                -0.01
            } else if self.take_key(key::RIGHT) {
                0.01
            } else {
                return None;
            };
            return Some((value + step * span).clamp(range.0, range.1));
        }
        None
    }

    /// An invisible handle between two panes. Returns the pointer's position
    /// along the axis while it is dragged.
    pub fn splitter(&mut self, id: Id, rect: Rect, cursor: Cursor) -> Option<f32> {
        let response = self.touch(id, rect);
        if !response.hovered && !response.held {
            return None;
        }
        self.cursor = cursor;
        let vertical = cursor == Cursor::Vertical;
        let line = if vertical {
            rect.centered(rect.width(), 2.0)
        } else {
            rect.centered(2.0, rect.height())
        };
        self.canvas.fill(line, self.theme().accent);
        let p = self.input.pointer.filter(|_| response.held)?;
        Some(if vertical { p.y } else { p.x })
    }

    // Scrolling

    /// Starts a scrolling area of `content` height, clipped to `area`. Returns
    /// where the content goes, moved up by the amount scrolled.
    pub fn begin_scroll(&mut self, id: Id, area: Rect, content: f32) -> Rect {
        let limit = (content - area.height()).max(0.0);
        let mut offset = self.scrolls.get(&id).copied().unwrap_or(0.0);
        if self.pointer_in(area).is_some() && self.input.wheel != 0.0 && limit > 0.0 {
            offset -= self.input.wheel * 60.0;
            self.input.wheel = 0.0;
        }
        let mut inner = area;
        if limit > 0.0 {
            let track = inner.cut_right(SCROLL_BAR).inset(2.0, 1.0);
            let length = (track.height() * area.height() / content).max(24.0);
            let travel = (track.height() - length).max(1.0);
            let handle = self.touch(id, track);
            if let Some(p) = self.input.pointer.filter(|_| handle.held) {
                offset = (p.y - track.top - length / 2.0) / travel * limit;
            }
            offset = offset.clamp(0.0, limit);
            let top = track.top + travel * offset / limit;
            let theme = self.theme();
            let color = if handle.hovered || handle.held {
                theme.text_weak
            } else {
                theme.control_active
            };
            let bar = Rect::new(track.left, top, track.width(), length);
            self.canvas.fill_round(bar, 3.0, color);
        }
        let offset = offset.clamp(0.0, limit).round();
        self.scrolls.insert(id, offset);
        self.push_clip(inner);
        Rect::new(inner.left, inner.top - offset, inner.width(), content)
    }

    pub fn end_scroll(&mut self) {
        self.pop_clip();
    }

    pub fn scroll_to(&mut self, id: Id, view: f32, top: f32, height: f32) {
        let offset = self.scrolls.entry(id).or_default();
        *offset = offset.min(top).max(top + height - view).max(0.0);
    }

    pub fn reset_scroll(&mut self, id: Id) {
        self.scrolls.remove(&id);
    }

    // Overlays

    pub fn is_open(&self, id: Id) -> bool {
        self.popup.as_ref().is_some_and(|p| p.id == id)
    }

    pub fn any_popup(&self) -> bool {
        self.popup.is_some()
    }

    pub fn close_popup(&mut self) {
        if let Some(popup) = self.popup.take() {
            self.edit = None;
            self.focus = popup.from_keyboard.then_some(popup.id);
            self.again = true;
        }
    }

    fn shadow(&self, rect: Rect, radius: f32) {
        let black = Color::hex(0).alpha(9);
        for step in 1..=6u8 {
            let grow = f32::from(step) * 1.5;
            let mut layer = rect.inset(-grow, -grow);
            layer.top += 4.0;
            layer.bottom += 4.0;
            self.canvas.fill_round(layer, radius + grow, black);
        }
    }

    /// Draws the open popup under what opened it. Returns the space inside.
    pub fn begin_popup(&mut self, width: f32, height: f32) -> Rect {
        let window = self.canvas.area();
        let anchor = self.popup.as_ref().map_or(window, |p| p.anchor);
        let (outer_width, outer_height) = (width + 16.0, height + 16.0);
        let below = anchor.bottom + 3.0;
        let top = if below + outer_height > window.bottom - 4.0 {
            (anchor.top - 3.0 - outer_height).max(4.0)
        } else {
            below
        };
        let left = anchor.left.min(window.right - outer_width - 4.0).max(4.0);
        let rect = Rect::new(left, top, outer_width, outer_height);
        self.layer = 2;
        self.covering.push((2, rect));
        self.shadow(rect, 6.0);
        self.canvas.fill_round(rect, 6.0, self.theme().window);
        self.canvas.stroke_round(rect, 6.0, 1.0, self.theme().line);
        rect.inset(8.0, 8.0)
    }

    pub fn end_popup(&mut self) {
        self.layer = 0;
    }

    /// Dims the window and draws a dialog, centred unless `top` is given.
    /// Returns the space inside.
    pub fn begin_modal(&mut self, width: f32, height: f32, top: Option<f32>) -> Rect {
        let window = self.canvas.area();
        self.canvas.fill(window, Color::hex(0).alpha(110));
        self.layer = 1;
        self.covering.push((1, window));
        let mut rect = window.centered(width, height);
        if let Some(top) = top {
            rect = Rect::new(rect.left, top, width, height);
        }
        self.shadow(rect, 8.0);
        self.canvas.fill_round(rect, 8.0, self.theme().window);
        self.canvas.stroke_round(rect, 8.0, 1.0, self.theme().line);
        rect.inset(12.0, 12.0)
    }

    /// Returns true when the user dismissed the dialog, with Escape or by
    /// clicking beside it.
    pub fn end_modal(&mut self, inside: Rect) -> bool {
        self.layer = 0;
        let outside = self.input.pressed
            && self
                .input
                .pointer
                .is_some_and(|p| !inside.inset(-12.0, -12.0).contains(p));
        outside || self.take_key(key::ESCAPE)
    }

    // Hints

    pub fn hint(&mut self, id: Id, text: &str) {
        self.hint_lines(id, || vec![TipLine::Text(text.to_owned())]);
    }

    /// Explains a control once the pointer has rested on it.
    pub fn hint_lines(&mut self, id: Id, lines: impl FnOnce() -> Vec<TipLine>) {
        if let Some(at) = self.input.pointer
            && (self.popup.is_none() || self.layer == 2)
        {
            self.tip = Some(Tip {
                owner: Some(id),
                at,
                lines: lines(),
            });
        }
    }

    /// Shows an explanation beside the pointer immediately.
    pub fn tip(&mut self, at: Pt, lines: Vec<TipLine>) {
        let owner = None;
        self.tip = Some(Tip { owner, at, lines });
    }

    fn draw_tip(&mut self) {
        let Some(tip) = self.tip.take() else {
            self.tip_since = None;
            return;
        };
        if let Some(owner) = tip.owner {
            let now = Instant::now();
            let known = self.tip_since.filter(|(id, _)| *id == owner);
            let (_, since) = *self.tip_since.insert(known.unwrap_or((owner, Some(now))));
            if self.input.down || self.input.released {
                // Once used, a control needs no explanation.
                self.tip_since = Some((owner, None));
                return;
            }
            let Some(since) = since else { return };
            let waited = now - since;
            if waited < TIP_DELAY {
                self.wake_after(TIP_DELAY - waited);
                return;
            }
        }
        let limit = TIP_WIDTH - 20.0;
        let mut width = 0.0f32;
        let mut height = 0.0;
        for line in &tip.lines {
            let (w, h) = match line {
                TipLine::Strong(t) | TipLine::Weak(t) => (self.width(t), 19.0),
                TipLine::Text(t) => self.canvas.wrapped_size(t, Font::Body, limit),
                TipLine::Rule => (0.0, 9.0),
                TipLine::Row {
                    swatch,
                    left,
                    right,
                    alert,
                } => {
                    let lead = if swatch.is_some() { 20.0 } else { 0.0 };
                    let alert = alert.as_ref().map_or(0.0, |a| self.width(a) + GAP);
                    let all = lead + self.width(left) + 14.0 + self.width(right) + alert;
                    (all, 19.0)
                }
            };
            width = width.max(w);
            height += h;
        }
        let window = self.canvas.area();
        let (width, height) = (width.min(limit).ceil() + 20.0, height + 14.0);
        let mut left = tip.at.x + 14.0;
        if left + width > window.right - 4.0 {
            left = tip.at.x - 14.0 - width;
        }
        let top = (tip.at.y + 18.0).min(window.bottom - height - 4.0).max(4.0);
        let rect = Rect::new(left.max(4.0), top, width, height);
        let theme = self.theme();
        self.shadow(rect, 6.0);
        self.canvas.fill_round(rect, 6.0, theme.window);
        self.canvas.stroke_round(rect, 6.0, 1.0, theme.line);
        let mut rest = rect.inset(10.0, 7.0);
        for line in tip.lines {
            let mut row = Rect {
                bottom: rest.top + 19.0,
                ..rest
            };
            match line {
                TipLine::Strong(t) => self.strong(row, &t),
                TipLine::Weak(t) => self.weak(row, &t),
                TipLine::Text(t) => {
                    let (_, h) = self.canvas.wrapped_size(&t, Font::Body, limit);
                    let place = Rect {
                        right: rest.left + limit,
                        ..rest
                    };
                    self.canvas.wrapped(place, &t, Font::Body, theme.text);
                    rest.top += h;
                    continue;
                }
                TipLine::Rule => {
                    self.rule(rest.left, rest.right, rest.top + 4.0);
                    rest.top += 9.0;
                    continue;
                }
                TipLine::Row {
                    swatch,
                    left,
                    right,
                    alert,
                } => {
                    if let Some(color) = swatch {
                        self.swatch(row.cut_left(12.0), color);
                        row.left += GAP;
                    }
                    if let Some(alert) = alert {
                        let place = right_of(&mut row, self.width(&alert));
                        self.canvas
                            .text(place, &alert, Font::Body, theme.error, Align::Left);
                    }
                    let value = self.width(&right);
                    let place = row.cut_right(value);
                    self.strong(place, &right);
                    row.right -= 14.0;
                    self.label(row, &left);
                }
            }
            rest.top += 19.0;
        }
    }

    // Text entry

    /// Returns true when the text changed.
    pub fn text_field(
        &mut self,
        id: Id,
        rect: Rect,
        text: &mut String,
        placeholder: &str,
        enabled: bool,
    ) -> bool {
        self.field(id, rect, text, placeholder, enabled, false)
    }

    /// A text field that shows dots and does not let its text be copied.
    pub fn secret_field(
        &mut self,
        id: Id,
        rect: Rect,
        text: &mut String,
        placeholder: &str,
        enabled: bool,
    ) -> bool {
        self.field(id, rect, text, placeholder, enabled, true)
    }

    fn field(
        &mut self,
        id: Id,
        rect: Rect,
        text: &mut String,
        placeholder: &str,
        enabled: bool,
        secret: bool,
    ) -> bool {
        let theme = self.theme();
        let inner = rect.inset(8.0, 0.0);
        if enabled {
            self.register(id);
            if self.pointer_in(rect).is_some() {
                self.cursor = Cursor::Text;
            }
            let response = self.touch(id, rect);
            if self.input.pressed && response.held {
                self.focus = Some(id);
            }
        } else if self.focus == Some(id) {
            self.focus = None;
        }
        let focused = enabled && self.focus == Some(id);
        let mut changed = false;
        if focused {
            let mut edit = self.edit.take().filter(|e| e.id == id).unwrap_or(Edit {
                id,
                caret: text.len(),
                anchor: 0,
                offset: 0.0,
                number: String::new(),
            });
            edit.caret = edit.caret.min(text.len());
            edit.anchor = edit.anchor.min(text.len());
            if let Some(p) = self.input.pointer.filter(|_| self.active == Some(id)) {
                if self.input.double {
                    (edit.anchor, edit.caret) = (0, text.len());
                    self.active = None;
                } else {
                    edit.caret = self.caret_at(text, p.x - inner.left + edit.offset, secret);
                    if self.input.pressed && !self.input.shift {
                        edit.anchor = edit.caret;
                    }
                }
            }
            changed = self.type_into(text, &mut edit, secret);
            let caret = self.width(&shown(&text[..edit.caret], secret));
            let room = inner.width() - 2.0;
            edit.offset = edit.offset.min(caret).max(caret - room).max(0.0);
            self.edit = Some(edit);
        }
        self.canvas.fill_round(rect, 4.0, theme.graph);
        let edge = if focused { theme.accent } else { theme.line };
        self.canvas.stroke_round(rect, 4.0, 1.0, edge);
        self.push_clip(inner);
        let offset = self
            .edit
            .as_ref()
            .filter(|_| focused)
            .map_or(0.0, |e| e.offset);
        let start = inner.left - offset;
        if text.is_empty() {
            self.weak(inner, placeholder);
        } else {
            let mut place = inner;
            place.left = start;
            place.right = start + 1e4;
            if focused && let Some(edit) = &self.edit {
                let (from, to) = selection(edit);
                let (a, b) = (
                    self.width(&shown(&text[..from], secret)),
                    self.width(&shown(&text[..to], secret)),
                );
                if a < b {
                    let mark = rect.centered(0.0, 18.0);
                    let mark = Rect::new(start + a, mark.top, b - a, 18.0);
                    self.canvas.fill(mark, theme.selection);
                }
            }
            self.label(place, &shown(text, secret));
        }
        if focused && let Some(caret) = self.edit.as_ref().map(|e| e.caret) {
            let x = start + self.width(&shown(&text[..caret], secret));
            let line = Rect::new(x, rect.center().y - 8.0, 1.0, 16.0);
            self.canvas.fill(line, theme.text_strong);
        }
        self.pop_clip();
        changed
    }

    /// The character boundary nearest to `x`.
    fn caret_at(&mut self, text: &str, x: f32, secret: bool) -> usize {
        let mut stops: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        stops.push(text.len());
        let after = stops.partition_point(|&i| self.width(&shown(&text[..i], secret)) < x);
        let after = after.min(stops.len() - 1);
        let before = after.saturating_sub(1);
        let far = self.width(&shown(&text[..stops[after]], secret)) - x;
        if x - self.width(&shown(&text[..stops[before]], secret)) < far {
            stops[before]
        } else {
            stops[after]
        }
    }

    fn type_into(&mut self, text: &mut String, edit: &mut Edit, secret: bool) -> bool {
        let (from, to) = selection(edit);
        let mut insert = std::mem::take(&mut self.input.typed);
        let mut erase = None;
        let (ctrl, shift) = (self.input.ctrl, self.input.shift);
        let mut used = true;
        let go = |edit: &mut Edit, to: usize| {
            edit.caret = to;
            if !shift {
                edit.anchor = to;
            }
        };
        match self.input.key {
            Some(key::LEFT) if from != to && !shift => go(edit, from),
            Some(key::RIGHT) if from != to && !shift => go(edit, to),
            Some(key::LEFT) => go(edit, before(text, edit.caret, ctrl)),
            Some(key::RIGHT) => go(edit, after(text, edit.caret, ctrl)),
            Some(key::HOME) => go(edit, 0),
            Some(key::END) => go(edit, text.len()),
            Some(key::BACKSPACE) if from != to => erase = Some((from, to)),
            Some(key::BACKSPACE) => erase = Some((before(text, from, ctrl), from)),
            Some(key::DELETE) if from != to => erase = Some((from, to)),
            Some(key::DELETE) => erase = Some((from, after(text, from, ctrl))),
            Some(key) if ctrl && key == u16::from(b'A') => {
                (edit.anchor, edit.caret) = (0, text.len());
            }
            Some(key) if ctrl && key == u16::from(b'C') => {
                if from != to && !secret {
                    window::copy_text(&text[from..to]);
                }
            }
            Some(key) if ctrl && key == u16::from(b'X') => {
                if from != to && !secret {
                    window::copy_text(&text[from..to]);
                    erase = Some((from, to));
                }
            }
            Some(key) if ctrl && key == u16::from(b'V') => {
                let pasted = window::paste_text().unwrap_or_default();
                insert.push_str(pasted.lines().next().unwrap_or_default());
            }
            _ => used = false,
        }
        if used {
            self.input.key = None;
        }
        if erase.is_none() && !insert.is_empty() {
            erase = Some((from, to));
        }
        let Some((from, to)) = erase else {
            return false;
        };
        let changed = from != to || !insert.is_empty();
        text.replace_range(from..to, &insert);
        edit.caret = from + insert.len();
        edit.anchor = edit.caret;
        changed
    }

    /// Returns the new value whenever a valid one was typed or stepped to.
    pub fn number_field(
        &mut self,
        id: Id,
        rect: Rect,
        value: f64,
        range: RangeInclusive<f64>,
        enabled: bool,
    ) -> Option<f64> {
        let editing = self.edit.as_ref().filter(|e| e.id == id);
        let mut text = match editing {
            Some(edit) if self.focus == Some(id) => edit.number.clone(),
            _ => value.to_string(),
        };
        let mut result = None;
        if self.text_field(id, rect, &mut text, "", enabled) {
            let typed = text.trim().parse().ok();
            result = typed.filter(|v| range.contains(v));
        }
        if self.focus == Some(id) {
            let step = if self.take_key(key::UP) {
                1.0
            } else if self.take_key(key::DOWN) {
                -1.0
            } else {
                0.0
            };
            if step != 0.0 {
                let next = (value + step).clamp(*range.start(), *range.end());
                text = next.to_string();
                result = Some(next);
            }
            if !text.trim().parse().is_ok_and(|v| range.contains(&v)) {
                let color = self.theme().error;
                self.canvas.stroke_round(rect, 4.0, 1.0, color);
            }
        }
        if let Some(edit) = self.edit.as_mut().filter(|e| e.id == id) {
            edit.number = text;
        }
        result
    }
}

/// The text as drawn.
fn shown(text: &str, secret: bool) -> Cow<'_, str> {
    if secret {
        "•".repeat(text.chars().count()).into()
    } else {
        text.into()
    }
}

fn selection(edit: &Edit) -> (usize, usize) {
    (edit.caret.min(edit.anchor), edit.caret.max(edit.anchor))
}

/// The start of the character, or word, before `at`.
fn before(text: &str, at: usize, word: bool) -> usize {
    let head = &text[..at];
    if word {
        let trimmed = head.trim_end();
        return trimmed.rfind(' ').map_or(0, |i| i + 1);
    }
    head.char_indices().next_back().map_or(0, |(i, _)| i)
}

/// The end of the character, or the start of the word, after `at`.
fn after(text: &str, at: usize, word: bool) -> usize {
    let tail = &text[at..];
    if word {
        let Some(space) = tail.find(' ') else {
            return text.len();
        };
        let rest = tail[space..].trim_start();
        return text.len() - rest.len();
    }
    tail.chars().next().map_or(at, |c| at + c.len_utf8())
}

/// Lays controls out from left to right, wrapping when out of room.
pub struct Flow {
    area: Rect,
    x: f32,
    pub bottom: f32,
}

impl Flow {
    pub fn new(area: Rect) -> Self {
        Self {
            x: area.left,
            bottom: area.top + CONTROL_HEIGHT,
            area,
        }
    }

    pub fn place(&mut self, width: f32) -> Rect {
        if self.x > self.area.left && self.x + width > self.area.right {
            self.x = self.area.left;
            self.bottom += CONTROL_HEIGHT + 5.0;
        }
        let top = self.bottom - CONTROL_HEIGHT;
        let rect = Rect::new(self.x, top, width, CONTROL_HEIGHT);
        self.x += width + GAP;
        rect
    }

    /// Draws a line between groups of controls.
    pub fn separate(&mut self, ui: &Ui) {
        if self.x > self.area.left {
            let top = self.bottom - CONTROL_HEIGHT + 3.0;
            let line = Rect::new(self.x, top, 1.0, CONTROL_HEIGHT - 6.0);
            ui.canvas.fill(line, ui.theme().line);
            self.x += 1.0 + GAP;
        }
    }
}

/// Takes `width` from the left or right of `row`, leaving a gap.
pub fn left_of(row: &mut Rect, width: f32) -> Rect {
    let cut = row.cut_left(width);
    row.left += GAP;
    cut
}

pub fn right_of(row: &mut Rect, width: f32) -> Rect {
    let cut = row.cut_right(width);
    row.right -= GAP;
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_by_character_and_word() {
        let text = "één cpu  time";
        assert_eq!(before(text, 2, false), 0);
        assert_eq!(after(text, 0, false), 2);
        assert_eq!(after(text, 0, true), 6);
        assert_eq!(before(text, text.len(), true), 11);
        assert_eq!(before(text, 11, true), 6);
        assert_eq!(after(text, 11, true), text.len());
        assert_eq!(before(text, 0, true), 0);
    }

    #[test]
    fn typed_units_become_text() {
        let mut input = Input::default();
        for unit in "aé🦀b".encode_utf16() {
            input.push_unit(unit);
        }
        assert_eq!(input.typed, "aé🦀b");
    }
}
