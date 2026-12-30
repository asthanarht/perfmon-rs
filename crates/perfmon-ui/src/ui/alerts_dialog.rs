//! Edits the alerts that watch counters for crossing a threshold.

use perfmon_pdh::{Condition, CounterPath};

use crate::{
    format,
    profile::AlertSettings,
    ui::{
        canvas::{Align, Font},
        geometry::Rect,
        widgets::{Button, CONTROL_HEIGHT, GAP, Ui, id, left_of, right_of},
    },
};

const WIDTH: f32 = 700.0;
const ROW: f32 = 24.0;
const HEADING: f32 = 24.0;
const NOTE: f32 = 34.0;

struct Draft {
    /// The place in the list of the alert being changed.
    editing: Option<usize>,
    alert: AlertSettings,
    run: bool,
    command: String,
    /// The command that came with a profile and nobody has allowed yet.
    unapproved: Option<String>,
    allow: bool,
}

impl Draft {
    fn new(counter: CounterPath) -> Self {
        Self::edit(
            None,
            AlertSettings {
                counter,
                condition: Condition::Above,
                threshold: 90.0,
                samples: 3,
                notify: true,
                push: false,
                command: None,
                trusted: false,
            },
        )
    }

    fn edit(editing: Option<usize>, alert: AlertSettings) -> Self {
        let unapproved = alert.command.clone().filter(|_| !alert.trusted);
        Self {
            editing,
            run: alert.command.is_some(),
            command: alert.command.clone().unwrap_or_default(),
            unapproved,
            allow: false,
            alert,
        }
    }

    fn needs_approval(&self) -> bool {
        self.run && self.unapproved.as_deref() == Some(self.command.trim())
    }

    fn finish(&self) -> AlertSettings {
        let mut alert = self.alert.clone();
        let command = self.command.trim();
        alert.command = (self.run && !command.is_empty()).then(|| command.to_owned());
        // Whoever types a command wants it to run.
        alert.trusted = !self.needs_approval() || self.allow;
        alert
    }
}

#[derive(Default)]
pub struct AlertsDialog {
    draft: Option<Draft>,
    open: bool,
    error: String,
}

impl AlertsDialog {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Starts with an alert on `counter`.
    pub fn open(&mut self, ui: &mut Ui, counter: Option<CounterPath>) {
        *self = Self {
            draft: counter.map(Draft::new),
            open: true,
            error: String::new(),
        };
        ui.reset_scroll(id("alert-counters"));
        ui.redraw();
    }

    /// `counters` can be watched. Returns the alerts once they have changed.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        alerts: &[AlertSettings],
        counters: &[CounterPath],
        streaming: bool,
    ) -> Option<Vec<AlertSettings>> {
        if !self.open {
            return None;
        }
        let window = ui.canvas.area();
        let height = (window.height() - 40.0).min(560.0);
        let width = (window.width() - 40.0).min(WIDTH);
        let inside = ui.begin_modal(width, height, None);
        let theme = ui.theme();
        let mut rest = inside;
        let title = rest.cut_top(26.0);
        ui.canvas.text(
            title,
            "Alerts",
            Font::Heading,
            theme.text_strong,
            Align::Left,
        );
        rest.cut_top(4.0);
        let mut footer = rest.cut_bottom(CONTROL_HEIGHT);
        rest.cut_bottom(4.0);
        let form = (CONTROL_HEIGHT + 4.0) * 4.0 + NOTE + HEADING + GAP;
        let lists = (rest.height() - form).max(100.0);

        let mut changed = None;
        let list = rest.cut_top(lists * 0.42);
        self.list(ui, list, alerts, &mut changed);
        rest.cut_top(4.0);
        let heading = match &self.draft {
            Some(Draft {
                editing: Some(_), ..
            }) => "Change alert",
            _ => "New alert",
        };
        ui.strong(rest.cut_top(HEADING), heading);
        let list = rest.cut_top(lists * 0.58);
        self.counters(ui, list, counters);
        rest.cut_top(GAP);
        self.form(ui, rest, streaming);

        let close = Button::new("Close");
        let place = right_of(&mut footer, ui.button_width(&close));
        let close = ui.button(id("alerts-close"), place, &close);
        if let Some(draft) = &self.draft {
            let label = match draft.editing {
                Some(_) => "Save changes",
                None => "Add alert",
            };
            let button = Button::primary(label);
            let place = right_of(&mut footer, ui.button_width(&button));
            if ui.button(id("alert-save"), place, &button) {
                let alert = draft.finish();
                match alert.validate() {
                    Ok(()) => {
                        let mut list = alerts.to_vec();
                        match draft.editing.and_then(|i| list.get_mut(i)) {
                            Some(place) => *place = alert.clone(),
                            None => list.push(alert.clone()),
                        }
                        self.draft = Some(Draft::new(alert.counter));
                        self.error.clear();
                        changed = Some(list);
                    }
                    Err(e) => self.error = e,
                }
                ui.redraw();
            }
            if draft_is_edit(&self.draft) {
                let button = Button::new("New alert instead");
                let place = left_of(&mut footer, ui.button_width(&button));
                if ui.button(id("alert-new"), place, &button) {
                    let counter = self.draft.take().map(|d| d.alert.counter);
                    self.draft = counter.map(Draft::new);
                    ui.redraw();
                }
            }
        }
        if ui.end_modal(inside) || close {
            self.open = false;
            ui.clear_focus();
            ui.redraw();
        }
        changed
    }

    fn list(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        alerts: &[AlertSettings],
        changed: &mut Option<Vec<AlertSettings>>,
    ) {
        let theme = ui.theme();
        let inner = ui.list_frame(area);
        if alerts.is_empty() {
            let text =
                "No alerts yet. Choose a counter below to be told when it gets too high or low.";
            ui.canvas
                .text(inner, text, Font::Body, theme.text_weak, Align::Center);
            return;
        }
        let editing = self.draft.as_ref().and_then(|d| d.editing);
        let content = alerts.len() as f32 * ROW;
        let table = ui.begin_scroll(id("alerts"), inner, content);
        for (i, alert) in alerts.iter().enumerate() {
            let place = Rect::new(table.left, table.top + i as f32 * ROW, table.width(), ROW);
            if place.bottom < inner.top || place.top > inner.bottom {
                continue;
            }
            let mut text = place.inset(6.0, 0.0);
            let delete = right_of(&mut text, 24.0).centered(22.0, 20.0);
            let hint = "Delete this alert";
            let deleted = ui.button(
                id(("alert-delete", i)),
                delete,
                &Button::new("✕").hint(hint),
            );
            let mut row = place;
            row.right = delete.left - 2.0;
            let clicked = ui
                .list_row(id(("alert", i)), row, editing == Some(i))
                .clicked;
            let blocked = alert.command.is_some() && !alert.trusted;
            let mut actions = Vec::new();
            actions.extend(alert.notify.then_some("notification"));
            actions.extend(alert.push.then_some("stream"));
            actions.extend(alert.command.as_ref().map(|_| match blocked {
                true => "command not allowed yet",
                false => "command",
            }));
            let actions = actions.join(", ");
            let color = if blocked {
                theme.error
            } else {
                theme.text_weak
            };
            let width = ui.width(&actions);
            ui.canvas.text(
                right_of(&mut text, width),
                &actions,
                Font::Body,
                color,
                Align::Right,
            );
            ui.label(text, &alert.rule().to_string());
            if deleted {
                let mut list = alerts.to_vec();
                list.remove(i);
                *changed = Some(list);
                if editing.is_some() {
                    self.draft = Some(Draft::new(alert.counter.clone()));
                }
                ui.redraw();
            } else if clicked {
                self.draft = Some(Draft::edit(Some(i), alert.clone()));
                self.error.clear();
                ui.redraw();
            }
        }
        ui.end_scroll();
    }

    fn counters(&mut self, ui: &mut Ui, area: Rect, counters: &[CounterPath]) {
        let inner = ui.list_frame(area);
        if counters.is_empty() {
            let mut line = inner.inset(4.0, 0.0);
            ui.weak(line.cut_top(ROW), "Add counters to the graph first.");
            return;
        }
        let key = self.draft.as_ref().map(|d| d.alert.counter.key());
        let content = counters.len() as f32 * ROW;
        let table = ui.begin_scroll(id("alert-counters"), inner, content);
        for (i, counter) in counters.iter().enumerate() {
            let place = Rect::new(table.left, table.top + i as f32 * ROW, table.width(), ROW);
            if place.bottom < inner.top || place.top > inner.bottom {
                continue;
            }
            let on = key.as_ref() == Some(&counter.key());
            if ui.list_row(id(("alert-counter", i)), place, on).clicked {
                match &mut self.draft {
                    Some(draft) => draft.alert.counter = counter.clone(),
                    None => self.draft = Some(Draft::new(counter.clone())),
                }
                ui.redraw();
            }
            let text = place.inset(6.0, 0.0);
            ui.label(text, &counter.to_string());
        }
        ui.end_scroll();
    }

    fn form(&mut self, ui: &mut Ui, mut rest: Rect, streaming: bool) {
        let theme = ui.theme();
        let Some(draft) = &mut self.draft else {
            return;
        };
        let mut next = || rest.cut_top(CONTROL_HEIGHT + 4.0).cut_top(CONTROL_HEIGHT);
        let alert = &mut draft.alert;
        let mut row = next();
        ui.label(left_of(&mut row, 34.0), "When");
        for (condition, label) in [(Condition::Above, "above"), (Condition::Below, "below")] {
            let place = left_of(&mut row, ui.width(label) + 28.0);
            let on = alert.condition == condition;
            if ui.radio(id(("condition", label)), place, label, on) {
                alert.condition = condition;
                ui.redraw();
            }
        }
        let place = left_of(&mut row, 100.0);
        let range = -1e15..=1e15;
        if let Some(v) = ui.number_field(id("threshold"), place, alert.threshold, range, true) {
            alert.threshold = v;
        }
        let place = left_of(&mut row, ui.width("for"));
        ui.label(place, "for");
        let samples = f64::from(alert.samples);
        let place = left_of(&mut row, 60.0);
        if let Some(v) = ui.number_field(id("alert-samples"), place, samples, 1.0..=3600.0, true) {
            alert.samples = v.round() as u32;
        }
        ui.label(row, "samples in a row");

        let mut row = next();
        let label = "Show a Windows notification";
        let place = left_of(&mut row, ui.width(label) + 34.0);
        ui.checkbox(id("alert-notify"), place, label, &mut alert.notify);
        let label = if streaming {
            "Send to the stream at once"
        } else {
            "Send to the stream at once (streaming is off)"
        };
        ui.checkbox(id("alert-push"), row, label, &mut alert.push);
        let mut row = next();
        let label = "Run";
        let place = left_of(&mut row, ui.width(label) + 28.0);
        if ui.checkbox(id("alert-run"), place, label, &mut draft.run) && draft.run {
            ui.focus(id("alert-command"));
        }
        let hint = r"powershell -File C:\scripts\alert.ps1";
        let enabled = draft.run;
        ui.text_field(id("alert-command"), row, &mut draft.command, hint, enabled);
        if draft.needs_approval() {
            let label = "This command came with the profile. Allow it to run";
            ui.checkbox(id("alert-allow"), next(), label, &mut draft.allow);
        } else {
            let text = "It gets PERFMON_COUNTER, PERFMON_VALUE, PERFMON_PID and PERFMON_PROCESS.";
            let row = next();
            if draft.run {
                ui.weak(row, text);
            } else {
                let current = format!(
                    "Alerts once {} is {} {}, and again only after it recovered.",
                    draft.alert.counter.counter,
                    match draft.alert.condition {
                        Condition::Above => "above",
                        Condition::Below => "below",
                    },
                    format::plain(draft.alert.threshold)
                );
                ui.weak(row, &current);
            }
        }
        ui.canvas
            .wrapped(rest, &self.error, Font::Body, theme.error);
    }
}

fn draft_is_edit(draft: &Option<Draft>) -> bool {
    draft.as_ref().is_some_and(|d| d.editing.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_from_a_profile_needs_consent() {
        let mut alert = Draft::new(r"\Memory\Available MBytes".parse().unwrap()).finish();
        alert.command = Some("format.exe".into());
        alert.trusted = false;
        let mut draft = Draft::edit(Some(0), alert);
        draft.alert.threshold = 5.0;
        assert!(!draft.finish().trusted);
        draft.allow = true;
        assert!(draft.finish().trusted);
        draft.allow = false;
        draft.command = "mine.exe".into();
        assert!(draft.finish().trusted);
    }
}
