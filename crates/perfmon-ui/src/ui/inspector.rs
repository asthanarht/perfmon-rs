//! The side panel: which processes were busy, and where counters misbehaved.

use perfmon_pdh::{ProcessUsage, Resource, Snapshot};

use crate::{
    format,
    ui::{
        Action,
        canvas::{Align, Font},
        geometry::Rect,
        graph::tolerance,
        series::{self, Anomaly, View},
        widgets::{Button, CONTROL_HEIGHT, GAP, TipLine, Ui, id, left_of, right_of},
    },
};

const MAX_ANOMALIES: usize = 100;
const ROW_HEIGHT: f32 = 20.0;
const PID: f32 = 46.0;
const USAGE: f32 = 74.0;
/// Readings at most this many seconds away still explain an anomaly.
const NEARBY: f64 = 1.0;
/// Older readings are shown together with the time they were taken.
const RECENT: f64 = 2.0;
const RESOURCES: [Resource; 3] = [Resource::Cpu, Resource::Memory, Resource::Io];

pub struct Inspector {
    resource: Resource,
}

impl Default for Inspector {
    fn default() -> Self {
        Self {
            resource: Resource::Cpu,
        }
    }
}

impl Inspector {
    #[expect(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        snapshot: &Snapshot,
        views: &[View<'_>],
        selected: Option<&str>,
        pinned: Option<f64>,
        actions: &mut Vec<Action>,
    ) {
        ui.push_clip(area);
        let mut rest = area;
        self.processes(ui, &mut rest, snapshot, views, pinned, actions);
        rest.cut_top(8.0);
        ui.rule(area.left, area.right, rest.top);
        rest.cut_top(6.0);
        anomalies(ui, rest, snapshot, views, selected, actions);
        ui.pop_clip();
    }

    fn processes(
        &mut self,
        ui: &mut Ui,
        area: &mut Rect,
        snapshot: &Snapshot,
        views: &[View<'_>],
        pinned: Option<f64>,
        actions: &mut Vec<Action>,
    ) {
        let tick = match pinned {
            Some(t) => series::processes_near(&snapshot.processes, t),
            None => snapshot.processes.last().map(|tick| &**tick),
        };
        let latest = views
            .iter()
            .filter_map(|v| Some(v.series.samples.last()?.t))
            .fold(f64::NEG_INFINITY, f64::max);
        // Processes are not listed on every tick, so say when they were.
        let taken = match (pinned, tick) {
            (Some(t), None) => Some(t),
            (Some(_), Some(tick)) => Some(tick.t),
            (None, Some(tick)) => (latest - tick.t > RECENT).then_some(tick.t),
            (None, None) => None,
        };

        let mut row = area.cut_top(CONTROL_HEIGHT);
        if pinned.is_some() {
            let button = Button::new("Show latest");
            let place = right_of(&mut row, ui.button_width(&button));
            if ui.button(id("show-latest"), place, &button) {
                actions.push(Action::Pin(None));
            }
        }
        let width = ui.width("Top processes");
        ui.strong(left_of(&mut row, width), "Top processes");
        if let Some(t) = taken {
            ui.weak(row, &format!("at {}", format::time(t)));
        }
        area.cut_top(4.0);

        let mut row = area.cut_top(CONTROL_HEIGHT);
        for resource in RESOURCES {
            let tab = Button::choice(format::resource(resource), self.resource == resource);
            let place = left_of(&mut row, ui.button_width(&tab));
            if ui.button(id(("resource", format::resource(resource))), place, &tab) {
                self.resource = resource;
                ui.redraw();
            }
        }
        area.cut_top(4.0);

        let Some(tick) = tick else {
            let text = match pinned {
                Some(_) => "No process data was recorded at this time.",
                None => "No process data yet.",
            };
            ui.weak(area.cut_top(ROW_HEIGHT), text);
            return;
        };
        for (i, process) in tick.top(self.resource).iter().enumerate() {
            process_row(ui, area.cut_top(ROW_HEIGHT), i, process, self.resource);
        }
        let note = format!("{} processes", tick.process_count);
        ui.weak(area.cut_top(ROW_HEIGHT), &note);
    }
}

fn process_row(ui: &mut Ui, area: Rect, index: usize, process: &ProcessUsage, resource: Resource) {
    let theme = ui.theme();
    let mut row = area;
    let usage = format::usage(process, resource);
    let place = row.cut_right(USAGE);
    ui.canvas
        .text(place, &usage, Font::Body, theme.text, Align::Right);
    let pid = process.pid.to_string();
    let place = row.cut_right(PID);
    ui.canvas
        .text(place, &pid, Font::Body, theme.text_weak, Align::Right);
    ui.label(row, &process.name);
    if ui.pointer_in(area).is_some() {
        ui.hint_lines(id(("process", index)), || {
            let usage = RESOURCES.map(|r| {
                TipLine::Text(format!(
                    "{}: {}",
                    format::resource(r),
                    format::usage(process, r)
                ))
            });
            std::iter::once(TipLine::Strong(process.name.clone()))
                .chain(usage)
                .collect()
        });
    }
}

struct Finding<'a> {
    view: &'a View<'a>,
    anomaly: Anomaly,
    resource: Resource,
    culprit: Option<&'a ProcessUsage>,
}

impl Finding<'_> {
    fn height(&self) -> f32 {
        if self.culprit.is_some() { 42.0 } else { 25.0 }
    }
}

fn anomalies(
    ui: &mut Ui,
    mut area: Rect,
    snapshot: &Snapshot,
    views: &[View<'_>],
    selected: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let mut found: Vec<(&View<'_>, Anomaly)> = views
        .iter()
        .filter(|v| v.style.visible && selected.is_none_or(|key| key == v.key))
        .flat_map(|v| {
            series::anomalies(&v.series.samples)
                .into_iter()
                .map(move |a| (v, a))
        })
        .collect();
    found.sort_by(|a, b| b.1.peak_t.total_cmp(&a.1.peak_t));

    let mut row = area.cut_top(ROW_HEIGHT);
    let width = ui.width("Anomalies");
    ui.strong(left_of(&mut row, width), "Anomalies");
    if found.is_empty() {
        let color = ui.theme().text_weak;
        area.cut_top(2.0);
        ui.canvas.wrapped(
            area,
            "Readings more than 3 standard deviations from the recent average appear here.",
            Font::Body,
            color,
        );
        return;
    }
    ui.weak(row, &found.len().to_string());
    area.cut_top(4.0);

    let nearby = tolerance(snapshot).max(NEARBY);
    let found: Vec<Finding<'_>> = found
        .into_iter()
        .take(MAX_ANOMALIES)
        .map(|(view, anomaly)| {
            let path = &view.series.path;
            let resource = Resource::for_counter(&path.object, &path.counter);
            let tick = series::processes_at(&snapshot.processes, anomaly.peak_t, nearby);
            Finding {
                view,
                anomaly,
                resource,
                culprit: tick.and_then(|t| t.top(resource).first()),
            }
        })
        .collect();
    let content = found.iter().map(Finding::height).sum();
    let mut list = ui.begin_scroll(id("anomalies"), area, content);
    for finding in &found {
        let row = list.cut_top(finding.height());
        if row.bottom >= area.top && row.top <= area.bottom {
            anomaly_row(ui, row, finding, actions);
        }
    }
    ui.end_scroll();
}

fn anomaly_row(ui: &mut Ui, area: Rect, finding: &Finding<'_>, actions: &mut Vec<Action>) {
    let Finding { view, anomaly, .. } = finding;
    let button = id(("anomaly", &view.key, anomaly.peak_t.to_bits()));
    let place = Rect {
        bottom: area.bottom - 3.0,
        ..area
    };
    let response = ui.interact(button, place, true);
    let theme = ui.theme();
    if response.hovered || response.focused {
        let outline = place.inset(0.5, 0.5);
        ui.canvas.stroke_round(outline, 3.0, 1.0, theme.accent);
        ui.hint(button, "Show this moment on the graph");
    }
    if response.clicked {
        actions.push(Action::Focus(view.key.clone()));
        actions.push(Action::Pin(Some(anomaly.peak_t)));
    }
    let mut rest = place.inset(4.0, 1.0);
    let mut row = rest.cut_top(19.0);
    ui.swatch(left_of(&mut row, 12.0), view.style.color);
    let time = format::time(anomaly.peak_t);
    let width = ui.width(&time);
    ui.label(left_of(&mut row, width), &time);
    let z = format!("z {:+.1}", anomaly.peak_z);
    let place = right_of(&mut row, ui.width(&z));
    ui.canvas
        .text(place, &z, Font::Body, theme.error, Align::Right);
    ui.label(row, &view.short_name());
    if let Some(process) = finding.culprit {
        rest.left += 12.0 + GAP;
        let kind = format::resource(finding.resource);
        let usage = format::usage(process, finding.resource);
        ui.weak(rest, &format!("Top {kind}: {} {usage}", process.name));
    }
}
