//! Playback of a saved log as if it were being recorded now.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use perfmon_export::Log;
use perfmon_pdh::{ProcessTick, SeriesId, SeriesSnapshot, Snapshot, Stats, SubscriptionId};

use crate::ui::series::Styles;

pub const SPEEDS: [f64; 6] = [1.0, 2.0, 5.0, 10.0, 60.0, 300.0];
/// Rebuilding a snapshot copies samples, so playback limits how often it does.
const REBUILD_EVERY: Duration = Duration::from_millis(50);

pub struct Replay {
    pub name: String,
    pub styles: Styles,
    pub playing: bool,
    pub speed: f64,
    pub start: f64,
    pub end: f64,
    cursor: f64,
    log: Log,
    processes: Vec<Arc<ProcessTick>>,
    snapshot: Arc<Snapshot>,
    built: Option<(f64, Instant)>,
}

impl Replay {
    /// Starts at the end, showing the whole log. Fails when it has no samples.
    pub fn new(name: String, mut log: Log) -> Option<Self> {
        let (start, end) = log.time_range()?;
        let processes = std::mem::take(&mut log.processes);
        let mut replay = Self {
            name,
            styles: Styles::default(),
            playing: false,
            speed: 1.0,
            start,
            end,
            cursor: end,
            log,
            processes: processes.into_iter().map(Arc::new).collect(),
            snapshot: Arc::default(),
            built: None,
        };
        replay.rebuild();
        Some(replay)
    }

    pub fn cursor(&self) -> f64 {
        self.cursor
    }

    pub fn seek(&mut self, t: f64) {
        self.cursor = t.clamp(self.start, self.end);
    }

    pub fn toggle(&mut self) {
        self.playing = !self.playing;
        if self.playing && self.cursor >= self.end {
            self.cursor = self.start;
        }
    }

    pub fn advance(&mut self, elapsed: f64) {
        if self.playing {
            self.seek(self.cursor + elapsed * self.speed);
            self.playing = self.cursor < self.end;
        }
    }

    /// Drops a counter from this view of the log; the file is untouched.
    pub fn remove(&mut self, key: &str) {
        self.log.counters.retain(|c| c.path.key() != key);
        self.built = None;
    }

    /// Everything recorded up to the cursor.
    pub fn snapshot(&mut self) -> Arc<Snapshot> {
        let stale = self.built.is_none_or(|(cursor, at)| {
            cursor != self.cursor && (!self.playing || at.elapsed() >= REBUILD_EVERY)
        });
        if stale {
            self.rebuild();
        }
        Arc::clone(&self.snapshot)
    }

    fn rebuild(&mut self) {
        let series = self.log.counters.iter().enumerate().map(|(i, counter)| {
            let end = counter.samples.partition_point(|s| s.t <= self.cursor);
            let samples = counter.samples[..end].to_vec();
            SeriesSnapshot {
                id: SeriesId(i as u64),
                subscription: SubscriptionId(i as u64),
                path: counter.path.clone(),
                stats: Stats::compute(&samples),
                samples,
                alerting: false,
            }
        });
        let end = self.processes.partition_point(|p| p.t <= self.cursor);
        self.snapshot = Arc::new(Snapshot {
            interval: Duration::from_millis(self.log.interval_ms),
            paused: true,
            series: series.collect(),
            processes: self.processes[..end].to_vec(),
            ..Default::default()
        });
        self.built = Some((self.cursor, Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use perfmon_export::LogCounter;
    use perfmon_pdh::Sample;

    use super::*;

    fn log(count: u32) -> Log {
        let samples: Vec<_> = (0..count)
            .map(|i| Sample {
                t: 100.0 + f64::from(i),
                value: Some(f64::from(i)),
                z: None,
            })
            .collect();
        Log {
            version: 1,
            captured_at: 0.0,
            interval_ms: 1000,
            counters: vec![LogCounter {
                path: r"\Memory\Pages/sec".parse().unwrap(),
                stats: Stats::default(),
                samples,
            }],
            processes: Vec::new(),
        }
    }

    #[test]
    fn plays_from_the_start_and_stops_at_the_end() {
        let mut replay = Replay::new("log".into(), log(11)).unwrap();
        assert_eq!(replay.snapshot().series[0].samples.len(), 11);
        replay.toggle();
        assert_eq!(replay.cursor(), 100.0);
        replay.speed = 2.0;
        replay.advance(2.0);
        replay.playing = false;
        let series = &replay.snapshot().series[0];
        assert_eq!(series.samples.len(), 5);
        assert_eq!(series.stats.max, Some(4.0), "statistics follow the cursor");
        replay.toggle();
        replay.advance(60.0);
        assert!(!replay.playing);
        assert_eq!(replay.cursor(), 110.0);
        assert!(Replay::new("empty".into(), log(0)).is_none());
    }
}
