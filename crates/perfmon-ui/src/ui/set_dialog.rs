//! Asks what a new data collector set records, and for how long.

use crate::{
    format,
    profile::{CollectSettings, LogFormat, Profile, StreamSettings},
    ui::{
        canvas::{Align, Font},
        geometry::Rect,
        widgets::{Button, CONTROL_HEIGHT, GAP, Ui, id, left_of, right_of},
    },
};

const WIDTH: f32 = 560.0;
const LABELS: f32 = 104.0;
const ERROR: f32 = 36.0;

#[derive(Default)]
pub struct SetDialog {
    open: bool,
    name: String,
    /// The counters on the graph, then the presets.
    sources: Vec<Profile>,
    source: usize,
    interval: f64,
    format: LogFormat,
    limit_time: bool,
    seconds: f64,
    limit_size: bool,
    megabytes: f64,
    /// Where the graph is streamed to and what of that is left out, or why
    /// the set cannot do the same.
    stream: Option<Result<(StreamSettings, Vec<String>), String>>,
    push: bool,
    creating: bool,
    error: String,
}

impl SetDialog {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(
        &mut self,
        ui: &mut Ui,
        current: Profile,
        presets: Vec<Profile>,
        stream: Option<Result<(StreamSettings, Vec<String>), String>>,
    ) {
        let collect = current.collect.clone().unwrap_or_default();
        *self = Self {
            open: true,
            name: String::new(),
            source: usize::from(current.counters.is_empty()),
            interval: current.interval_ms as f64,
            format: collect.format,
            limit_time: collect.duration_sec.is_some(),
            seconds: collect.duration_sec.unwrap_or(3600) as f64,
            limit_size: true,
            megabytes: collect.max_size_mb.unwrap_or(100) as f64,
            sources: std::iter::once(current).chain(presets).collect(),
            stream,
            ..Self::default()
        };
        ui.focus(id("set-name"));
        ui.redraw();
    }

    /// Ends the wait that began with the dialog returning a set.
    pub fn finish(&mut self, ui: &mut Ui, result: Result<(), String>) {
        self.creating = false;
        match result {
            Ok(()) => {
                self.open = false;
                ui.clear_focus();
            }
            Err(e) => self.error = e,
        }
        ui.redraw();
    }

    fn set(&self) -> Profile {
        let mut set = self.sources[self.source].clone();
        set.name = self.name.trim().to_owned();
        set.interval_ms = self.interval as u64;
        set.collect = Some(CollectSettings {
            format: self.format,
            duration_sec: self.limit_time.then_some(self.seconds as u64),
            max_size_mb: self.limit_size.then_some(self.megabytes as u64),
        });
        let stream = self.stream.as_ref().filter(|_| self.push);
        set.stream = stream
            .and_then(|s| s.as_ref().ok())
            .map(|(stream, _)| stream.clone());
        set
    }

    /// Returns the set to create.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Profile> {
        if !self.open {
            return None;
        }
        let row = CONTROL_HEIGHT + GAP;
        let lines = 6 + self.sources.len() + usize::from(self.stream.is_some());
        let height = 26.0 + GAP + lines as f32 * row - 4.0 * self.sources.len() as f32;
        let height = height + ERROR + CONTROL_HEIGHT + 24.0;
        let inside = ui.begin_modal(WIDTH, height, None);
        let theme = ui.theme();
        let mut rest = inside;
        let title = rest.cut_top(26.0);
        let name = "New data collector set";
        ui.canvas
            .text(title, name, Font::Heading, theme.text_strong, Align::Left);
        rest.cut_top(GAP);
        let mut footer = rest.cut_bottom(CONTROL_HEIGHT);
        let mut next = |ui: &mut Ui, label: &str, height: f32| {
            let mut line = rest.cut_top(height);
            line.bottom = line.top + CONTROL_HEIGHT;
            ui.label(line.cut_left(LABELS), label);
            line
        };

        let place = next(ui, "Name", row);
        let hint = "For example Nightly disk check";
        if ui.text_field(id("set-name"), place, &mut self.name, hint, true) {
            self.error.clear();
        }
        for (i, source) in self.sources.iter().enumerate() {
            let label = match (i, source.counters.len()) {
                (0, 1) => "The counter on the graph now".into(),
                (0, _) => "The counters on the graph now".into(),
                (_, _) => format!("Preset: {}", source.name),
            };
            let mut place = next(ui, if i == 0 { "Counters" } else { "" }, row - 4.0);
            place.right = place.left + ui.width(&label) + 30.0;
            if ui.radio(id(("set-source", i)), place, &label, self.source == i)
                && !source.counters.is_empty()
            {
                self.source = i;
                ui.redraw();
            }
        }
        let mut place = next(ui, "Sample every", row);
        let field = left_of(&mut place, 90.0);
        let range = 100.0..=3_600_000.0;
        if let Some(v) = ui.number_field(id("set-interval"), field, self.interval, range, true) {
            self.interval = v.round();
        }
        ui.weak(place, "milliseconds");
        let mut place = next(ui, "File format", row);
        for (format, label) in [(LogFormat::Csv, "CSV"), (LogFormat::Json, "JSON")] {
            let field = left_of(&mut place, ui.width(label) + 30.0);
            if ui.radio(
                id(("set-format", label)),
                field,
                label,
                self.format == format,
            ) {
                self.format = format;
                ui.redraw();
            }
        }

        let mut place = next(ui, "Stop after", row);
        let on = &mut self.limit_time;
        ui.checkbox(id("set-timed"), left_of(&mut place, 20.0), "", on);
        let field = left_of(&mut place, 90.0);
        let range = 1.0..=31_536_000.0;
        if let Some(v) = ui.number_field(id("set-seconds"), field, self.seconds, range, *on) {
            self.seconds = v.round();
        }
        let text = format!("seconds ({})", format::duration(self.seconds));
        ui.weak(place, &text);
        let mut place = next(ui, "Stop at", row);
        let on = &mut self.limit_size;
        ui.checkbox(id("set-sized"), left_of(&mut place, 20.0), "", on);
        let field = left_of(&mut place, 90.0);
        let range = 1.0..=1_048_576.0;
        if let Some(v) = ui.number_field(id("set-size"), field, self.megabytes, range, *on) {
            self.megabytes = v.round();
        }
        ui.weak(place, "MB of output");

        if let Some(stream) = &self.stream {
            let place = next(ui, "", row);
            match stream {
                Ok((stream, omitted)) => {
                    let mut label = format!("Also stream to {}", stream.url);
                    if !omitted.is_empty() {
                        label += &format!(", without {}", omitted.join(" and "));
                    }
                    ui.checkbox(id("set-push"), place, &label, &mut self.push);
                }
                Err(why) => ui.weak(place, &format!("Not streamed: {why}")),
            }
        }
        let place = next(ui, "", row);
        let note = match self.sources[self.source].alerts.len() {
            0 => "Runs until it is stopped or a limit is reached, even once this is closed.",
            1 => "Includes 1 alert.",
            _ => "Includes the alerts on these counters.",
        };
        ui.weak(place, note);
        ui.canvas.wrapped(
            Rect::new(rest.left, rest.top, rest.width(), ERROR),
            &self.error,
            Font::Body,
            theme.error,
        );

        let mut created = None;
        let label = if self.creating {
            "Creating…"
        } else {
            "Create"
        };
        let button = Button::primary(label).enabled(!self.creating && !self.name.trim().is_empty());
        let place = right_of(&mut footer, ui.button_width(&button));
        if ui.button(id("set-create"), place, &button) {
            self.creating = true;
            self.error.clear();
            created = Some(self.set());
            ui.redraw();
        }
        let button = Button::new("Cancel");
        let place = right_of(&mut footer, ui.button_width(&button));
        let cancel = ui.button(id("set-cancel"), place, &button);
        if ui.end_modal(inside) || cancel {
            self.open = false;
            ui.clear_focus();
            ui.redraw();
        }
        created
    }
}
