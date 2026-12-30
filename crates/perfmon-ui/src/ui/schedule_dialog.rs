//! Asks when Windows should start a data collector set.

use chrono::{DurationRound, Local, NaiveDateTime, TimeDelta};

use crate::{
    collector_set::{Recurrence, Schedule},
    ui::{
        canvas::{Align, Font},
        widgets::{Button, CONTROL_HEIGHT, GAP, Ui, id, left_of, right_of},
    },
};

const WIDTH: f32 = 480.0;
const LABELS: f32 = 70.0;
const NOTE: f32 = 40.0;
const FORMAT: &str = "%Y-%m-%d %H:%M";

pub enum Outcome {
    Save(String, Schedule),
    Remove(String),
}

#[derive(Default)]
pub struct ScheduleDialog {
    open: bool,
    set: String,
    scheduled: bool,
    /// Whether the set stops by itself.
    limited: bool,
    start: String,
    recurrence: Recurrence,
}

impl ScheduleDialog {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, ui: &mut Ui, set: String, current: Option<Schedule>, limited: bool) {
        let hour = TimeDelta::hours(1);
        let next = Local::now().naive_local() + hour;
        let next = next.duration_trunc(hour).unwrap_or(next);
        *self = Self {
            open: true,
            set,
            scheduled: current.is_some(),
            limited,
            start: current.map_or(next, |s| s.start).format(FORMAT).to_string(),
            recurrence: current.map_or(Recurrence::Daily, |s| s.recurrence),
        };
        ui.focus(id("schedule-start"));
        ui.redraw();
    }

    pub fn show(&mut self, ui: &mut Ui) -> Option<Outcome> {
        if !self.open {
            return None;
        }
        let row = CONTROL_HEIGHT + GAP;
        let height = 26.0 + GAP + row * 2.0 + NOTE + CONTROL_HEIGHT + 24.0;
        let inside = ui.begin_modal(WIDTH, height, None);
        let theme = ui.theme();
        let mut rest = inside;
        let title = format!("Schedule {}", self.set);
        ui.canvas.text(
            rest.cut_top(26.0),
            &title,
            Font::Heading,
            theme.text_strong,
            Align::Left,
        );
        rest.cut_top(GAP);
        let mut footer = rest.cut_bottom(CONTROL_HEIGHT);
        let mut line = rest.cut_top(row).cut_top(CONTROL_HEIGHT);
        ui.label(line.cut_left(LABELS), "Start");
        let place = left_of(&mut line, 150.0);
        let hint = "YYYY-MM-DD HH:MM";
        ui.text_field(id("schedule-start"), place, &mut self.start, hint, true);
        ui.weak(line, "local time");
        let mut line = rest.cut_top(row).cut_top(CONTROL_HEIGHT);
        ui.label(line.cut_left(LABELS), "Repeat");
        for recurrence in Recurrence::ALL {
            let label = recurrence.name();
            let place = left_of(&mut line, ui.width(label) + 30.0);
            let on = self.recurrence == recurrence;
            if ui.radio(id(("recurrence", label)), place, label, on) {
                self.recurrence = recurrence;
                ui.redraw();
            }
        }

        let start = NaiveDateTime::parse_from_str(self.start.trim(), FORMAT).ok();
        let once = self.recurrence == Recurrence::Once;
        let past = start.is_some_and(|s| s <= Local::now().naive_local());
        let (note, wrong) = match start {
            None => ("Write the start as YYYY-MM-DD HH:MM.", true),
            Some(_) if once && past => ("That time has passed.", true),
            Some(_) if !once && !self.limited => (
                "This set has no time or size limit, so it runs until it is stopped, and \
                 repeats are skipped meanwhile.",
                false,
            ),
            Some(_) => (
                "Task Scheduler starts it while you are signed in to Windows.",
                false,
            ),
        };
        let color = if wrong { theme.error } else { theme.text_weak };
        ui.canvas.wrapped(rest, note, Font::Body, color);

        let mut outcome = None;
        let button = Button::primary("Save").enabled(!wrong);
        let place = right_of(&mut footer, ui.button_width(&button));
        if ui.button(id("schedule-save"), place, &button)
            && let Some(start) = start
        {
            let schedule = Schedule {
                start,
                recurrence: self.recurrence,
            };
            outcome = Some(Outcome::Save(self.set.clone(), schedule));
        }
        let button = Button::new("Cancel");
        let place = right_of(&mut footer, ui.button_width(&button));
        let mut close = ui.button(id("schedule-cancel"), place, &button);
        if self.scheduled {
            let button = Button::new("Remove schedule");
            let place = left_of(&mut footer, ui.button_width(&button));
            if ui.button(id("schedule-remove"), place, &button) {
                outcome = Some(Outcome::Remove(self.set.clone()));
            }
        }
        close |= outcome.is_some();
        if ui.end_modal(inside) || close {
            self.open = false;
            ui.clear_focus();
            ui.redraw();
        }
        outcome
    }
}
