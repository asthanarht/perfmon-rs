//! The Add Counters dialog, laid out like perfmon's.

use std::{
    collections::{BTreeSet, HashSet},
    sync::Arc,
};

use perfmon_pdh::{Catalog, CounterPath, ObjectInfo};

use crate::ui::{
    canvas::{Align, Font},
    geometry::Rect,
    widgets::{Button, CONTROL_HEIGHT, GAP, Id, Ui, id, key, left_of, right_of},
};

const ROW_HEIGHT: f32 = 22.0;
const ALL: &str = "*";
const DESCRIPTION: f32 = 64.0;
const INSTANCES: f32 = 122.0;

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Object(usize),
    Counter(usize, usize),
}

#[derive(Default)]
pub struct AddDialog {
    open: bool,
    filter: String,
    instance_filter: String,
    expanded: HashSet<String>,
    /// Object and counter names, which survive a catalog refresh.
    selected: Option<(String, String)>,
    instances: BTreeSet<String>,
    staged: Vec<CounterPath>,
    show_description: bool,
    rows: Vec<Row>,
    rows_for: Option<(String, Arc<Catalog>)>,
    /// The row the arrow keys are on.
    cursor: Option<Row>,
}

pub enum Outcome {
    Add(Vec<CounterPath>),
    Refresh,
}

impl AddDialog {
    pub fn open(&mut self, ui: &mut Ui) {
        self.open = true;
        self.staged.clear();
        ui.focus(id("add-filter"));
        ui.redraw();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        catalog: &Arc<Catalog>,
        monitored: &HashSet<String>,
    ) -> Option<Outcome> {
        if !self.open {
            return None;
        }
        self.update_rows(catalog);
        let window = ui.canvas.area();
        let width = (window.width() - 60.0).min(880.0);
        let height = (window.height() - 80.0).min(600.0);
        let inside = ui.begin_modal(width, height, None);
        let mut outcome = None;
        let mut close = false;

        let mut rest = inside;
        let mut title = rest.cut_top(26.0);
        if catalog.loading {
            let text = "Reading counters…";
            let place = right_of(&mut title, ui.width(text));
            ui.weak(place, text);
        } else {
            let button = Button::new("Refresh").hint("Look for new counters and instances");
            let place = right_of(&mut title, ui.button_width(&button));
            let place = place.centered(place.width(), CONTROL_HEIGHT);
            if ui.button(id("refresh"), place, &button) {
                outcome = Some(Outcome::Refresh);
            }
        }
        let theme = ui.theme();
        let name = "Add counters";
        let place = left_of(&mut title, 130.0);
        ui.canvas
            .text(place, name, Font::Heading, theme.text_strong, Align::Left);
        if let Some(error) = &catalog.error {
            ui.canvas
                .text(title, error, Font::Body, theme.error, Align::Left);
        }
        rest.cut_top(GAP);

        let mut footer = rest.cut_bottom(CONTROL_HEIGHT);
        rest.cut_bottom(GAP);
        if self.show_description {
            let place = rest.cut_bottom(DESCRIPTION);
            self.show_description_box(ui, place, catalog);
        }
        let pane = (rest.width() - 14.0) / 2.0;
        self.available(ui, rest.cut_left(pane), catalog);
        self.staged(ui, rest.cut_right(pane), monitored);

        let count = self.staged.len();
        let label = match count {
            0 => "Add to graph".to_owned(),
            1 => "Add 1 counter to graph".to_owned(),
            _ => format!("Add {count} counters to graph"),
        };
        let button = Button::primary(&label).enabled(count > 0);
        let add = right_of(&mut footer, ui.button_width(&button));
        let cancel = Button::new("Cancel");
        let place = right_of(&mut footer, ui.button_width(&cancel));
        let text = "Show description";
        let toggle = left_of(&mut footer, ui.width(text) + 26.0);
        if ui.checkbox(
            id("show-description"),
            toggle,
            text,
            &mut self.show_description,
        ) {
            ui.redraw();
        }
        close |= ui.button(id("cancel"), place, &cancel);
        if ui.button(id("add"), add, &button) {
            outcome = Some(Outcome::Add(std::mem::take(&mut self.staged)));
            close = true;
        }
        if ui.end_modal(inside) || close {
            self.open = false;
            ui.clear_focus();
            ui.redraw();
        }
        outcome
    }

    /// Flattens the tree, so that only rows on screen need drawing.
    fn update_rows(&mut self, catalog: &Arc<Catalog>) {
        if let Some((filter, known)) = &self.rows_for
            && *filter == self.filter
            && Arc::ptr_eq(known, catalog)
        {
            return;
        }
        let words: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        self.rows.clear();
        for (o, object) in catalog.objects.iter().enumerate() {
            let name = object.name.to_lowercase();
            let matching = object.counters.iter().enumerate().filter(|(_, counter)| {
                let counter = counter.name.to_lowercase();
                words
                    .iter()
                    .all(|w| name.contains(w) || counter.contains(w))
            });
            let matching: Vec<_> = matching.map(|(c, _)| Row::Counter(o, c)).collect();
            if words.is_empty() || !matching.is_empty() {
                self.rows.push(Row::Object(o));
                if !words.is_empty() || self.expanded.contains(&object.name) {
                    self.rows.extend(matching);
                }
            }
        }
        self.rows_for = Some((self.filter.clone(), Arc::clone(catalog)));
    }

    fn is_expanded(&self, object: &ObjectInfo) -> bool {
        !self.filter.trim().is_empty() || self.expanded.contains(&object.name)
    }

    fn toggle(&mut self, object: &ObjectInfo) {
        if !self.expanded.remove(&object.name) {
            self.expanded.insert(object.name.clone());
        }
        self.rows_for = None;
    }

    fn select(&mut self, object: &ObjectInfo, counter: &str) {
        if self.selected.as_ref().is_none_or(|s| s.0 != object.name) {
            self.instance_filter.clear();
            self.instances = object
                .default_instance()
                .map(str::to_owned)
                .into_iter()
                .collect();
        }
        self.selected = Some((object.name.clone(), counter.to_owned()));
    }

    fn selected_object<'a>(&self, catalog: &'a Catalog) -> Option<&'a ObjectInfo> {
        let (object, _) = self.selected.as_ref()?;
        catalog.objects.iter().find(|o| o.name == *object)
    }

    fn available(&mut self, ui: &mut Ui, area: Rect, catalog: &Catalog) {
        let mut rest = area;
        let field = id("add-filter");
        let place = rest.cut_top(CONTROL_HEIGHT);
        // Taken before the text field sees them.
        let mut stage = self.tree_keys(ui, field, catalog);
        let placeholder = "Filter objects and counters";
        if ui.text_field(field, place, &mut self.filter, placeholder, true) {
            self.cursor = None;
            ui.reset_scroll(id("tree"));
            ui.redraw();
        }
        rest.cut_top(6.0);
        let mut bottom = rest.cut_bottom(CONTROL_HEIGHT);
        rest.cut_bottom(6.0);
        let instances = rest.cut_bottom(INSTANCES.min(rest.height() / 2.0) + CONTROL_HEIGHT + 4.0);
        rest.cut_bottom(6.0);

        stage |= self.tree(ui, rest, catalog);
        self.instance_box(ui, instances, catalog);
        let button = Button::new("Add to list  ►").enabled(self.can_stage(catalog));
        let place = left_of(&mut bottom, ui.button_width(&button));
        if ui.button(id("stage"), place, &button) || stage {
            self.stage(catalog);
            ui.redraw();
        }
    }

    /// Arrow keys walk the tree and Enter opens an object or, by returning
    /// true, stages a counter. They work from the filter field too.
    fn tree_keys(&mut self, ui: &mut Ui, field: Id, catalog: &Catalog) -> bool {
        let in_field = ui.is_focused(field);
        if !in_field && !ui.is_focused(id("tree-focus")) {
            return false;
        }
        let place = self
            .cursor
            .and_then(|c| self.rows.iter().position(|r| *r == c));
        let next = if ui.take_key(key::DOWN) {
            Some(place.map_or(0, |i| i + 1))
        } else if ui.take_key(key::UP) {
            Some(place.map_or(0, |i| i.saturating_sub(1)))
        } else {
            None
        };
        if let Some(next) = next {
            let next = next.min(self.rows.len().saturating_sub(1));
            self.cursor = self.rows.get(next).copied();
            if let Some(Row::Counter(o, c)) = self.cursor {
                let object = &catalog.objects[o];
                self.select(object, &object.counters[c].name);
            }
            // The view is at least this high; close enough to keep up with.
            ui.scroll_to(
                id("tree"),
                ROW_HEIGHT * 4.0,
                next as f32 * ROW_HEIGHT,
                ROW_HEIGHT,
            );
            ui.redraw();
        } else if place.is_some() && ui.take_key(key::ENTER) {
            match self.cursor {
                Some(Row::Object(o)) => {
                    self.toggle(&catalog.objects[o]);
                    ui.redraw();
                }
                Some(Row::Counter(..)) => return true,
                None => {}
            }
        }
        false
    }

    /// Returns true when a counter was double-clicked.
    fn tree(&mut self, ui: &mut Ui, area: Rect, catalog: &Catalog) -> bool {
        let inner = ui.list_frame(area);
        ui.list_focus(id("tree-focus"), area);
        if self.rows.is_empty() && !catalog.loading {
            let mut line = inner.inset(4.0, 0.0);
            ui.weak(line.cut_top(ROW_HEIGHT), "No counters match this filter.");
        }
        let mut stage = false;
        let mut toggled = None;
        let content = self.rows.len() as f32 * ROW_HEIGHT;
        let table = ui.begin_scroll(id("tree"), inner, content);
        for i in visible(table.top, inner, self.rows.len()) {
            let top = table.top + i as f32 * ROW_HEIGHT;
            let place = Rect::new(table.left, top, table.width(), ROW_HEIGHT);
            let row = self.rows[i];
            let mut text = place.inset(6.0, 0.0);
            match row {
                Row::Object(o) => {
                    let object = &catalog.objects[o];
                    let current = self.cursor == Some(row);
                    if ui.list_row(id(("tree", i)), place, current).clicked {
                        toggled = Some(o);
                        self.cursor = Some(row);
                    }
                    let arrow = if self.is_expanded(object) {
                        "▼"
                    } else {
                        "►"
                    };
                    ui.weak(text.cut_left(18.0), arrow);
                    ui.strong(text, &object.name);
                }
                Row::Counter(o, c) => {
                    let object = &catalog.objects[o];
                    let counter = &object.counters[c].name;
                    let current = self
                        .selected
                        .as_ref()
                        .is_some_and(|s| s.0 == object.name && s.1 == *counter);
                    let response = ui.list_row(id(("tree", i)), place, current);
                    if response.clicked || response.double {
                        self.select(object, counter);
                        self.cursor = Some(row);
                        ui.redraw();
                    }
                    stage |= response.double;
                    text.cut_left(24.0);
                    ui.label(text, counter);
                }
            }
        }
        ui.end_scroll();
        if let Some(o) = toggled {
            self.toggle(&catalog.objects[o]);
            ui.redraw();
        }
        stage
    }

    fn instance_box(&mut self, ui: &mut Ui, area: Rect, catalog: &Catalog) {
        let object = self.selected_object(catalog);
        let mut rest = area;
        let mut row = rest.cut_top(CONTROL_HEIGHT);
        rest.cut_top(4.0);
        let field = right_of(&mut row, 160.0);
        ui.label(row, "Instances");
        let many = object.is_some_and(|o| o.instances.len() > 8);
        let filter = id("instance-filter");
        let placeholder = "Filter instances";
        if ui.text_field(filter, field, &mut self.instance_filter, placeholder, many) {
            ui.reset_scroll(id("instances"));
        }

        let inner = ui.list_frame(rest);
        let mut line = inner.inset(4.0, 0.0);
        let line = line.cut_top(ROW_HEIGHT);
        let Some(object) = object else {
            ui.weak(line, "Select a counter above.");
            return;
        };
        if !object.multi_instance {
            ui.weak(line, "This counter has a single instance.");
            return;
        }
        let needle = self.instance_filter.to_lowercase();
        let matches = |i: &&str| needle.is_empty() || i.to_lowercase().contains(&needle);
        let names = object.instances.iter().map(String::as_str);
        let names: Vec<&str> = std::iter::once(ALL).chain(names.filter(matches)).collect();
        if ui.list_focus(id("instances-focus"), rest).focused {
            let place = names.iter().position(|n| self.instances.contains(*n));
            let next = if ui.take_key(key::DOWN) {
                Some(place.map_or(0, |i| (i + 1).min(names.len() - 1)))
            } else if ui.take_key(key::UP) {
                Some(place.map_or(0, |i| i.saturating_sub(1)))
            } else {
                None
            };
            if let Some(next) = next {
                self.instances = [names[next].to_owned()].into();
                let top = next as f32 * ROW_HEIGHT;
                ui.scroll_to(id("instances"), inner.height(), top, ROW_HEIGHT);
            }
        }
        if ui.pointer_in(rest).is_some() {
            ui.hint(id("instances-hint"), "Ctrl+click selects several");
        }
        let content = names.len() as f32 * ROW_HEIGHT;
        let table = ui.begin_scroll(id("instances"), inner, content);
        for i in visible(table.top, inner, names.len()) {
            let name = names[i];
            let top = table.top + i as f32 * ROW_HEIGHT;
            let place = Rect::new(table.left, top, table.width(), ROW_HEIGHT);
            let current = self.instances.contains(name);
            if ui.list_row(id(("instance", i)), place, current).clicked {
                if ui.input.ctrl && name != ALL {
                    self.instances.remove(ALL);
                    if !self.instances.remove(name) {
                        self.instances.insert(name.to_owned());
                    }
                } else {
                    self.instances = [name.to_owned()].into();
                }
                ui.redraw();
            }
            let label = if name == ALL { "All instances" } else { name };
            ui.label(place.inset(6.0, 0.0), label);
        }
        ui.end_scroll();
    }

    fn can_stage(&self, catalog: &Catalog) -> bool {
        self.selected_object(catalog)
            .is_some_and(|o| !o.multi_instance || !self.instances.is_empty())
    }

    fn stage(&mut self, catalog: &Catalog) {
        let Some(object) = self.selected_object(catalog) else {
            return;
        };
        let Some((_, counter)) = &self.selected else {
            return;
        };
        let paths: Vec<_> = if object.multi_instance {
            let path = |i: &String| CounterPath::new(&object.name, Some(i), counter);
            self.instances.iter().map(path).collect()
        } else {
            vec![CounterPath::new(&object.name, None, counter)]
        };
        for path in paths {
            if !self.staged.iter().any(|p| p.key() == path.key()) {
                self.staged.push(path);
            }
        }
    }

    fn staged(&mut self, ui: &mut Ui, area: Rect, monitored: &HashSet<String>) {
        let mut rest = area;
        let mut row = rest.cut_top(CONTROL_HEIGHT);
        rest.cut_top(6.0);
        let clear = Button::new("Clear").enabled(!self.staged.is_empty());
        let place = right_of(&mut row, ui.button_width(&clear));
        if ui.button(id("clear-staged"), place, &clear) {
            self.staged.clear();
            ui.redraw();
        }
        ui.label(row, "To add");
        let inner = ui.list_frame(rest);
        if self.staged.is_empty() {
            let mut line = inner.inset(4.0, 0.0);
            let text = "Select counters on the left, then choose Add to list.";
            ui.weak(line.cut_top(ROW_HEIGHT), text);
            return;
        }
        let known = |path: &CounterPath| monitored.contains(&path.key());
        let height = |path: &CounterPath| ROW_HEIGHT + if known(path) { 18.0 } else { 0.0 };
        let content = self.staged.iter().map(height).sum();
        let mut table = ui.begin_scroll(id("staged"), inner, content);
        let mut removed = None;
        for (i, path) in self.staged.iter().enumerate() {
            let mut place = table.cut_top(height(path));
            let mut row = place.cut_top(ROW_HEIGHT);
            let button = Button::choice("×", false).hint("Remove from list");
            let cross = left_of(&mut row, 20.0).centered(20.0, 20.0);
            if ui.button(id(("unstage", i)), cross, &button) {
                removed = Some(i);
            }
            ui.label(row, &path.to_string());
            if known(path) {
                place.left = row.left;
                ui.weak(place, "Already on the graph; it will be skipped.");
            }
        }
        ui.end_scroll();
        if let Some(i) = removed {
            self.staged.remove(i);
            ui.redraw();
        }
    }

    fn show_description_box(&self, ui: &mut Ui, area: Rect, catalog: &Catalog) {
        let mut area = area;
        area.cut_top(4.0);
        ui.rule(area.left, area.right, area.top);
        area.cut_top(4.0);
        let text = self.description(catalog);
        let width = area.width() - 12.0;
        let (_, height) = ui.canvas.wrapped_size(&text, Font::Body, width);
        let color = ui.theme().text;
        let place = ui.begin_scroll(id("description"), area, height);
        let place = Rect::new(place.left, place.top, width, height);
        ui.canvas.wrapped(place, &text, Font::Body, color);
        ui.end_scroll();
    }

    fn description(&self, catalog: &Catalog) -> String {
        let Some((_, name)) = &self.selected else {
            return "Select a counter to see what it measures.".into();
        };
        let object = self.selected_object(catalog);
        let counter = object.and_then(|o| o.counters.iter().find(|c| c.name == *name));
        match counter.map(|c| c.description.as_str()) {
            Some("") | None if !catalog.descriptions_loaded => "Reading descriptions…".into(),
            Some("") | None => "Windows has no description for this counter.".into(),
            Some(text) => text.to_owned(),
        }
    }
}

/// Which rows of a list starting at `top` are inside `area`.
fn visible(top: f32, area: Rect, count: usize) -> std::ops::Range<usize> {
    let first = ((area.top - top) / ROW_HEIGHT).max(0.0) as usize;
    let last = ((area.bottom - top) / ROW_HEIGHT).ceil().max(0.0) as usize;
    first.min(count)..last.min(count)
}
