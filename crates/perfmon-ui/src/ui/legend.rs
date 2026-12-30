//! The table under the graph: one row per counter with live statistics.

use crate::{
    format,
    ui::{
        Action,
        canvas::{Align, Font},
        geometry::Rect,
        series::{SCALES, View, scale_label},
        widgets::{Button, Cursor, Ui, id},
    },
};

const ROW_HEIGHT: f32 = 24.0;
const HEADER_HEIGHT: f32 = 22.0;
const SHOW: f32 = 44.0;
const COLOR: f32 = 50.0;
const SCALE: f32 = 72.0;
const REMOVE: f32 = 30.0;
/// The least width of the counter column, which takes what others leave.
const COUNTER: f32 = 140.0;
const PADDING: f32 = 6.0;

/// Resizable columns: title, initial width and least width.
const COLUMNS: [(&str, f32, f32); 7] = [
    ("Instance", 150.0, 60.0),
    ("Object", 150.0, 60.0),
    ("Last", 82.0, 56.0),
    ("Average", 82.0, 56.0),
    ("Min", 82.0, 56.0),
    ("Max", 82.0, 56.0),
    ("Z-score", 82.0, 56.0),
];
const FIRST_NUMBER: usize = 2;
/// The columns to do without when there is no room, the first to go first.
const DISPENSABLE: [usize; 6] = [1, 6, 4, 5, 3, 0];

pub struct Legend {
    widths: [f32; COLUMNS.len()],
}

impl Default for Legend {
    fn default() -> Self {
        Self {
            widths: COLUMNS.map(|c| c.1),
        }
    }
}

/// Where the columns of one row are.
struct Cells {
    show: Rect,
    color: Rect,
    scale: Rect,
    counter: Rect,
    /// Without width when hidden for want of room.
    columns: [Rect; COLUMNS.len()],
    remove: Rect,
}

impl Legend {
    /// Shares out the width, squeezing the resizable columns if need be and
    /// then hiding some.
    fn cells(&self, mut row: Rect) -> Cells {
        let room = row.width() - SHOW - COLOR - SCALE - REMOVE - COUNTER;
        let mut least = COLUMNS.map(|c| c.2);
        let mut widths = self.widths;
        for i in DISPENSABLE {
            if least.iter().sum::<f32>() <= room {
                break;
            }
            (least[i], widths[i]) = (0.0, 0.0);
        }
        let narrowest: f32 = least.iter().sum();
        let wanted: f32 = widths.iter().sum();
        let share = if wanted > room {
            ((room - narrowest) / (wanted - narrowest).max(1.0)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let show = row.cut_left(SHOW);
        let color = row.cut_left(COLOR);
        let scale = row.cut_left(SCALE);
        let remove = row.cut_right(REMOVE);
        let mut columns = [row; COLUMNS.len()];
        for i in (0..COLUMNS.len()).rev() {
            columns[i] = row.cut_right(least[i] + (widths[i] - least[i]) * share);
        }
        Cells {
            show,
            color,
            scale,
            counter: row,
            columns,
            remove,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        views: &[View<'_>],
        selected: Option<&str>,
        actions: &mut Vec<Action>,
    ) {
        let mut body = area;
        let header = body.cut_top(HEADER_HEIGHT);
        let content = views.len() as f32 * ROW_HEIGHT;
        let table = ui.begin_scroll(id("legend"), body, content);
        for (i, view) in views.iter().enumerate() {
            let top = table.top + i as f32 * ROW_HEIGHT;
            if top + ROW_HEIGHT < body.top || top > body.bottom {
                continue;
            }
            let row = Rect::new(table.left, top, table.width(), ROW_HEIGHT);
            if i % 2 == 1 {
                ui.canvas.fill(row, ui.theme().stripe);
            }
            if view.series.alerting {
                let color = ui.theme().error;
                ui.canvas.fill(row, color.alpha(48));
                ui.canvas
                    .fill(Rect::new(row.left, row.top, 3.0, row.height()), color);
            }
            let is_selected = selected == Some(view.key.as_str());
            if ui
                .list_row(id(("row", &view.key)), row, is_selected)
                .clicked
            {
                actions.push(Action::Select(view.key.clone()));
            }
            show_row(ui, &self.cells(row), view, actions);
        }
        ui.end_scroll();

        let cells = self.cells(Rect {
            right: table.right,
            ..header
        });
        let titles = [
            (cells.show, "Show"),
            (cells.color, "Color"),
            (cells.scale, "Scale"),
            (cells.counter, "Counter"),
        ];
        for (cell, title) in titles {
            ui.weak(cell.inset(PADDING, 0.0), title);
        }
        let weak = ui.theme().text_weak;
        for (i, cell) in cells.columns.into_iter().enumerate() {
            if cell.width() <= 0.0 {
                continue;
            }
            let align = if i < FIRST_NUMBER {
                Align::Left
            } else {
                Align::Right
            };
            let inner = cell.inset(PADDING, 0.0);
            ui.canvas.text(inner, COLUMNS[i].0, Font::Body, weak, align);
            let edge = Rect::new(cell.left - 3.0, header.top, 6.0, header.height());
            let line = Rect::new(cell.left, header.top + 4.0, 1.0, header.height() - 8.0);
            ui.canvas.fill(line, ui.theme().line);
            if let Some(x) = ui.splitter(id(("column", i)), edge, Cursor::Horizontal) {
                self.widths[i] = (cell.right - x).clamp(COLUMNS[i].2, 600.0);
                ui.redraw();
            }
        }
        ui.rule(area.left, area.right, header.bottom);
    }

    /// The open scale menu, drawn over everything else.
    pub fn show_menu(&self, ui: &mut Ui, views: &[View<'_>], actions: &mut Vec<Action>) {
        let open = |v: &&View<'_>| ui.is_open(id(("scale", &v.key)));
        let Some(view) = views.iter().find(open) else {
            return;
        };
        let mut place = ui.begin_popup(110.0, 16.0 * 22.0);
        let auto = format!("Auto ({})", scale_label(view.style.auto_scale));
        let mut chosen = None;
        let choices = std::iter::once(None).chain(SCALES.into_iter().rev().map(Some));
        for (i, scale) in choices.enumerate() {
            let label = scale.map_or_else(|| auto.clone(), scale_label);
            let item = Button::menu_item(&label, view.style.scale == scale);
            if ui.button(id(("scale-item", i)), place.cut_top(22.0), &item) {
                chosen = Some(scale);
            }
        }
        ui.end_popup();
        if let Some(scale) = chosen {
            actions.push(Action::SetScale(view.key.clone(), scale));
            ui.close_popup();
        }
    }
}

fn show_row(ui: &mut Ui, cells: &Cells, view: &View<'_>, actions: &mut Vec<Action>) {
    let theme = ui.theme();
    let key = &view.key;
    let color = if view.style.visible {
        theme.text
    } else {
        theme.text_weak
    };
    let mut visible = view.style.visible;
    let place = cells.show.centered(16.0, 16.0);
    if ui.checkbox(id(("show", key)), place, "", &mut visible) {
        actions.push(Action::SetVisible(key.clone(), visible));
    }

    let swatch = cells.color.centered(20.0, 14.0);
    let button = id(("color", key));
    let response = ui.interact(button, swatch, true);
    ui.canvas.fill_round(swatch, 3.0, view.style.color);
    if response.hovered || response.focused {
        ui.canvas.stroke_round(swatch, 3.0, 1.5, theme.text_strong);
        ui.hint(button, "Change the color");
    }
    if response.clicked {
        actions.push(Action::PickColor(key.clone()));
    }

    let label = scale_label(view.style.scale());
    let scale = Button::choice(&label, false).hint("Multiplier applied to values on the graph");
    let place = cells.scale.inset(3.0, 2.0);
    ui.menu_button(id(("scale", key)), place, &scale);

    let path = &view.series.path;
    let instance = path.instance.as_deref().unwrap_or("–");
    let texts = [
        (cells.counter, path.counter.as_str()),
        (cells.columns[0], instance),
        (cells.columns[1], path.object.as_str()),
    ];
    for (cell, text) in texts.into_iter().filter(|(c, _)| c.width() > 0.0) {
        let inner = cell.inset(PADDING, 0.0);
        ui.canvas.text(inner, text, Font::Body, color, Align::Left);
    }
    let stats = &view.series.stats;
    let numbers = [stats.last, stats.avg, stats.min, stats.max];
    let numbers = cells.columns[FIRST_NUMBER..].iter().zip(numbers);
    for (cell, value) in numbers.filter(|(c, _)| c.width() > 0.0) {
        let (inner, text) = (cell.inset(PADDING, 0.0), format::optional(value));
        ui.canvas
            .text(inner, &text, Font::Body, color, Align::Right);
    }
    let anomalous = view.series.samples.last().is_some_and(|s| s.is_anomaly());
    let color = if anomalous { theme.error } else { color };
    let text = stats.z_score.map_or("–".into(), |z| format!("{z:+.1}"));
    let cell = cells.columns[COLUMNS.len() - 1];
    if cell.width() > 0.0 {
        let inner = cell.inset(PADDING, 0.0);
        ui.canvas
            .text(inner, &text, Font::Body, color, Align::Right);
    }

    let remove = Button::choice("×", false).hint("Remove counter (Delete)");
    let place = cells.remove.centered(20.0, 20.0);
    if ui.button(id(("remove", key)), place, &remove) {
        actions.push(Action::Remove(key.clone()));
    }
}
