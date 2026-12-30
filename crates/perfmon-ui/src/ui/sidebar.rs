//! The navigation tree, laid out like the one of Performance Monitor.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use chrono::NaiveDateTime;

use crate::{
    collector_set::Listing,
    ui::{
        canvas::{Align, Font},
        geometry::{Pt, Rect, pt},
        widgets::{Button, Flow, GAP, Ui, id, key},
    },
};

const ROW: f32 = 24.0;
const INDENT: f32 = 14.0;
const LINE: f32 = 19.0;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    /// The root, which shows the System Summary.
    Performance,
    Tools,
    Monitor,
    Sets,
    UserSets,
    NewSet,
    Set(String),
    Reports,
    UserReports,
    /// The reports of one set.
    Folder(String),
    Report(PathBuf),
}

pub enum Event {
    Summary,
    Monitor,
    NewSet,
    /// A set was selected, and its details are wanted.
    Select(String),
    Open(PathBuf),
    Start(String),
    Stop(String),
    Schedule(String),
    Edit(String),
    ShowFolder(String),
    Delete(String),
}

/// What there is to know about the selected set.
pub struct Details {
    pub name: String,
    /// Lines that describe what is recorded and when; empty while loading.
    pub lines: Vec<String>,
}

pub struct Input<'a> {
    pub listing: &'a Listing,
    /// What the rest of the window shows.
    pub shown: &'a Node,
    pub details: Option<&'a Details>,
    /// Something is being done to a set right now.
    pub busy: bool,
}

pub struct Sidebar {
    selected: Node,
    closed: HashSet<Node>,
    /// The set to delete when the button is clicked again.
    doomed: Option<String>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Self {
            selected: Node::Monitor,
            closed: HashSet::new(),
            doomed: None,
        }
    }
}

struct Row {
    node: Node,
    depth: u8,
    label: String,
    note: &'static str,
    /// Whether it has rows below it that can be hidden.
    parent: bool,
}

impl Sidebar {
    pub fn select(&mut self, node: Node) {
        self.selected = node;
        self.doomed = None;
    }

    pub fn selected_set(&self) -> Option<&str> {
        match &self.selected {
            Node::Set(name) => Some(name),
            _ => None,
        }
    }

    fn rows(&self, listing: &Listing) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut hidden_below = None;
        let mut add = |node: Node, depth: u8, label: &str, note: &'static str, parent: bool| {
            if hidden_below.is_some_and(|d| depth > d) {
                return;
            }
            hidden_below = (parent && self.closed.contains(&node)).then_some(depth);
            rows.push(Row {
                node,
                depth,
                label: label.to_owned(),
                note,
                parent,
            });
        };
        add(Node::Performance, 0, "Performance", "", true);
        add(Node::Tools, 1, "Monitoring Tools", "", true);
        add(Node::Monitor, 2, "Performance Monitor", "", false);
        add(Node::Sets, 1, "Data Collector Sets", "", true);
        add(Node::UserSets, 2, "User Defined", "", true);
        for set in &listing.sets {
            let note = if set.running { "Recording" } else { "" };
            add(Node::Set(set.name.clone()), 3, &set.name, note, false);
        }
        add(Node::NewSet, 3, "New collector set…", "", false);
        add(Node::Reports, 1, "Reports", "", true);
        add(Node::UserReports, 2, "User Defined", "", true);
        for (name, files) in &listing.reports {
            add(Node::Folder(name.clone()), 3, name, "", true);
            for file in files {
                let label = report_label(name, file);
                add(Node::Report(file.clone()), 4, &label, "", false);
            }
        }
        rows
    }

    pub fn show(&mut self, ui: &mut Ui, area: Rect, input: &Input<'_>) -> Option<Event> {
        let mut event = None;
        let mut rest = area;
        let set = self
            .selected_set()
            .and_then(|name| input.listing.sets.iter().find(|s| s.name == name))
            .cloned();
        if let Some(set) = &set {
            let details = input.details.filter(|d| d.name == set.name);
            let lines = details.map_or(&[][..], |d| &d.lines);
            let height = 118.0 + lines.len().max(3) as f32 * LINE;
            let panel = rest.cut_bottom(height.min(rest.height() * 0.6));
            event = self.show_set(ui, panel, &set.name, set.running, lines, input.busy);
        } else if self.selected_set().is_some() {
            // Deleted, perhaps by another window.
            self.select(input.shown.clone());
        }

        let rows = self.rows(input.listing);
        let list = rest.inset(4.0, 6.0);
        let focus = ui.list_focus(id("sidebar-focus"), rest);
        let content = rows.len() as f32 * ROW;
        let mut activated = None;
        if focus.focused {
            activated = self.keys(ui, &rows, list.height(), focus.clicked);
        }
        let table = ui.begin_scroll(id("sidebar"), list, content);
        for (i, row) in rows.iter().enumerate() {
            let top = table.top + i as f32 * ROW;
            if top + ROW < list.top || top > list.bottom {
                continue;
            }
            let place = Rect::new(table.left, top, table.width() - 2.0, ROW);
            if self.show_row(ui, place, row, input.shown) {
                activated = Some(row.node.clone());
            }
        }
        ui.end_scroll();
        if let Some(node) = activated {
            ui.redraw();
            event = self.activate(node).or(event);
        }
        event
    }

    /// Returns true when the row was clicked.
    fn show_row(&mut self, ui: &mut Ui, place: Rect, row: &Row, shown: &Node) -> bool {
        let theme = ui.theme();
        let selected = self.selected == row.node;
        let response = ui.list_row(id(("tree", &row.node)), place, selected);
        let mut text = place.inset(6.0, 0.0);
        text.cut_left(f32::from(row.depth) * INDENT);
        let arrow = text.cut_left(14.0);
        if row.parent {
            let open = !self.closed.contains(&row.node);
            let color = theme.text_weak;
            let c = Pt {
                x: arrow.left + 5.0,
                ..arrow.center()
            };
            let (a, b, tip) = if open {
                (
                    pt(c.x - 3.5, c.y - 1.8),
                    pt(c.x + 3.5, c.y - 1.8),
                    pt(c.x, c.y + 2.2),
                )
            } else {
                (
                    pt(c.x - 1.8, c.y - 3.5),
                    pt(c.x - 1.8, c.y + 3.5),
                    pt(c.x + 2.2, c.y),
                )
            };
            ui.canvas.line(a, tip, 1.3, color);
            ui.canvas.line(b, tip, 1.3, color);
        } else if *shown == row.node {
            ui.canvas
                .dot(pt(arrow.left + 5.0, arrow.center().y), 3.0, theme.accent);
        }
        if !row.note.is_empty() {
            let width = ui.canvas.text_width(row.note, Font::Small).ceil();
            let note = text.cut_right(width);
            text.right -= GAP;
            ui.canvas
                .text(note, row.note, Font::Small, theme.accent, Align::Right);
        }
        let color = match row.node {
            Node::NewSet => theme.accent,
            _ if selected || *shown == row.node => theme.text_strong,
            _ => theme.text,
        };
        ui.canvas
            .text(text, &row.label, Font::Body, color, Align::Left);
        if response.hovered && ui.width(&row.label) > text.width() {
            ui.hint(id(("tree", &row.node)), &row.label);
        }
        // The arrow opens and closes without going anywhere.
        if response.clicked
            && row.parent
            && row.node == Node::Performance
            && ui.input.pointer.is_some_and(|p| p.x < arrow.right)
        {
            self.toggle(&row.node);
            ui.redraw();
            return false;
        }
        response.clicked
    }

    fn keys(&mut self, ui: &mut Ui, rows: &[Row], height: f32, enter: bool) -> Option<Node> {
        let at = rows.iter().position(|r| r.node == self.selected);
        if enter {
            return at.map(|i| rows[i].node.clone());
        }
        let next = if ui.take_key(key::DOWN) {
            at.map_or(0, |i| (i + 1).min(rows.len() - 1))
        } else if ui.take_key(key::UP) {
            at.map_or(0, |i| i.saturating_sub(1))
        } else {
            let row = &rows[at?];
            let open = !self.closed.contains(&row.node);
            let (left, right) = (ui.take_key(key::LEFT), ui.take_key(key::RIGHT));
            if row.parent && (left && open || right && !open) {
                self.toggle(&row.node);
                ui.redraw();
            }
            return None;
        };
        self.select(rows[next].node.clone());
        ui.scroll_to(id("sidebar"), height, next as f32 * ROW, ROW);
        ui.redraw();
        // Arrow keys look at a set without doing anything to it.
        match &self.selected {
            Node::Set(_) => Some(self.selected.clone()),
            _ => None,
        }
    }

    fn toggle(&mut self, node: &Node) {
        if !self.closed.remove(node) {
            self.closed.insert(node.clone());
        }
    }

    fn activate(&mut self, node: Node) -> Option<Event> {
        self.select(node.clone());
        match node {
            Node::Performance => Some(Event::Summary),
            Node::Monitor => Some(Event::Monitor),
            Node::NewSet => Some(Event::NewSet),
            Node::Set(name) => Some(Event::Select(name)),
            Node::Report(path) => Some(Event::Open(path)),
            _ => {
                self.toggle(&node);
                None
            }
        }
    }

    fn show_set(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        name: &str,
        running: bool,
        lines: &[String],
        busy: bool,
    ) -> Option<Event> {
        ui.rule(area.left, area.right, area.top);
        ui.push_clip(area);
        let mut rest = area.inset(10.0, 8.0);
        ui.strong(rest.cut_top(LINE), name);
        let mut facts = rest.cut_top(lines.len().max(3) as f32 * LINE);
        for line in lines {
            let place = facts.cut_top(LINE);
            ui.weak(place, line);
            if ui.pointer_in(place).is_some() && ui.width(line) > place.width() {
                ui.hint(id(("set-line", line)), line);
            }
        }
        rest.cut_top(4.0);
        let mut event = None;
        let mut flow = Flow::new(rest);
        let owned = || name.to_owned();
        let mut button = |ui: &mut Ui, tag: &str, button: Button<'_>, chosen: Event| {
            let place = flow.place(ui.button_width(&button));
            if ui.button(id(("set", tag)), place, &button.enabled(!busy)) {
                event = Some(chosen);
            }
        };
        if running {
            let stop = Button::primary("Stop").hint("Finish the file, which then joins Reports");
            button(ui, "stop", stop, Event::Stop(owned()));
        } else {
            let start =
                Button::primary("Start").hint("Record in the background, even once this is closed");
            button(ui, "start", start, Event::Start(owned()));
        }
        let schedule = Button::new("Schedule…").hint("Record at a set time, using Task Scheduler");
        button(ui, "schedule", schedule, Event::Schedule(owned()));
        let open = Button::new("Graph").hint("Show these counters live");
        button(ui, "graph", open, Event::Edit(owned()));
        let folder = Button::new("Folder").hint("Open the folder with its reports");
        button(ui, "folder", folder, Event::ShowFolder(owned()));
        if !running {
            let sure = self.doomed.as_deref() == Some(name);
            let label = if sure { "Really delete?" } else { "Delete" };
            let delete = Button::new(label).hint("Removes the set and its schedule, not reports");
            button(ui, "delete", delete, Event::Delete(owned()));
        }
        ui.pop_clip();
        match event {
            Some(Event::Delete(name)) if self.doomed.as_deref() != Some(&name) => {
                self.doomed = Some(name);
                ui.redraw();
                None
            }
            Some(event) => {
                self.doomed = None;
                Some(event)
            }
            None => None,
        }
    }
}

/// When a report was started, going by its name, or else the name itself.
fn report_label(set: &str, file: &Path) -> String {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let stamp = stem.strip_prefix(set).and_then(|s| s.strip_prefix('-'));
    let time = stamp.and_then(|s| NaiveDateTime::parse_from_str(s, "%Y%m%d-%H%M%S").ok());
    match time {
        Some(time) => time.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector_set::SetInfo;

    #[test]
    fn lists_sets_and_reports_and_hides_what_is_closed() {
        let report = |name: &str| PathBuf::from(format!(r"C:\r\Disk\{name}"));
        let listing = Listing {
            sets: vec![SetInfo {
                name: "Disk".into(),
                running: true,
            }],
            reports: vec![(
                "Disk".into(),
                vec![report("Disk-20260301-023000.csv"), report("old.blg")],
            )],
        };
        let mut sidebar = Sidebar::default();
        let labels = |sidebar: &Sidebar| {
            let rows = sidebar.rows(&listing);
            let labels: Vec<_> = rows.iter().map(|r| r.label.clone()).collect();
            labels.join("|")
        };
        assert_eq!(
            labels(&sidebar),
            "Performance|Monitoring Tools|Performance Monitor|Data Collector Sets|User Defined|\
             Disk|New collector set…|Reports|User Defined|Disk|2026-03-01 02:30:00|old.blg"
        );
        sidebar.toggle(&Node::Sets);
        sidebar.toggle(&Node::Folder("Disk".into()));
        assert_eq!(
            labels(&sidebar),
            "Performance|Monitoring Tools|Performance Monitor|Data Collector Sets|Reports|\
             User Defined|Disk"
        );
    }
}
