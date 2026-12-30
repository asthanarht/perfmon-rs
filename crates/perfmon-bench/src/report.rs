//! Statistics and the Markdown report.

use std::{fmt::Write, time::Duration};

use crate::scenario::Scenario;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum App {
    Native,
    Rust,
}

impl App {
    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "perfmon.exe",
            Self::Rust => "perfmon-rs",
        }
    }
}

/// Everything measured for one program in one run of one scenario.
#[derive(Clone, Copy, Debug, Default)]
pub struct Measurement {
    pub startup_ms: f64,
    pub first_sample_ms: f64,
    pub private_working_set_mb: f64,
    pub commit_mb: f64,
    pub cpu_average: f64,
    pub cpu_peak: f64,
    pub megacycles_per_second: f64,
    pub timing: Timing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
    pub interval_ms: f64,
    /// Mean distance between an actual gap and the target interval.
    pub jitter_ms: f64,
    pub worst_ms: f64,
    /// How far the schedule slips in a minute, in either direction.
    pub drift_ms: f64,
}

impl Timing {
    /// `None` if there are too few collections to compare.
    pub fn new(collections: &[Duration], target_ms: f64) -> Option<Self> {
        let gaps: Vec<f64> = collections
            .windows(2)
            .map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0)
            .collect();
        if gaps.is_empty() {
            return None;
        }
        let count = gaps.len() as f64;
        let elapsed: f64 = gaps.iter().sum();
        let errors = || gaps.iter().map(|gap| (gap - target_ms).abs());
        let target_elapsed = target_ms * count;
        Some(Self {
            interval_ms: elapsed / count,
            jitter_ms: errors().sum::<f64>() / count,
            worst_ms: errors().fold(0.0, f64::max),
            drift_ms: (elapsed - target_elapsed).abs() / target_elapsed * 60_000.0,
        })
    }
}

pub fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    match values.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2.0,
    }
}

/// Lower is better for every metric, so a reduction is an improvement.
fn improvement(native: f64, rust: f64) -> String {
    if !(native > 0.0 && rust.is_finite()) {
        return "n/a".into();
    }
    let percent = (native - rust) / native * 100.0;
    if percent.abs() < 0.05 {
        "0.0%".into()
    } else {
        format!("{percent:+.1}%")
    }
}

struct Metric {
    name: &'static str,
    digits: usize,
    read: fn(&Measurement) -> f64,
}

const fn metric(name: &'static str, digits: usize, read: fn(&Measurement) -> f64) -> Metric {
    Metric { name, digits, read }
}

const METRICS: [Metric; 10] = [
    metric("Startup to responsive window (ms)", 0, |m| m.startup_ms),
    metric("Startup to first sample (ms) ¹", 0, |m| m.first_sample_ms),
    metric("Private working set (MB)", 1, |m| m.private_working_set_mb),
    metric("Commit size (MB)", 1, |m| m.commit_mb),
    metric("CPU, average (%)", 3, |m| m.cpu_average),
    metric("CPU, peak (%)", 2, |m| m.cpu_peak),
    metric("CPU cycles (millions/s)", 1, |m| m.megacycles_per_second),
    metric("Polling jitter, mean (ms) ¹", 2, |m| m.timing.jitter_ms),
    metric("Polling jitter, worst (ms) ¹", 2, |m| m.timing.worst_ms),
    metric("Polling drift per minute (ms) ¹", 1, |m| m.timing.drift_ms),
];

pub struct ScenarioResult {
    pub scenario: Scenario,
    pub interval_ms: u32,
    pub counters: usize,
    pub native: Vec<Measurement>,
    pub rust: Vec<Measurement>,
}

pub struct DiskFootprint {
    pub native: u64,
    pub rust: u64,
}

struct Row {
    name: String,
    native: String,
    rust: String,
    change: String,
}

pub fn markdown(environment: &str, results: &[ScenarioResult], disk: &DiskFootprint) -> String {
    let mut text = format!("{environment}\n");
    let mut table = |heading: &str, rows: &[Row]| {
        let _ = write!(
            text,
            "\n**{heading}**\n\n| Metric | perfmon.exe | perfmon-rs | % Improvement |\n\
             |---|---:|---:|---:|\n"
        );
        for row in rows {
            let _ = writeln!(
                text,
                "| {} | {} | {} | {} |",
                row.name, row.native, row.rust, row.change
            );
        }
    };
    for result in results {
        let row = |metric: &Metric| {
            let native = median(result.native.iter().map(metric.read).collect());
            let rust = median(result.rust.iter().map(metric.read).collect());
            Row {
                name: metric.name.into(),
                native: format!("{native:.*}", metric.digits),
                rust: format!("{rust:.*}", metric.digits),
                change: improvement(native, rust),
            }
        };
        let plural = if result.counters == 1 { "" } else { "s" };
        let heading = format!(
            "Scenario {} ({} counter{plural}, {} ms)",
            result.scenario.title(),
            result.counters,
            result.interval_ms
        );
        table(&heading, &METRICS.iter().map(row).collect::<Vec<_>>());
    }
    let megabytes = |bytes: u64| bytes as f64 / 1_048_576.0;
    let (native, rust) = (megabytes(disk.native), megabytes(disk.rust));
    table(
        "Disk footprint",
        &[Row {
            name: "Executables (MB) ²".into(),
            native: format!("{native:.2}"),
            rust: format!("{rust:.2}"),
            change: improvement(native, rust),
        }],
    );
    text.push_str(
        "\n¹ Measured in a separate launch with a debugger attached, which slows startup.  \n\
         ² `perfmon.exe` + `mmc.exe` + `pdh.dll`, against `perfmon-rs.exe`, which also uses \
         the system's `pdh.dll`.\n",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_separates_jitter_from_drift() {
        let at = |ms: &[u64]| -> Vec<Duration> {
            ms.iter().map(|ms| Duration::from_millis(*ms)).collect()
        };
        let uneven = Timing::new(&at(&[0, 110, 200, 300]), 100.0).unwrap();
        assert!((uneven.jitter_ms - 20.0 / 3.0).abs() < 1e-9);
        assert!((uneven.worst_ms - 10.0).abs() < 1e-9);
        assert!(uneven.drift_ms < 1e-6);
        let late = Timing::new(&at(&[0, 110, 220]), 100.0).unwrap();
        assert!((late.drift_ms - 6000.0).abs() < 1e-6);
        assert_eq!(Timing::new(&at(&[5]), 100.0), None);
    }

    #[test]
    fn median_ignores_outliers() {
        assert_eq!(median(vec![900.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![4.0, 1.0, 2.0, 3.0]), 2.5);
    }

    #[test]
    fn improvement_reports_regressions_as_negative() {
        assert_eq!(improvement(200.0, 50.0), "+75.0%");
        assert_eq!(improvement(100.0, 150.0), "-50.0%");
        assert_eq!(improvement(0.0, 1.0), "n/a");
    }
}
