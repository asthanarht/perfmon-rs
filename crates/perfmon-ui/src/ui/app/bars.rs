//! The bars around the graph and the menus that open from them.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use perfmon_pdh::Snapshot;

use crate::{
    format,
    profile::{MAX_HISTORY, YAxis},
    ui::{
        app::{App, Metrics, Page, Stream, ThemeChoice, ViewMode, metrics_url},
        canvas::{Align, Font},
        geometry::Rect,
        replay::SPEEDS,
        series::View,
        stream_dialog,
        widgets::{Button, CONTROL_HEIGHT, Flow, GAP, Ui, id, left_of, right_of},
        window,
    },
};

const INTERVALS: [u64; 7] = [100, 250, 500, 1000, 2000, 5000, 10_000];
const HISTORIES: [usize; 4] = [300, 600, 1800, 3600];
const _: () = assert!(HISTORIES[3] <= MAX_HISTORY);
const ITEM: f32 = 24.0;
/// The space around a line in a menu that separates groups.
const BREAK: f32 = 11.0;
const LINE: f32 = 20.0;

fn interval_label(ms: u64) -> String {
    if ms < 1000 {
        format!("Every {ms} ms")
    } else {
        format!("Every {} s", ms as f64 / 1000.0)
    }
}

fn separate(ui: &Ui, menu: &mut Rect) {
    let line = menu.cut_top(BREAK);
    ui.rule(line.left, line.right, line.center().y);
}

impl App {
    /// Returns where the toolbar ends.
    pub(super) fn toolbar(
        &mut self,
        ui: &mut Ui,
        owner: isize,
        area: Rect,
        snapshot: &Arc<Snapshot>,
    ) -> f32 {
        let live = self.replay.is_none();
        let mut flow = Flow::new(area.inset(10.0, 6.0));

        let button =
            Button::choice("Tree", self.show_sidebar).hint("Show or hide the navigation tree");
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("tree-toggle"), place, &button) {
            self.set_sidebar(!self.show_sidebar);
            ui.redraw();
        }
        flow.separate(ui);
        for (mode, label, hint) in [
            (ViewMode::Line, "Line", "Values over time"),
            (
                ViewMode::Histogram,
                "Histogram",
                "Latest values as bars, with marks for the lowest and highest",
            ),
            (ViewMode::Report, "Report", "All figures as a table"),
        ] {
            let on = self.page == Page::Graph && self.mode == mode;
            let button = Button::choice(label, on).hint(hint);
            let place = flow.place(ui.button_width(&button));
            if ui.button(id(("mode", label)), place, &button) {
                self.mode = mode;
                self.show_page(Page::Graph);
                ui.redraw();
            }
        }
        flow.separate(ui);

        let (label, hint) = if self.paused {
            ("Resume", "Continue sampling (Space)")
        } else {
            ("Pause", "Stop sampling (Space)")
        };
        let button = Button::new(label).hint(hint).enabled(live);
        if ui.button(id("pause"), flow.place(82.0), &button) {
            self.set_paused(!self.paused);
            ui.redraw();
        }
        let button = Button::new("Clear")
            .hint("Discard collected samples")
            .enabled(live);
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("clear"), place, &button) {
            self.collector.clear();
            self.pinned = None;
            self.graph.reset_zoom();
        }
        let label = interval_label(self.interval_ms);
        let button = Button::new(&label)
            .note("▼")
            .hint("Time between samples")
            .enabled(live);
        ui.menu_button(id("interval"), flow.place(130.0), &button);
        flow.separate(ui);

        let button = Button::primary("Add counters")
            .hint("Browse everything Windows can measure")
            .enabled(live);
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("add-counters"), place, &button) {
            self.add_dialog.open(ui);
        }
        let button = Button::new("Search").note("Ctrl+K").enabled(live);
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("search"), place, &button) {
            self.palette.open(ui);
        }
        let label = match self.alerts.len() {
            0 => "Alerts…".to_owned(),
            n => format!("Alerts: {n}…"),
        };
        let button = Button::new(&label)
            .hint("Be told when a counter gets too high or low")
            .enabled(live);
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("alerts-button"), place, &button) {
            self.open_alerts(ui);
        }
        flow.separate(ui);

        let button = Button::new("Profile ▼");
        let place = flow.place(ui.button_width(&button));
        ui.menu_button(id("profile"), place, &button);
        let button = Button::new("Export…")
            .hint("Save samples as CSV or JSON")
            .enabled(!self.busy && !snapshot.series.is_empty());
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("export"), place, &button) {
            self.export(owner, Arc::clone(snapshot));
        }
        let button = Button::new("Load log…")
            .hint("Replay a CSV, JSON or Performance Monitor (.blg) log")
            .enabled(!self.busy);
        let place = flow.place(ui.button_width(&button));
        if ui.button(id("load-log"), place, &button) {
            self.open_log(owner);
        }
        flow.separate(ui);

        let button = Button::new(match self.metrics {
            Metrics::On(_) => "Metrics: on ▼",
            _ => "Metrics ▼",
        });
        let place = flow.place(ui.button_width(&button));
        ui.menu_button(id("metrics"), place, &button);
        let button = Button::new("View ▼");
        let place = flow.place(ui.button_width(&button));
        ui.menu_button(id("view"), place, &button);
        self.stream_badge(ui, &mut flow);

        let bottom = flow.bottom + 6.0;
        ui.rule(area.left, area.right, bottom);
        bottom
    }

    /// Shows whether batches arrive while streaming.
    fn stream_badge(&mut self, ui: &mut Ui, flow: &mut Flow) {
        let Stream::On(streamer) = &self.stream else {
            return;
        };
        let theme = ui.theme();
        let status = streamer.status();
        let (label, color) = match (status.failing, status.last_status_code) {
            (true, Some(code)) => (format!("Stream failing: {code}"), theme.error),
            (true, None) => ("Stream failing".into(), theme.error),
            (false, Some(code)) => (format!("Streaming: {code}"), theme.accent),
            (false, None) => ("Streaming".into(), theme.text_weak),
        };
        let mut hint = stream_dialog::summary(&status);
        if let Some(error) = status.last_error.filter(|_| status.failing) {
            hint = format!("{hint}. {error}");
        }
        flow.separate(ui);
        let button = Button::new(&label).hint(&hint);
        let mut place = flow.place(ui.button_width(&button) + 14.0);
        ui.swatch(place.cut_left(14.0), color);
        if ui.button(id("stream-badge"), place, &button) {
            self.stream_dialog.open(ui);
        }
    }

    fn stream_item(&mut self, ui: &mut Ui, menu: &mut Rect) {
        separate(ui, menu);
        let on = matches!(self.stream, Stream::On(_));
        let item = Button::menu_item("Stream to URL…", on);
        let item = item.hint("Send samples to a web service as they are collected");
        if ui.button(id("stream-item"), menu.cut_top(ITEM), &item) {
            ui.close_popup();
            self.stream_dialog.open(ui);
        }
    }

    pub(super) fn notice_bar(&mut self, ui: &mut Ui, area: Rect) -> f32 {
        if self.notices.is_empty() {
            return area.top;
        }
        let theme = ui.theme();
        let button = Button::new("Dismiss");
        let button_width = ui.button_width(&button);
        let mut rest = area.inset(10.0, 6.0);
        let width = rest.width() - button_width - GAP;
        let mut dismissed = None;
        for (i, notice) in self.notices.iter().enumerate() {
            let (_, height) = ui.canvas.wrapped_size(&notice.text, Font::Body, width);
            let mut row = rest.cut_top(height.max(CONTROL_HEIGHT));
            rest.cut_top(4.0);
            let mut place = right_of(&mut row, button_width);
            let place = place.cut_top(CONTROL_HEIGHT);
            if ui.button(id(("dismiss", i)), place, &button) {
                dismissed = Some(i);
            }
            let color = if notice.error {
                theme.error
            } else {
                theme.text
            };
            let text = row.centered(row.width(), height);
            ui.canvas.wrapped(text, &notice.text, Font::Body, color);
        }
        if let Some(i) = dismissed {
            self.notices.remove(i);
            ui.redraw();
        }
        let bottom = rest.top + 2.0;
        ui.rule(area.left, area.right, bottom);
        bottom
    }

    pub(super) fn replay_bar(&mut self, ui: &mut Ui, area: Rect) -> f32 {
        let Some(replay) = &mut self.replay else {
            return area.top;
        };
        let mut row = area.inset(10.0, 6.0).cut_top(CONTROL_HEIGHT);
        let bottom = row.bottom + 6.0;
        ui.rule(area.left, area.right, bottom);

        let button = Button::primary("Return to live");
        let back = right_of(&mut row, ui.button_width(&button));
        let title = format!("Replaying {}", replay.name);
        let width = ui.width(&title).min(row.width() / 3.0);
        ui.strong(left_of(&mut row, width), &title);
        let label = if replay.playing { "Pause" } else { "Play" };
        let play = Button::new(label).hint("Space");
        if ui.button(id("play"), left_of(&mut row, 72.0), &play) {
            replay.toggle();
            ui.redraw();
        }
        let speed = format!("{}×", replay.speed);
        let speed = Button::new(&speed).note("▼").hint("Speed");
        ui.menu_button(id("speed"), left_of(&mut row, 72.0), &speed);
        let time = format::date_time(replay.cursor());
        let width = ui.width(&time);
        ui.label(right_of(&mut row, width), &time);
        let range = (replay.start, replay.end.max(replay.start));
        if let Some(t) = ui.slider(id("seek"), row, replay.cursor(), range) {
            replay.playing = false;
            replay.seek(t);
            ui.redraw();
        }
        if ui.button(id("return"), back, &button) {
            self.return_to_live();
            ui.redraw();
        }
        bottom
    }

    pub(super) fn status_bar(
        &self,
        ui: &mut Ui,
        mut row: Rect,
        snapshot: &Snapshot,
        views: &[View<'_>],
    ) {
        if let Metrics::On(server) = &self.metrics {
            let url = metrics_url(server.address());
            let width = ui.width(&url);
            ui.weak(right_of(&mut row, width), &url);
        }
        let place = right_of(&mut row, ui.width(&self.profile_name).min(260.0));
        ui.weak(place, &self.profile_name);
        if ui.pointer_in(place).is_some() {
            let description = match self.description.as_str() {
                "" => "Current profile",
                text => text,
            };
            ui.hint(id("profile-name"), description);
        }
        if self.replay.is_some() || self.paused {
            let hint = if self.graph.is_zoomed() {
                "Double-click the graph to reset the zoom"
            } else {
                "Scroll over the graph to zoom, drag to pan"
            };
            let width = ui.width(hint);
            ui.weak(right_of(&mut row, width), hint);
        }

        let state = match (&self.replay, self.paused) {
            (Some(_), _) => "Replay",
            (None, true) => "Paused",
            (None, false) => "Sampling",
        };
        let width = ui.width(state);
        ui.label(left_of(&mut row, width), state);
        let duration = |v: &View<'_>| v.series.stats.duration_secs;
        let shown = views
            .iter()
            .find(|v| Some(&v.key) == self.selected.as_ref())
            .or_else(|| {
                views
                    .iter()
                    .max_by(|a, b| duration(a).total_cmp(&duration(b)))
            });
        let mut parts = Vec::new();
        if let Some(view) = shown {
            parts.push(format!("Duration {}", format::duration(duration(view))));
            parts.push(format!("{} samples", view.series.stats.count));
        }
        if self.replay.is_none() && !snapshot.series.is_empty() {
            parts.push(format!("{} counters", views.len()));
        }
        for part in parts {
            let width = ui.width(&part);
            ui.weak(left_of(&mut row, width), &part);
        }
    }

    pub(super) fn empty(&mut self, ui: &mut Ui, area: Rect) {
        let theme = ui.theme();
        let mut block = area.centered(area.width(), 84.0);
        if !self.subscriptions.is_empty() && self.replay.is_none() {
            let line = block.cut_top(LINE);
            let text = "Starting counters…";
            ui.canvas
                .text(line, text, Font::Body, theme.text_weak, Align::Center);
            return;
        }
        let line = block.cut_top(24.0);
        let text = "Nothing on the graph";
        ui.canvas
            .text(line, text, Font::Heading, theme.text_strong, Align::Center);
        let line = block.cut_top(24.0);
        let text = "Add counters one by one, or start from a preset in the Profile menu.";
        ui.canvas
            .text(line, text, Font::Body, theme.text_weak, Align::Center);
        let button = Button::primary("Add counters").enabled(self.replay.is_none());
        let place = block.cut_bottom(CONTROL_HEIGHT);
        let place = place.centered(ui.button_width(&button), CONTROL_HEIGHT);
        if ui.button(id("add-first"), place, &button) {
            self.add_dialog.open(ui);
        }
    }

    // Menus

    pub(super) fn menus(&mut self, ui: &mut Ui, owner: isize) {
        if ui.is_open(id("interval")) {
            self.interval_menu(ui);
        } else if ui.is_open(id("profile")) {
            self.profile_menu(ui, owner);
        } else if ui.is_open(id("metrics")) {
            self.metrics_menu(ui);
        } else if ui.is_open(id("view")) {
            self.view_menu(ui);
        } else if ui.is_open(id("speed")) {
            self.speed_menu(ui);
        }
    }

    fn interval_menu(&mut self, ui: &mut Ui) {
        let mut menu = ui.begin_popup(114.0, INTERVALS.len() as f32 * ITEM);
        let mut chosen = None;
        for ms in INTERVALS {
            let label = interval_label(ms);
            let item = Button::menu_item(&label, ms == self.interval_ms);
            if ui.button(id(("interval-item", ms)), menu.cut_top(ITEM), &item) {
                chosen = Some(ms);
            }
        }
        ui.end_popup();
        if let Some(ms) = chosen {
            self.interval_ms = ms;
            self.collector.set_interval(Duration::from_millis(ms));
            ui.close_popup();
        }
    }

    fn profile_menu(&mut self, ui: &mut Ui, owner: isize) {
        let mut width = 150.0f32;
        for preset in &self.presets {
            width = width.max(ui.button_width(&Button::new(&preset.name)));
        }
        let height = (self.presets.len() + 2) as f32 * ITEM + BREAK;
        let mut menu = ui.begin_popup(width, height);
        let mut chosen = None;
        for (i, preset) in self.presets.iter().enumerate() {
            let current = preset.name == self.profile_name;
            let item = Button::menu_item(&preset.name, current).hint(&preset.description);
            if ui.button(id(("preset", i)), menu.cut_top(ITEM), &item) {
                chosen = Some(preset.clone());
            }
        }
        separate(ui, &mut menu);
        let item = Button::menu_item("Open…", false).enabled(!self.busy);
        let open = ui.button(id("open-profile"), menu.cut_top(ITEM), &item);
        let item = Button::menu_item("Save as…", false).enabled(!self.busy);
        let save = ui.button(id("save-profile"), menu.cut_top(ITEM), &item);
        ui.end_popup();
        if chosen.is_some() || open || save {
            ui.close_popup();
        }
        if let Some(preset) = chosen {
            self.replay = None;
            self.apply_profile(preset);
        }
        if open {
            self.open_profile(owner);
        }
        if save {
            self.save_profile(owner);
        }
    }

    fn metrics_menu(&mut self, ui: &mut Ui) {
        let mut menu = ui.begin_popup(270.0, LINE * 2.0 + CONTROL_HEIGHT + 12.0 + BREAK + ITEM);
        ui.strong(menu.cut_top(LINE), "Prometheus endpoint");
        if let Metrics::On(server) = &self.metrics {
            let url = metrics_url(server.address());
            ui.label(menu.cut_top(LINE), &url);
            menu.cut_top(8.0);
            let mut row = menu.cut_top(CONTROL_HEIGHT);
            let mut clicked = [false; 3];
            for (i, label) in ["Stop", "Copy URL", "Open"].into_iter().enumerate() {
                let button = Button::new(label);
                let place = left_of(&mut row, ui.button_width(&button));
                clicked[i] = ui.button(id(("metrics", label)), place, &button);
            }
            menu.cut_top(4.0);
            self.stream_item(ui, &mut menu);
            ui.end_popup();
            let [stop, copy, open] = clicked;
            if stop {
                self.stop_metrics();
                ui.redraw();
            }
            if copy {
                window::copy_text(&url);
            }
            if open {
                window::open_url(&url);
                ui.close_popup();
            }
            return;
        }
        menu.cut_top(4.0);
        let mut row = menu.cut_top(CONTROL_HEIGHT);
        let idle = matches!(self.metrics, Metrics::Off);
        ui.label(left_of(&mut row, 28.0), "Port");
        let place = left_of(&mut row, 70.0);
        let port = f64::from(self.port);
        if let Some(port) = ui.number_field(id("port"), place, port, 1.0..=65_535.0, idle) {
            self.port = port as u16;
        }
        let button = Button::primary(match self.metrics {
            Metrics::Starting => "Starting…",
            Metrics::Stopping => "Stopping…",
            _ => "Start",
        });
        let button = button.enabled(idle);
        let place = left_of(&mut row, ui.button_width(&button));
        if ui.button(id("start-metrics"), place, &button) {
            self.start_metrics(SocketAddr::new(self.bind, self.port));
            ui.redraw();
        }
        menu.cut_top(4.0);
        if self.bind.is_loopback() {
            ui.weak(menu.cut_top(LINE), "Reachable from this computer only.");
        } else {
            ui.weak(menu.cut_top(LINE), &format!("Listens on {}.", self.bind));
        }
        self.stream_item(ui, &mut menu);
        ui.end_popup();
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        let height = LINE * 4.0 + ITEM * 8.0 + BREAK * 3.0 + 4.0;
        let mut menu = ui.begin_popup(250.0, height);
        let mut changed = false;

        ui.strong(menu.cut_top(LINE), "Vertical axis");
        for (axis, label) in [(YAxis::Auto, "Fit to data"), (YAxis::Fixed, "Fixed range")] {
            let on = self.settings.y_axis == axis;
            if ui.radio(id(("axis", label)), menu.cut_top(ITEM), label, on) {
                self.settings.y_axis = axis;
                changed = true;
            }
        }
        let fixed = self.settings.y_axis == YAxis::Fixed;
        let mut row = menu.cut_top(ITEM);
        row.left += 22.0;
        let (min, max) = (self.settings.y_min, self.settings.y_max);
        ui.label(left_of(&mut row, 30.0), "From");
        let place = left_of(&mut row, 70.0);
        if let Some(v) = ui.number_field(id("y-min"), place, min, -1e12..=max - 0.01, fixed) {
            self.settings.y_min = v;
            changed = true;
        }
        ui.label(left_of(&mut row, 14.0), "to");
        let place = left_of(&mut row, 70.0);
        if let Some(v) = ui.number_field(id("y-max"), place, max, min + 0.01..=1e12, fixed) {
            self.settings.y_max = v;
            changed = true;
        }
        menu.cut_top(4.0);

        separate(ui, &mut menu);
        ui.strong(menu.cut_top(LINE), "History");
        let mut row = menu.cut_top(ITEM);
        for samples in HISTORIES {
            let label = samples.to_string();
            let button = Button::choice(&label, self.history == samples);
            let place = left_of(&mut row, ui.button_width(&button));
            if ui.button(id(("history", samples)), place, &button) {
                self.history = samples;
                self.collector.set_capacity(samples);
                changed = true;
            }
        }
        ui.weak(menu.cut_top(LINE), "Samples kept for each counter");

        separate(ui, &mut menu);
        let bands = &mut self.settings.anomaly_bands;
        let place = menu.cut_top(ITEM);
        changed |= ui.checkbox(id("bands"), place, "Highlight anomalies", bands);
        let label = "Processes and anomalies panel";
        let place = menu.cut_top(ITEM);
        changed |= ui.checkbox(id("panel"), place, label, &mut self.show_inspector);
        let mut tree = self.show_sidebar;
        if ui.checkbox(
            id("tree-item"),
            menu.cut_top(ITEM),
            "Navigation tree",
            &mut tree,
        ) {
            self.set_sidebar(tree);
            changed = true;
        }

        separate(ui, &mut menu);
        ui.strong(menu.cut_top(LINE), "Theme");
        let mut row = menu.cut_top(ITEM);
        for (choice, label) in [
            (ThemeChoice::System, "System"),
            (ThemeChoice::Light, "Light"),
            (ThemeChoice::Dark, "Dark"),
        ] {
            let button = Button::choice(label, self.theme == choice);
            let place = left_of(&mut row, ui.button_width(&button));
            if ui.button(id(("theme", label)), place, &button) {
                self.theme = choice;
                changed = true;
            }
        }
        ui.end_popup();
        if changed {
            ui.redraw();
        }
    }

    fn speed_menu(&mut self, ui: &mut Ui) {
        let Some(replay) = &mut self.replay else {
            ui.close_popup();
            return;
        };
        let mut menu = ui.begin_popup(60.0, SPEEDS.len() as f32 * ITEM);
        let mut chosen = None;
        for (i, speed) in SPEEDS.into_iter().enumerate() {
            let label = format!("{speed}×");
            let item = Button::menu_item(&label, speed == replay.speed);
            if ui.button(id(("speed-item", i)), menu.cut_top(ITEM), &item) {
                chosen = Some(speed);
            }
        }
        ui.end_popup();
        if let Some(speed) = chosen {
            replay.speed = speed;
            ui.close_popup();
        }
    }
}
