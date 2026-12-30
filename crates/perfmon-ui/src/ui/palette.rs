//! The Ctrl+K search palette.

use std::{collections::HashSet, sync::Arc};

use perfmon_pdh::{Catalog, CounterPath};

use crate::{
    search::{Hit, SearchWorker},
    ui::{
        canvas::{Align, Font},
        geometry::Rect,
        widgets::{Ui, id, key, left_of, right_of},
    },
};

const ROW_HEIGHT: f32 = 40.0;
const FIELD_HEIGHT: f32 = 32.0;
const FOOTER: f32 = 30.0;
const TOP: f32 = 72.0;

#[derive(Default)]
pub struct Palette {
    open: bool,
    query: String,
    cursor: usize,
    asked: Option<(String, Arc<Catalog>)>,
}

impl Palette {
    pub fn open(&mut self, ui: &mut Ui) {
        *self = Self {
            open: true,
            ..Default::default()
        };
        ui.reset_scroll(id("palette-list"));
        ui.redraw();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Returns the counter that was chosen, if any.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        catalog: &Arc<Catalog>,
        search: &SearchWorker,
        monitored: &HashSet<String>,
    ) -> Option<CounterPath> {
        if !self.open {
            return None;
        }
        self.ask(catalog, search);
        let results = search.results();
        let hits = &results.hits;
        let window = ui.canvas.area();
        let room = (window.height() - 220.0).clamp(120.0, 440.0);
        let content = hits.len() as f32 * ROW_HEIGHT;
        let list = if hits.is_empty() {
            60.0
        } else {
            content.min(room)
        };

        // Taken before the text field sees them.
        let last = hits.len().saturating_sub(1);
        self.cursor = self.cursor.min(last);
        let before = self.cursor;
        if ui.take_key(key::UP) {
            self.cursor = self.cursor.saturating_sub(1);
        } else if ui.take_key(key::DOWN) {
            self.cursor = (self.cursor + 1).min(last);
        }
        if self.cursor != before {
            let top = self.cursor as f32 * ROW_HEIGHT;
            ui.scroll_to(id("palette-list"), list, top, ROW_HEIGHT);
        }
        let mut chosen = None;
        // Enter must not act on results for text that has since changed.
        if ui.take_key(key::ENTER) && results.query == self.query {
            let all = ui.input.shift;
            chosen = hits.get(self.cursor).map(|hit| path(hit, all));
        }

        let width = (window.width() - 48.0).min(640.0);
        let height = FIELD_HEIGHT + 6.0 + list + FOOTER + 24.0;
        let inside = ui.begin_modal(width + 24.0, height, Some(TOP));
        let mut rest = inside;
        let field = id("palette-field");
        ui.focus(field);
        let place = rest.cut_top(FIELD_HEIGHT);
        let placeholder = "Search counters, for example \"cpu time\" or \"chrome memory\"";
        if ui.text_field(field, place, &mut self.query, placeholder, true) {
            self.cursor = 0;
            ui.reset_scroll(id("palette-list"));
            self.ask(catalog, search);
        }
        rest.cut_top(6.0);
        let area = rest.cut_top(list);
        if hits.is_empty() {
            let mut line = area.inset(8.0, 6.0);
            let line = line.cut_top(20.0);
            if let Some(error) = &catalog.error {
                let color = ui.theme().error;
                ui.canvas.text(line, error, Font::Body, color, Align::Left);
            } else if catalog.objects.is_empty() {
                ui.weak(line, "Reading the list of counters…");
            } else if results.query == self.query {
                ui.weak(line, "No counters match. Try fewer or shorter words.");
            }
        }
        let table = ui.begin_scroll(id("palette-list"), area, content);
        for (i, hit) in hits.iter().enumerate() {
            let top = table.top + i as f32 * ROW_HEIGHT;
            if top + ROW_HEIGHT < area.top || top > area.bottom {
                continue;
            }
            let row = Rect::new(table.left, top, table.width(), ROW_HEIGHT);
            if ui.list_row(id(("hit", i)), row, i == self.cursor).clicked {
                chosen = Some(path(hit, ui.input.shift));
            }
            let monitored = monitored.contains(&path(hit, false).key());
            show_hit(ui, row.inset(10.0, 3.0), hit, monitored);
        }
        ui.end_scroll();
        ui.rule(rest.left, rest.right, rest.top + 4.0);
        rest.cut_top(10.0);
        ui.weak(
            rest,
            "Enter adds the counter. Shift+Enter adds every instance. Esc closes.",
        );
        if ui.end_modal(inside) || chosen.is_some() {
            self.open = false;
            ui.clear_focus();
            ui.redraw();
        }
        chosen
    }

    /// Starts a search unless one for the same text is already under way.
    fn ask(&mut self, catalog: &Arc<Catalog>, search: &SearchWorker) {
        let stale = self
            .asked
            .as_ref()
            .is_none_or(|(query, asked)| *query != self.query || !Arc::ptr_eq(asked, catalog));
        if stale {
            search.query(&self.query, catalog);
            self.asked = Some((self.query.clone(), Arc::clone(catalog)));
        }
    }
}

fn path(hit: &Hit, all: bool) -> CounterPath {
    let instance = if all && hit.multi_instance {
        Some("*")
    } else {
        hit.instance.as_deref()
    };
    CounterPath::new(&hit.object, instance, &hit.counter)
}

fn show_hit(ui: &mut Ui, mut area: Rect, hit: &Hit, monitored: bool) {
    let mut row = area.cut_top(19.0);
    if monitored {
        let note = "Already on the graph";
        let place = right_of(&mut row, ui.width(note));
        ui.weak(place, note);
    }
    let width = ui.width(&hit.counter).min(row.width());
    ui.strong(left_of(&mut row, width), &hit.counter);
    match &hit.instance {
        Some(instance) => ui.label(row, &format!("{} ({instance})", hit.object)),
        None => ui.label(row, &hit.object),
    }
    let description = hit.description.lines().next().unwrap_or_default();
    let color = ui.theme().text_weak;
    ui.canvas
        .text(area, description, Font::Small, color, Align::Left);
}
