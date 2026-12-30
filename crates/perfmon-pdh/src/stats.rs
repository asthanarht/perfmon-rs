use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// |z| above this marks a sample as anomalous.
pub const ANOMALY_THRESHOLD: f64 = 3.0;
/// Fewer baseline samples than this give meaningless z-scores.
const MIN_BASELINE: usize = 20;
/// Bounds z when the baseline is perfectly flat and the true score is infinite.
const MAX_Z: f64 = 99.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Unix time in seconds.
    pub t: f64,
    /// `None` marks a gap: sampling was paused or the instance had no data.
    pub value: Option<f64>,
    /// Deviation of `value` from the samples that preceded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<f64>,
}

impl Sample {
    pub fn is_anomaly(&self) -> bool {
        self.z.is_some_and(|z| z.abs() > ANOMALY_THRESHOLD)
    }
}

/// Statistics over the samples currently held in a series' window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub last: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub avg: Option<f64>,
    pub z_score: Option<f64>,
    pub duration_secs: f64,
    pub count: usize,
}

impl Stats {
    pub fn compute<'a>(samples: impl IntoIterator<Item = &'a Sample>) -> Self {
        let mut stats = Self::default();
        let mut sum = 0.0;
        let mut first = None;
        for sample in samples {
            stats.last = sample.value;
            stats.z_score = sample.z;
            let Some(v) = sample.value else { continue };
            let start = *first.get_or_insert(sample.t);
            stats.duration_secs = sample.t - start;
            stats.min = Some(stats.min.map_or(v, |m| m.min(v)));
            stats.max = Some(stats.max.map_or(v, |m| m.max(v)));
            sum += v;
            stats.count += 1;
        }
        if stats.count > 0 {
            stats.avg = Some(sum / stats.count as f64);
        }
        stats
    }
}

/// Fixed-capacity sample window for one counter.
#[derive(Clone, Debug)]
pub struct Ring {
    samples: VecDeque<Sample>,
    capacity: usize,
}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(2);
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn samples(&self) -> &VecDeque<Sample> {
        &self.samples
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(2);
        let excess = self.samples.len().saturating_sub(self.capacity);
        self.samples.drain(..excess);
        self.samples.shrink_to(self.capacity);
        self.samples
            .reserve_exact(self.capacity - self.samples.len());
    }

    pub fn has_values(&self) -> bool {
        self.samples.iter().any(|s| s.value.is_some())
    }

    /// Appends a sample. Leading gaps are dropped, as rate counters always
    /// need one priming collection before their first value.
    pub fn push(&mut self, t: f64, value: Option<f64>) {
        if value.is_none() && self.samples.is_empty() {
            return;
        }
        let z = value.and_then(|v| self.z_score(v));
        // Making room first keeps the buffer at its initial allocation.
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample { t, value, z });
    }

    fn z_score(&self, value: f64) -> Option<f64> {
        let (n, sum) = self
            .samples
            .iter()
            .filter_map(|s| s.value)
            .fold((0usize, 0.0), |(n, sum), v| (n + 1, sum + v));
        if n < MIN_BASELINE {
            return None;
        }
        let mean = sum / n as f64;
        let variance = self
            .samples
            .iter()
            .filter_map(|s| s.value)
            .map(|v| (v - mean).powi(2))
            .sum::<f64>()
            / n as f64;
        let diff = value - mean;
        if diff == 0.0 {
            return Some(0.0);
        }
        // A floor of 1% of the mean stops near-constant counters from
        // reporting trivial wobbles as anomalies.
        let deviation = variance.sqrt().max(mean.abs() * 0.01);
        Some((diff / deviation).clamp(-MAX_Z, MAX_Z))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(values: impl IntoIterator<Item = f64>) -> Ring {
        let mut ring = Ring::new(300);
        for (i, v) in values.into_iter().enumerate() {
            ring.push(i as f64, Some(v));
        }
        ring
    }

    #[test]
    fn stats_skip_gaps_and_evicted_samples() {
        let mut ring = Ring::new(4);
        ring.push(0.0, None);
        assert!(ring.samples().is_empty());
        for (t, v) in [
            (1.0, Some(100.0)),
            (2.0, Some(2.0)),
            (3.0, None),
            (4.0, Some(4.0)),
            (5.0, Some(6.0)),
        ] {
            ring.push(t, v);
        }
        let stats = Stats::compute(ring.samples());
        assert_eq!(
            (stats.min, stats.max, stats.avg),
            (Some(2.0), Some(6.0), Some(4.0))
        );
        assert_eq!(
            (stats.last, stats.count, stats.duration_secs),
            (Some(6.0), 3, 3.0)
        );
    }

    #[test]
    fn spike_is_scored_against_prior_samples() {
        let mut ring = ring((0..40).map(|i| 10.0 + f64::from(i % 3)));
        assert!(ring.samples().iter().all(|s| !s.is_anomaly()));
        ring.push(40.0, Some(80.0));
        assert!(ring.samples().back().unwrap().is_anomaly());
    }

    #[test]
    fn flat_baselines_stay_finite() {
        let mut flat = ring([0.0; 30]);
        flat.push(30.0, Some(5.0));
        assert_eq!(flat.samples().back().unwrap().z, Some(MAX_Z));
        let mut wobble = ring([1000.0; 30]);
        wobble.push(30.0, Some(1001.0));
        assert!(!wobble.samples().back().unwrap().is_anomaly());
        assert!(ring([1.0; 5]).samples().iter().all(|s| s.z.is_none()));
    }
}
