//! The System Summary: how memory, network, disk and processor are doing,
//! whatever is on the graph.

use std::time::Duration;

use perfmon_pdh::{
    Collector, CollectorConfig, CounterPath, PdhError, ProcessTracking, SeriesSnapshot, Snapshot,
};

use crate::{
    format,
    ui::{
        canvas::{Align, Font},
        geometry::{Color, Rect, pt},
        theme,
        widgets::{GAP, Ui},
        window::Waker,
    },
};

const INTERVAL: Duration = Duration::from_secs(1);
/// Seconds shown in the small graphs.
const HISTORY: usize = 60;
const ROW: f32 = 24.0;
const TITLE: f32 = 26.0;
/// The space between and around cards.
const SPACE: f32 = 12.0;

#[derive(Clone, Copy)]
enum Unit {
    Percent,
    Number,
    Megabytes,
    BytesPerSecond,
    BitsPerSecond,
}

struct Metric {
    counter: &'static str,
    unit: Unit,
}

struct Card {
    title: &'static str,
    object: &'static str,
    instance: Option<&'static str>,
    /// The first is drawn over time.
    metrics: [Metric; 3],
    color: Color,
}

const fn metric(counter: &'static str, unit: Unit) -> Metric {
    Metric { counter, unit }
}

const CARDS: [Card; 4] = [
    Card {
        title: "Memory",
        object: "Memory",
        instance: None,
        metrics: [
            metric("% Committed Bytes In Use", Unit::Percent),
            metric("Available MBytes", Unit::Megabytes),
            metric("Pages/sec", Unit::Number),
        ],
        color: theme::SERIES[3],
    },
    Card {
        title: "Network Interface",
        object: "Network Interface",
        instance: Some("*"),
        metrics: [
            metric("Bytes Total/sec", Unit::BytesPerSecond),
            metric("Current Bandwidth", Unit::BitsPerSecond),
            metric("Output Queue Length", Unit::Number),
        ],
        color: theme::SERIES[1],
    },
    Card {
        title: "Physical Disk",
        object: "PhysicalDisk",
        instance: Some("_Total"),
        metrics: [
            metric("% Disk Time", Unit::Percent),
            metric("Avg. Disk Queue Length", Unit::Number),
            metric("Disk Bytes/sec", Unit::BytesPerSecond),
        ],
        color: theme::SERIES[2],
    },
    Card {
        title: "Processor Information",
        object: "Processor Information",
        instance: Some("_Total"),
        metrics: [
            metric("% Processor Time", Unit::Percent),
            metric("% Privileged Time", Unit::Percent),
            metric("Processor Queue Length", Unit::Number),
        ],
        color: theme::SERIES[0],
    },
];

fn path(card: &Card, metric: &Metric) -> CounterPath {
    // Windows keeps this one, which concerns all processors, with the system.
    let system = metric.counter == "Processor Queue Length";
    CounterPath {
        machine: None,
        object: if system { "System" } else { card.object }.into(),
        instance: card.instance.filter(|_| !system).map(Into::into),
        counter: metric.counter.into(),
    }
}

/// Samples the counters on the cards for as long as it exists.
pub struct Summary {
    collector: Collector,
}

impl Summary {
    pub fn new(waker: Waker) -> Result<Self, PdhError> {
        let config = CollectorConfig {
            interval: INTERVAL,
            capacity: HISTORY,
            processes: ProcessTracking::Off,
        };
        let collector = Collector::spawn(config, move |_| waker.wake())?;
        for card in &CARDS {
            for metric in &card.metrics {
                collector.add(path(card, metric));
            }
        }
        Ok(Self { collector })
    }

    pub fn show(&self, ui: &mut Ui, area: Rect) {
        let theme = ui.theme();
        ui.canvas.fill(area, theme.panel);
        let snapshot = self.collector.snapshot();
        let mut rest = area.inset(SPACE + 4.0, SPACE);
        let heading = rest.cut_top(TITLE);
        let text = "System Summary";
        ui.canvas
            .text(heading, text, Font::Heading, theme.text_strong, Align::Left);
        rest.cut_top(4.0);
        // Cards keep a readable shape on a large screen.
        let width = ((rest.width() - SPACE) / 2.0).min(560.0);
        let height = ((rest.height() - SPACE) / 2.0).min(300.0);
        for (i, card) in CARDS.iter().enumerate() {
            let (column, line) = ((i % 2) as f32, (i / 2) as f32);
            let left = rest.left + column * (width + SPACE);
            let top = rest.top + line * (height + SPACE);
            show_card(ui, Rect::new(left, top, width, height), card, &snapshot);
        }
    }
}

/// The adapter that moved the most data lately. Most of the others that
/// Windows lists are idle.
fn busiest(snapshot: &Snapshot) -> Option<&str> {
    let traffic = |s: &&SeriesSnapshot| s.path.counter == "Bytes Total/sec";
    let average = |s: &SeriesSnapshot| s.stats.avg.unwrap_or(-1.0);
    snapshot
        .series
        .iter()
        .filter(traffic)
        .max_by(|a, b| average(a).total_cmp(&average(b)))
        .and_then(|s| s.path.instance.as_deref())
}

fn show_card(ui: &mut Ui, area: Rect, card: &Card, snapshot: &Snapshot) {
    let theme = ui.theme();
    let shape = area;
    ui.canvas.fill_round(shape, 6.0, theme.window);
    ui.canvas.stroke_round(shape, 6.0, 1.0, theme.line);
    let mut rest = area.inset(14.0, 8.0);
    ui.push_clip(rest);
    let wildcard = card.instance == Some("*");
    let instance = if wildcard {
        busiest(snapshot)
    } else {
        card.instance
    };
    let mut title = rest.cut_top(TITLE);
    let width = ui.width(card.title);
    ui.strong(title.cut_left(width), card.title);
    title.left += GAP * 2.0;
    if let Some(name) = instance.filter(|_| wildcard) {
        ui.canvas
            .text(title, name, Font::Body, theme.text_weak, Align::Right);
    }

    let mut first = None;
    for (i, metric) in card.metrics.iter().enumerate() {
        let mut wanted = path(card, metric);
        if wildcard {
            wanted.instance = instance.map(Into::into);
        }
        let key = wanted.key();
        let series = snapshot.series.iter().find(|s| s.path.key() == key);
        if i == 0 {
            first = series;
        }
        let row = rest.cut_top(ROW);
        ui.rule(row.left, row.right, row.top);
        let value = series.and_then(|s| s.stats.last);
        let text = value.map_or_else(|| "–".into(), |v| figure(v, metric.unit));
        let width = ui.width(&text);
        ui.strong(right(row, width), &text);
        let name = Rect {
            right: row.right - width - GAP,
            ..row
        };
        ui.label(name, metric.counter);
    }

    rest.cut_top(6.0);
    if let Some(series) = first.filter(|_| rest.height() >= 24.0) {
        show_history(ui, rest, series, card);
    }
    ui.pop_clip();
}

fn right(row: Rect, width: f32) -> Rect {
    Rect {
        left: row.right - width,
        ..row
    }
}

/// The first counter over the last minute.
fn show_history(ui: &Ui, area: Rect, series: &SeriesSnapshot, card: &Card) {
    ui.canvas.fill_round(area, 3.0, ui.theme().graph);
    let highest = series.stats.max.unwrap_or(0.0);
    let top = match card.metrics[0].unit {
        Unit::Percent => highest.max(100.0),
        _ => highest.max(1.0) * 1.1,
    };
    let Some(end) = series.samples.last().map(|s| s.t) else {
        return;
    };
    let span = HISTORY as f64 * INTERVAL.as_secs_f64();
    let inner = area.inset(2.0, 3.0);
    let points = series.samples.iter().map(|s| {
        let x = inner.right - ((end - s.t) / span) as f32 * inner.width();
        let share = (s.value? / top).clamp(0.0, 1.0) as f32;
        Some(pt(x, inner.bottom - share * inner.height()))
    });
    ui.canvas.push_clip(area);
    let mut before = None;
    for point in points {
        if let (Some(from), Some(to)) = (before, point) {
            ui.canvas.line(from, to, 1.5, card.color);
        }
        before = point;
    }
    ui.canvas.pop_clip();
}

fn figure(value: f64, unit: Unit) -> String {
    match unit {
        Unit::Percent => format!("{value:.1}%"),
        Unit::Number => format!("{value:.1}"),
        Unit::Megabytes => format!("{} MB", format::plain(value.round())),
        Unit::BytesPerSecond => format!("{}/s", format::bytes(value)),
        Unit::BitsPerSecond => match value {
            v if v >= 1e9 => format!("{:.1} Gbit/s", v / 1e9),
            v => format!("{:.0} Mbit/s", v / 1e6),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn windows_has_every_counter_on_the_cards() {
        let config = CollectorConfig {
            interval: Duration::from_millis(200),
            ..Default::default()
        };
        let collector = Collector::spawn(config, |_| {}).unwrap();
        for card in &CARDS {
            for metric in &card.metrics {
                collector.add(path(card, metric));
            }
        }
        let started = Instant::now();
        while collector.snapshot().ticks < 4 {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Ok(event) = collector.events().try_recv() {
            panic!("{event:?}");
        }
        let snapshot = collector.snapshot();
        for card in CARDS.iter().filter(|c| c.instance != Some("*")) {
            for metric in &card.metrics {
                let key = path(card, metric).key();
                let series = snapshot.series.iter().find(|s| s.path.key() == key);
                assert!(series.is_some_and(|s| s.stats.last.is_some()), "{key}");
            }
        }
    }
}
