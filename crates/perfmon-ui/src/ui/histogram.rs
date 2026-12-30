//! One bar per counter with its latest value, between marks for the lowest and
//! highest one.

use crate::{
    format,
    profile::GraphSettings,
    ui::{
        canvas::{Align, Font},
        geometry::Rect,
        graph::{value_marks, y_range},
        series::{View, scale_label},
        widgets::{TipLine, Ui, id},
    },
};

const LABELS: f32 = 34.0;
const MAX_BAR: f32 = 64.0;
/// The narrowest column with room for a name or value.
const NAMED: f32 = 58.0;

/// Returns the counter that was clicked.
pub fn show(
    ui: &mut Ui,
    area: Rect,
    views: &[View<'_>],
    settings: &GraphSettings,
    selected: Option<&str>,
) -> Option<String> {
    let theme = ui.theme();
    let visible: Vec<_> = views.iter().filter(|v| v.style.visible).collect();
    let scaled = |view: &View<'_>, value: Option<f64>| value.map(|v| v * view.style.scale());
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for view in &visible {
        let stats = &view.series.stats;
        for value in [stats.last, stats.min, stats.max] {
            if let Some(v) = scaled(view, value).filter(|v| v.is_finite()) {
                (low, high) = (low.min(v), high.max(v));
            }
        }
    }
    let (bottom, top) = y_range(settings, low, high);

    let mut plot = area;
    plot.cut_top(18.0);
    let mut names = plot.cut_bottom(LABELS);
    let marks = value_marks((bottom, top), plot.height());
    let labels: Vec<_> = marks
        .values
        .iter()
        .map(|v| format::axis_number(*v, marks.step))
        .collect();
    let widest = labels
        .iter()
        .map(|l| ui.canvas.text_width(l, Font::Small))
        .fold(26.0, f32::max);
    let column = plot.cut_left(widest + 8.0);
    names.left = plot.left;
    let y = |v: f64| {
        let share = ((v - bottom) / (top - bottom)).clamp(0.0, 1.0);
        plot.bottom - share as f32 * plot.height()
    };
    for (value, label) in marks.values.iter().zip(&labels) {
        ui.rule(plot.left, plot.right, ui.canvas.snap(y(*value)));
        let place = Rect::new(column.left, y(*value) - 8.0, column.width() - 6.0, 16.0);
        ui.canvas
            .text(place, label, Font::Small, theme.text_weak, Align::Right);
    }
    if visible.is_empty() {
        let text = "Every counter is hidden. Tick one in the table below.";
        ui.canvas
            .text(plot, text, Font::Body, theme.text_weak, Align::Center);
        return None;
    }

    let slot = plot.width() / visible.len() as f32;
    let width = (slot * 0.62).clamp(1.0, MAX_BAR);
    let base = y(0.0);
    let mut clicked = None;
    for (i, view) in visible.iter().enumerate() {
        let column = Rect::new(
            plot.left + i as f32 * slot,
            plot.top,
            slot,
            names.bottom - plot.top,
        );
        let response = ui.touch(id(("bar", &view.key)), column);
        let is_selected = selected == Some(view.key.as_str());
        if response.hovered || is_selected {
            ui.canvas.fill(column, theme.accent.alpha(18));
        }
        let color = if selected.is_none() || is_selected {
            view.style.color
        } else {
            theme.dimmed(view.style.color)
        };
        let center = column.center().x;
        let left = center - width / 2.0;
        let stats = &view.series.stats;
        if let Some(value) = scaled(view, stats.last) {
            let end = y(value);
            let (top, bottom) = (end.min(base), end.max(base).max(end.min(base) + 1.0));
            let bar = Rect::new(left, top, width, bottom - top);
            ui.canvas.fill(bar, color);
        }
        for mark in [stats.min, stats.max] {
            if let Some(value) = scaled(view, mark) {
                let reach = 4.0f32.min(slot * 0.15);
                let line = Rect::new(left - reach, y(value) - 1.0, width + reach * 2.0, 2.0);
                ui.canvas.fill(line, theme.text_strong);
            }
        }
        if slot >= NAMED {
            // On the bar, unless the mark for the highest value is there.
            let end = scaled(view, stats.last).map_or(base, y).min(base);
            let high = scaled(view, stats.max).map_or(end, y);
            let high = if end - high > 22.0 {
                end
            } else {
                high.min(end)
            };
            let place = Rect::new(column.left, high - 18.0, slot, 16.0);
            let label = format::optional(stats.last);
            ui.canvas
                .text(place, &label, Font::Small, theme.text, Align::Center);
            let mut place = Rect::new(column.left, names.top + 3.0, slot, 15.0).inset(3.0, 0.0);
            let path = &view.series.path;
            ui.canvas
                .text(place, &path.counter, Font::Small, theme.text, Align::Center);
            if let Some(instance) = &path.instance {
                place.top += 15.0;
                place.bottom += 15.0;
                let weak = theme.text_weak;
                ui.canvas
                    .text(place, instance, Font::Small, weak, Align::Center);
            }
        } else {
            let place = Rect::new(column.left, names.top + 4.0, slot, 12.0);
            ui.swatch(place, color);
        }
        if response.hovered
            && let Some(at) = ui.input.pointer
        {
            ui.tip(at, explain(view));
        }
        if response.clicked {
            clicked = Some(view.key.clone());
        }
    }
    clicked
}

fn explain(view: &View<'_>) -> Vec<TipLine> {
    let stats = &view.series.stats;
    let row = |left: &str, value: Option<f64>| TipLine::Row {
        swatch: None,
        left: left.into(),
        right: format::optional(value),
        alert: None,
    };
    vec![
        TipLine::Strong(view.series.path.to_string()),
        row("Last", stats.last),
        row("Average", stats.avg),
        row("Minimum", stats.min),
        row("Maximum", stats.max),
        TipLine::Weak(format!("Drawn at ×{}", scale_label(view.style.scale()))),
    ]
}
