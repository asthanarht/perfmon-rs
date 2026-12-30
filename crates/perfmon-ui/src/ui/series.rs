//! How each counter is drawn, and the maths behind the graph.

use std::{collections::HashMap, ops::Range, sync::Arc};

use perfmon_pdh::{IDLE_PROCESS_GAP, ProcessTick, Sample, SeriesSnapshot};

use crate::ui::{geometry::Color, theme};

/// Multipliers offered in the legend, as in perfmon.
pub const SCALES: [f64; 15] = [
    1e-9, 1e-8, 1e-7, 1e-6, 1e-5, 1e-4, 1e-3, 0.01, 0.1, 1.0, 10.0, 100.0, 1e3, 1e4, 1e5,
];

#[derive(Clone, Debug)]
pub struct Style {
    pub color: Color,
    /// Chosen by the user; `None` follows the data.
    pub scale: Option<f64>,
    pub auto_scale: f64,
    pub visible: bool,
}

impl Style {
    pub fn scale(&self) -> f64 {
        self.scale.unwrap_or(self.auto_scale)
    }
}

/// Styles by counter path, so they survive removal and re-adding of series.
#[derive(Default)]
pub struct Styles(pub HashMap<String, Style>);

impl Styles {
    /// Creates a style for a new series, using the least used colour.
    pub fn create(&mut self, key: &str, color: Option<Color>, scale: Option<f64>, visible: bool) {
        let uses = |c: &Color| self.0.values().filter(|s| s.color == *c).count();
        let color = color.unwrap_or_else(|| {
            let free = theme::SERIES.into_iter().min_by_key(uses);
            free.unwrap_or(theme::SERIES[0])
        });
        let style = Style {
            color,
            scale,
            auto_scale: 1.0,
            visible,
        };
        self.0.insert(key.to_owned(), style);
    }
}

/// One series ready to draw.
pub struct View<'a> {
    pub key: String,
    pub series: &'a SeriesSnapshot,
    pub style: Style,
}

impl View<'_> {
    /// Counter and instance, enough to recognise the series in tight spaces.
    pub fn short_name(&self) -> String {
        short_name(self.series)
    }
}

pub fn short_name(series: &SeriesSnapshot) -> String {
    match &series.path.instance {
        Some(instance) => format!("{} ({instance})", series.path.counter),
        None => series.path.counter.clone(),
    }
}

/// The power of ten that brings `max` under 100 without squashing it. The
/// previous choice is kept while it still suits, so lines do not jump about.
pub fn auto_scale(counter: &str, max: Option<f64>, previous: f64) -> f64 {
    let Some(max) = max.map(f64::abs).filter(|m| *m > 0.0 && m.is_finite()) else {
        return previous;
    };
    if counter.contains('%') {
        return 1.0;
    }
    if (5.0..=100.0).contains(&(max * previous)) {
        return previous;
    }
    let fits = SCALES.iter().rev().find(|scale| max * **scale <= 100.0);
    fits.copied().unwrap_or(SCALES[0])
}

pub fn scale_label(scale: f64) -> String {
    if (0.001..1e6).contains(&scale) {
        format!("{scale}")
    } else {
        format!("{scale:e}")
    }
}

/// Samples inside `from..=to`, plus one neighbour each side so that lines run
/// to the edge of the graph.
pub fn window(samples: &[Sample], from: f64, to: f64) -> Range<usize> {
    let start = samples.partition_point(|s| s.t < from).saturating_sub(1);
    let end = (samples.partition_point(|s| s.t <= to) + 1).min(samples.len());
    start..end.max(start)
}

/// Appends samples to `points` as unbroken runs, whose places go to `runs`,
/// thinned to at most four points per `bucket` seconds while keeping every
/// peak and dip.
pub fn segments(
    samples: &[Sample],
    scale: f64,
    bucket: f64,
    points: &mut Vec<[f64; 2]>,
    runs: &mut Vec<Range<usize>>,
) {
    let point = |s: &Sample| [s.t, s.value.unwrap_or(0.0) * scale];
    for run in samples.split(|s| s.value.is_none()) {
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            continue;
        };
        let start = points.len();
        if bucket <= 0.0 || (run.len() as f64) < 4.0 * (last.t - first.t) / bucket {
            points.extend(run.iter().map(point));
        } else {
            let group = |s: &Sample| (s.t / bucket).floor();
            for group in run.chunk_by(|a, b| group(a) == group(b)) {
                let (mut low, mut high) = (0, 0);
                for (i, sample) in group.iter().enumerate() {
                    if sample.value < group[low].value {
                        low = i;
                    }
                    if sample.value > group[high].value {
                        high = i;
                    }
                }
                let mut previous = None;
                for i in [0, low.min(high), low.max(high), group.len() - 1] {
                    if previous != Some(i) {
                        points.push(point(&group[i]));
                    }
                    previous = Some(i);
                }
            }
        }
        runs.push(start..points.len());
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anomaly {
    pub start: f64,
    pub end: f64,
    pub peak_t: f64,
    pub peak_z: f64,
}

/// Groups neighbouring anomalous samples into episodes.
pub fn anomalies(samples: &[Sample]) -> Vec<Anomaly> {
    samples
        .chunk_by(|a, b| a.is_anomaly() == b.is_anomaly())
        .filter(|run| run[0].is_anomaly())
        .filter_map(|run| {
            let z = |s: &&Sample| s.z.unwrap_or(0.0).abs();
            let peak = run.iter().max_by(|a, b| z(a).total_cmp(&z(b)))?;
            Some(Anomaly {
                start: run[0].t,
                end: run[run.len() - 1].t,
                peak_t: peak.t,
                peak_z: peak.z?,
            })
        })
        .collect()
}

fn nearest_index(len: usize, t: f64, time: impl Fn(usize) -> f64) -> Option<usize> {
    let (mut low, mut high) = (0, len);
    while low < high {
        let middle = (low + high) / 2;
        if time(middle) < t {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let before = low.checked_sub(1);
    let after = (low < len).then_some(low);
    match (before, after) {
        (Some(b), Some(a)) if t - time(b) <= time(a) - t => Some(b),
        (before, after) => after.or(before),
    }
}

pub fn nearest_sample(samples: &[Sample], t: f64) -> Option<&Sample> {
    nearest_index(samples.len(), t, |i| samples[i].t).map(|i| &samples[i])
}

/// The process readings taken closest to `t`, if within `tolerance` seconds.
pub fn processes_at(ticks: &[Arc<ProcessTick>], t: f64, tolerance: f64) -> Option<&ProcessTick> {
    let index = nearest_index(ticks.len(), t, |i| ticks[i].t)?;
    let tick = &ticks[index];
    ((tick.t - t).abs() <= tolerance).then_some(&**tick)
}

/// The most informative process readings for the moment `t`. Processes are
/// not listed on every tick, so these may be somewhat older or newer; callers
/// should then say when they were taken.
pub fn processes_near(ticks: &[Arc<ProcessTick>], t: f64) -> Option<&ProcessTick> {
    processes_at(ticks, t, IDLE_PROCESS_GAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: f64, value: Option<f64>, z: Option<f64>) -> Sample {
        Sample { t, value, z }
    }

    #[test]
    fn auto_scale_fits_values_and_resists_flapping() {
        assert_eq!(auto_scale("Bytes/sec", Some(5_000_000.0), 1.0), 1e-5);
        assert_eq!(auto_scale("Queue", Some(0.3), 1.0), 100.0);
        assert_eq!(auto_scale("% Processor Time", Some(0.3), 1.0), 1.0);
        assert_eq!(auto_scale("Queue", Some(7.0), 1.0), 1.0, "still suits");
        assert_eq!(auto_scale("Queue", Some(0.0), 0.1), 0.1);
        assert_eq!(auto_scale("Queue", None, 0.1), 0.1);
    }

    #[test]
    fn segments_break_at_gaps_and_keep_peaks() {
        let mut samples: Vec<_> = (0..1000)
            .map(|i| sample(f64::from(i), Some(1.0), None))
            .collect();
        samples[500].value = Some(99.0);
        samples[700].value = None;
        let (mut points, mut runs) = (Vec::new(), Vec::new());
        segments(&samples, 2.0, 100.0, &mut points, &mut runs);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].end, points.len());
        assert!(points.len() < 60);
        assert!(points[runs[0].clone()].contains(&[500.0, 198.0]));
        assert!(points.is_sorted_by_key(|p| p[0]));
        points.clear();
        runs.clear();
        segments(&samples, 1.0, 0.0, &mut points, &mut runs);
        assert_eq!(runs[0], 0..700);
    }

    #[test]
    fn groups_anomalies_into_episodes() {
        let z = [0.0, 4.0, -6.0, 1.0, 3.5];
        let samples: Vec<_> = z
            .iter()
            .enumerate()
            .map(|(i, z)| sample(i as f64, Some(0.0), Some(*z)))
            .collect();
        let found = anomalies(&samples);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].start, found[0].end), (1.0, 2.0));
        assert_eq!((found[0].peak_t, found[0].peak_z), (2.0, -6.0));
    }

    #[test]
    fn finds_the_nearest_reading() {
        let samples: Vec<_> = [1.0, 2.0, 4.0].map(|t| sample(t, None, None)).to_vec();
        let nearest = |t| nearest_sample(&samples, t).unwrap().t;
        assert_eq!([0.0, 2.9, 3.1, 9.0].map(nearest), [1.0, 2.0, 4.0, 4.0]);
        assert!(nearest_sample(&[], 1.0).is_none());
        let tick = ProcessTick {
            t: 10.0,
            ..Default::default()
        };
        let ticks = [Arc::new(tick)];
        assert!(processes_at(&ticks, 10.4, 0.5).is_some());
        assert!(processes_at(&ticks, 11.0, 0.5).is_none());
        assert_eq!(window(&samples, 1.5, 1.9), 0..2);
    }
}
