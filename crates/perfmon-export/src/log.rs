use std::{
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::Path,
};

use chrono::DateTime;
use perfmon_pdh::{BinaryLog, CounterPath, PdhError, ProcessTick, Ring, Sample, Snapshot, Stats};
use serde::{Deserialize, Serialize};

use crate::csv_log;

const VERSION: u32 = 1;
/// Window for recomputing z-scores, matching the live default.
const SCORE_WINDOW: usize = 300;

/// A captured window of counter data that can be saved, diffed and replayed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Log {
    pub version: u32,
    /// Unix time in seconds of the newest sample.
    pub captured_at: f64,
    pub interval_ms: u64,
    pub counters: Vec<LogCounter>,
    /// Only JSON logs carry process data.
    #[serde(default)]
    pub processes: Vec<ProcessTick>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogCounter {
    pub path: CounterPath,
    pub stats: Stats,
    pub samples: Vec<Sample>,
}

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("could not access the file: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a valid JSON log: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not a valid CSV log: {0}")]
    Csv(#[from] csv::Error),
    #[error("not a performance log: {0}")]
    Format(String),
    #[error("log version {0} is newer than this program supports")]
    Version(u32),
    #[error("unsupported file type; use .csv, .json or .blg")]
    Extension,
    #[error("logs can only be saved as .csv or .json")]
    SaveExtension,
    #[error("not a readable binary log: {0}")]
    Binary(#[from] PdhError),
}

impl Log {
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        let counters: Vec<_> = snapshot
            .series
            .iter()
            .map(|s| LogCounter {
                path: s.path.clone(),
                stats: s.stats,
                samples: s.samples.clone(),
            })
            .collect();
        Self {
            version: VERSION,
            captured_at: time_range(&counters).map_or(0.0, |r| r.1),
            interval_ms: snapshot.interval.as_millis() as u64,
            counters,
            processes: snapshot.processes.iter().map(|p| (**p).clone()).collect(),
        }
    }

    pub(crate) fn from_counters(counters: Vec<LogCounter>) -> Self {
        Self {
            version: VERSION,
            captured_at: time_range(&counters).map_or(0.0, |r| r.1),
            interval_ms: typical_interval_ms(&counters),
            counters,
            processes: Vec::new(),
        }
    }

    /// First and last sample times.
    pub fn time_range(&self) -> Option<(f64, f64)> {
        time_range(&self.counters)
    }

    /// Saves as CSV or JSON depending on the file extension.
    pub fn save(&self, path: &Path) -> Result<(), LogError> {
        let write: fn(&Self, &mut dyn Write) -> Result<(), LogError> =
            match extension(path).as_str() {
                "csv" => |log, out| csv_log::write(log, out),
                "json" => |log, out| Ok(serde_json::to_writer_pretty(out, log)?),
                _ => return Err(LogError::SaveExtension),
            };
        let mut out = BufWriter::new(File::create(path)?);
        write(self, &mut out)?;
        out.flush()?;
        Ok(())
    }

    /// How many bytes the log would take as JSON.
    pub fn json_size(&self) -> u64 {
        struct Counter(u64);
        impl Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += bytes.len() as u64;
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut counter = Counter(0);
        // Neither the counter nor these types can fail.
        let _ = serde_json::to_writer_pretty(&mut counter, self);
        counter.0
    }

    /// Loads a log saved by [`Log::save`], or a CSV or binary log from perfmon.
    pub fn load(path: &Path) -> Result<Self, LogError> {
        let open = || File::open(path).map(BufReader::new);
        match extension(path).as_str() {
            "csv" => csv_log::read(open()?),
            "json" => {
                let log: Self = serde_json::from_reader(open()?)?;
                if log.version > VERSION {
                    return Err(LogError::Version(log.version));
                }
                let ordered = |c: &LogCounter| c.samples.is_sorted_by_key(|s| s.t);
                if !log.counters.iter().all(ordered) || !log.processes.is_sorted_by_key(|p| p.t) {
                    return Err(LogError::Format("samples are out of order".into()));
                }
                Ok(log)
            }
            "blg" => read_binary(path),
            _ => Err(LogError::Extension),
        }
    }
}

fn read_binary(path: &Path) -> Result<Log, LogError> {
    // PDH is less clear about files that are missing or in use.
    File::open(path)?;
    let mut source = BinaryLog::open(&std::path::absolute(path)?)?;
    let paths = source.counters().cloned().map(csv_log::localize);
    let mut log = Builder::new(paths.collect())?;
    while let Some(record) = source.next_record()? {
        let wall = DateTime::from_timestamp_millis((record.local_time * 1000.0).round() as i64);
        if let Some(time) = wall.and_then(|t| csv_log::local_time(t.naive_utc())) {
            log.push(time.timestamp_millis() as f64 / 1000.0, record.values);
        }
    }
    Ok(log.finish())
}

/// Assembles a log from records, recomputing the z-scores.
pub(crate) struct Builder {
    counters: Vec<(CounterPath, Vec<Sample>, Ring)>,
    previous: f64,
}

impl Builder {
    pub fn new(paths: Vec<CounterPath>) -> Result<Self, LogError> {
        if paths.is_empty() {
            return Err(LogError::Format("no counters found".into()));
        }
        let counter = |path| (path, Vec::new(), Ring::new(SCORE_WINDOW));
        Ok(Self {
            counters: paths.into_iter().map(counter).collect(),
            previous: f64::NEG_INFINITY,
        })
    }

    /// Adds a record with one value per counter.
    pub fn push(&mut self, t: f64, values: impl IntoIterator<Item = Option<f64>>) {
        if t <= self.previous {
            // Clock changes can repeat a period; replay needs ordered time.
            return;
        }
        self.previous = t;
        for ((_, samples, ring), value) in self.counters.iter_mut().zip(values) {
            ring.push(t, value);
            let z = ring.samples().back().and_then(|s| s.z);
            samples.push(Sample { t, value, z });
        }
    }

    pub fn finish(self) -> Log {
        let counter = |(path, samples, _): (_, Vec<Sample>, _)| LogCounter {
            path,
            stats: Stats::compute(&samples),
            samples,
        };
        Log::from_counters(self.counters.into_iter().map(counter).collect())
    }
}

fn extension(path: &Path) -> String {
    let extension = path.extension().unwrap_or_default();
    extension.to_string_lossy().to_lowercase()
}

fn time_range(counters: &[LogCounter]) -> Option<(f64, f64)> {
    let ends = |c: &LogCounter| Some((c.samples.first()?.t, c.samples.last()?.t));
    counters
        .iter()
        .filter_map(ends)
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

fn typical_interval_ms(counters: &[LogCounter]) -> u64 {
    let Some(longest) = counters.iter().max_by_key(|c| c.samples.len()) else {
        return 0;
    };
    let mut steps: Vec<f64> = longest
        .samples
        .windows(2)
        .map(|w| w[1].t - w[0].t)
        .collect();
    steps.sort_by(f64::total_cmp);
    let median = steps.get(steps.len() / 2).copied().unwrap_or_default();
    (median * 1000.0).round() as u64
}

#[cfg(test)]
mod tests {
    use perfmon_pdh::ProcessUsage;

    use super::*;

    fn sample_log() -> Log {
        let counter = |path: &str, values: &[(f64, Option<f64>)]| {
            let samples: Vec<_> = values
                .iter()
                .map(|&(t, value)| Sample { t, value, z: None })
                .collect();
            LogCounter {
                path: path.parse().unwrap(),
                stats: Stats::compute(&samples),
                samples,
            }
        };
        let t = 1_760_000_000.25;
        let mut log = Log::from_counters(vec![
            counter(
                r"\Processor(_Total)\% Processor Time",
                &[(t, Some(1.5)), (t + 1.0, None), (t + 2.0, Some(0.1 + 0.2))],
            ),
            counter(
                r#"\Net(Intel "A", (LAN))\Bytes/sec"#,
                &[(t + 1.0, Some(1e12)), (t + 2.0, Some(0.0))],
            ),
        ]);
        log.processes = vec![ProcessTick {
            t,
            top_cpu: vec![ProcessUsage {
                pid: 4,
                name: "System".into(),
                cpu_percent: 2.0,
                working_set_bytes: 1,
                io_bytes_per_sec: 0.0,
            }],
            ..Default::default()
        }];
        log
    }

    fn round_trip(log: &Log, name: &str) -> Log {
        let path = std::env::temp_dir().join(format!("perfmon-{}-{name}", std::process::id()));
        log.save(&path).unwrap();
        let loaded = Log::load(&path);
        std::fs::remove_file(path).unwrap();
        loaded.unwrap()
    }

    #[test]
    fn json_round_trips_exactly() {
        let log = sample_log();
        assert_eq!(round_trip(&log, "a.json"), log);
    }

    #[test]
    fn csv_round_trips_counters() {
        let mut log = sample_log();
        let loaded = round_trip(&log, "a.CSV");
        log.processes.clear();
        // Every CSV column spans every row, so a late starter gains a gap.
        let start = log.counters[0].samples[0].t;
        let gap = Sample {
            t: start,
            value: None,
            z: None,
        };
        log.counters[1].samples.insert(0, gap);
        assert_eq!(loaded, log);
    }

    #[test]
    fn explains_unusable_files() {
        let load = |name: &str| Log::load(Path::new(name)).unwrap_err().to_string();
        assert!(load("x.txt").contains(".blg"));
        let path = std::env::temp_dir().join(format!("perfmon-{}-bad.blg", std::process::id()));
        std::fs::write(&path, "not a log").unwrap();
        let error = Log::load(&path).unwrap_err().to_string();
        std::fs::remove_file(&path).unwrap();
        assert!(error.contains("not a performance log"), "{error}");
    }

    /// `typeperf` writes the same format as Performance Monitor without
    /// needing an administrator, and `relog` says what is in it.
    #[test]
    fn binary_logs_read_the_same_as_their_conversion() {
        let cpus = r"\Processor(*)\% Processor Time";
        let total = r"\Processor(_Total)\% Processor Time";
        let memory = r"\Memory\Available MBytes";
        assert!(compare_with_conversion("both", &[cpus, memory]) > 2);
        // Counters with and without instances are looked up separately.
        assert_eq!(compare_with_conversion("instance", &[total]), 1);
        assert_eq!(compare_with_conversion("plain", &[memory]), 1);
    }

    /// Returns the number of counters in the log.
    fn compare_with_conversion(name: &str, counters: &[&str]) -> usize {
        let run = |program: &str, args: &[&str]| {
            let output = std::process::Command::new(program).args(args).output();
            let output = output.unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        let dir = std::env::temp_dir().join(format!("perfmon-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = ["a.blg", "a.csv"].map(|name| dir.join(name));
        let [blg, csv] = files.each_ref().map(|f| f.to_str().unwrap());
        let options = ["-si", "1", "-sc", "3", "-f", "BIN", "-o", blg, "-y"];
        run("typeperf", &[counters, &options].concat());
        run("relog", &[blg, "-f", "csv", "-o", csv, "-y"]);
        let logs = files.each_ref().map(|path| Log::load(path).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();

        let [binary, text] = logs;
        assert_eq!(binary.counters.len(), text.counters.len());
        for expected in &text.counters {
            let key = expected.path.key();
            let found = binary.counters.iter().find(|c| c.path.key() == key);
            let found = found.unwrap_or_else(|| panic!("no {key}"));
            assert_eq!(found.samples.len(), expected.samples.len());
            for (a, b) in found.samples.iter().zip(&expected.samples) {
                assert!((a.t - b.t).abs() < 0.002, "{a:?} {b:?}");
                match (a.value, b.value) {
                    (Some(a), Some(b)) => assert!((a - b).abs() <= 1e-6 * b.abs().max(1.0)),
                    (a, b) => assert_eq!(a, b, "{key}"),
                }
            }
        }
        binary.counters.len()
    }
}
