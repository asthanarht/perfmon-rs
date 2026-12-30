//! The figures of every counter as a table, by object and instance.

use crate::{
    format,
    ui::{
        canvas::{Align, Font},
        geometry::Rect,
        series::View,
        widgets::{Ui, id},
    },
};

const ROW: f32 = 20.0;
const HEADER: f32 = 24.0;
const COLUMNS: [&str; 5] = ["Last", "Average", "Minimum", "Maximum", "Z-Score"];

enum Row<'a> {
    Object(&'a str),
    Instance(&'a str),
    /// The counter, and whether it stands below an instance.
    Counter(&'a View<'a>, bool),
}

/// The counters of one instance, or those of an object without any.
type Instance<'a> = (Option<&'a str>, Vec<&'a View<'a>>);

/// Rows in the order in which objects and their instances first appear.
fn rows<'a>(views: &'a [View<'a>]) -> Vec<Row<'a>> {
    let mut groups: Vec<(&str, Vec<Instance<'_>>)> = Vec::new();
    for view in views {
        let path = &view.series.path;
        let object = path.object.as_str();
        let at = groups.iter().position(|(name, _)| *name == object);
        let at = at.unwrap_or_else(|| {
            groups.push((object, Vec::new()));
            groups.len() - 1
        });
        let instances = &mut groups[at].1;
        let instance = path.instance.as_deref();
        match instances.iter_mut().find(|(name, _)| *name == instance) {
            Some((_, counters)) => counters.push(view),
            None => instances.push((instance, vec![view])),
        }
    }
    let mut rows = Vec::new();
    for (object, instances) in groups {
        rows.push(Row::Object(object));
        for (instance, counters) in instances {
            rows.extend(instance.map(Row::Instance));
            let below = instance.is_some();
            rows.extend(counters.into_iter().map(|v| Row::Counter(v, below)));
        }
    }
    rows
}

/// Returns the counter that was clicked.
pub fn show(ui: &mut Ui, area: Rect, views: &[View<'_>], selected: Option<&str>) -> Option<String> {
    let theme = ui.theme();
    let rows = rows(views);
    let mut body = area;
    let header = body.cut_top(HEADER);
    ui.rule(header.left, header.right, header.bottom);
    let mut clicked = None;
    let content = rows.len() as f32 * ROW;
    let table = ui.begin_scroll(id("report"), body, content);
    let column = (table.width() * 0.13).clamp(58.0, 118.0);
    let figures = table.width().min(980.0) - column * COLUMNS.len() as f32;
    let cell = |top: f32, height: f32, i: usize| {
        let left = table.left + figures + column * i as f32;
        Rect::new(left, top, column - 8.0, height)
    };
    for (i, row) in rows.iter().enumerate() {
        let top = table.top + i as f32 * ROW;
        if top + ROW < body.top || top > body.bottom {
            continue;
        }
        let place = Rect::new(table.left, top, table.width(), ROW);
        let mut name = Rect::new(table.left + 8.0, top, figures - 16.0, ROW);
        match row {
            Row::Object(object) => {
                ui.canvas.fill(place, theme.stripe);
                ui.strong(name, object);
            }
            Row::Instance(instance) => {
                name.left += 16.0;
                name.right = place.right;
                ui.label(name, instance);
            }
            Row::Counter(view, below) => {
                let is_selected = selected == Some(view.key.as_str());
                if view.series.alerting {
                    ui.canvas.fill(place, theme.error.alpha(40));
                }
                if ui
                    .list_row(id(("report", &view.key)), place, is_selected)
                    .clicked
                {
                    clicked = Some(view.key.clone());
                }
                name.left += if *below { 32.0 } else { 16.0 };
                ui.swatch(name.cut_left(12.0), view.style.color);
                name.left += 6.0;
                ui.label(name, &view.series.path.counter);
                let stats = &view.series.stats;
                let figures = [stats.last, stats.avg, stats.min, stats.max];
                for (i, value) in figures.into_iter().enumerate() {
                    let color = if i == 0 {
                        theme.text_strong
                    } else {
                        theme.text
                    };
                    let text = format::optional(value);
                    ui.canvas
                        .text(cell(top, ROW, i), &text, Font::Body, color, Align::Right);
                }
                let last = view.series.samples.last();
                let unusual = last.is_some_and(|s| s.is_anomaly());
                let color = if unusual {
                    theme.error
                } else {
                    theme.text_weak
                };
                let text = stats
                    .z_score
                    .map_or_else(|| "–".into(), |z| format!("{z:+.1}"));
                ui.canvas
                    .text(cell(top, ROW, 4), &text, Font::Body, color, Align::Right);
            }
        }
    }
    ui.end_scroll();
    for (i, title) in COLUMNS.iter().enumerate() {
        let place = cell(header.top, HEADER, i);
        ui.canvas
            .text(place, title, Font::Body, theme.text_weak, Align::Right);
    }
    ui.weak(header.inset(8.0, 0.0), "Counter");
    clicked
}

#[cfg(test)]
mod tests {
    use perfmon_pdh::{SeriesId, SeriesSnapshot, Stats, SubscriptionId};

    use super::*;
    use crate::ui::{geometry::Color, series::Style};

    #[test]
    fn groups_by_object_then_instance() {
        let series: Vec<_> = [
            r"\Disk(C:)\Reads",
            r"\Memory\Free",
            r"\Disk(D:)\Reads",
            r"\Disk(C:)\Writes",
        ]
        .iter()
        .map(|path| SeriesSnapshot {
            id: SeriesId(0),
            subscription: SubscriptionId(0),
            path: path.parse().unwrap(),
            samples: Vec::new(),
            stats: Stats::default(),
            alerting: false,
        })
        .collect();
        let style = Style {
            color: Color::hex(0),
            scale: None,
            auto_scale: 1.0,
            visible: true,
        };
        let views: Vec<_> = series
            .iter()
            .map(|series| View {
                key: series.path.key(),
                series,
                style: style.clone(),
            })
            .collect();
        let text: Vec<_> = rows(&views)
            .iter()
            .map(|row| match row {
                Row::Object(name) => format!("[{name}]"),
                Row::Instance(name) => (*name).to_owned(),
                Row::Counter(view, below) => {
                    let indent = if *below { "- " } else { "" };
                    format!("{indent}{}", view.series.path.counter)
                }
            })
            .collect();
        let expected = "[Disk] C: - Reads - Writes D: - Reads [Memory] Free";
        assert_eq!(text.join(" "), expected);
    }
}
