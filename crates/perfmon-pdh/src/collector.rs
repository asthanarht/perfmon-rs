//! Background sampling thread.
//!
//! PDH is touched only by the worker thread. Readers get immutable
//! [`Snapshot`]s and never wait for a collection, only for a copy of its result.

use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use crate::{
    alert::{Alert, AlertRule, Watch},
    path::CounterPath,
    pdh_engine::{CounterId, PdhError, PdhQuery},
    process::{ProcessSampler, ProcessTick},
    stats::{Ring, Sample, Stats},
};

pub const MIN_INTERVAL: Duration = Duration::from_millis(100);
pub const MAX_INTERVAL: Duration = Duration::from_secs(10);
/// Keeps the first reading prompt when the interval is long.
const MAX_BASELINE: Duration = Duration::from_secs(1);
/// Shortest time between process samples prompted by anomalies.
const MIN_PROCESS_GAP: f64 = 0.5;
/// Time between process samples while someone is looking.
const WATCHED_PROCESS_GAP: f64 = 1.0;
/// Time between process samples otherwise. CPU and I/O usage are differences
/// between two samples, so this bounds the period an anomaly is explained by.
pub const IDLE_PROCESS_GAP: f64 = 30.0;
/// Keeps `\Process(*)` or `\Thread(*)` from creating thousands of series.
pub const MAX_WILDCARD_SERIES: usize = 64;
/// Alerts remembered, unless they scroll out of the window first.
const MAX_ALERTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubscriptionId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SeriesId(pub u64);

/// When to list processes, which costs far more than reading counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessTracking {
    Off,
    /// When a counter turns anomalous, while watched, and now and then to keep
    /// a recent baseline. See [`Collector::set_watched`].
    OnDemand,
    EveryTick,
}

#[derive(Clone, Debug)]
pub struct CollectorConfig {
    pub interval: Duration,
    /// Samples retained per counter.
    pub capacity: usize,
    pub processes: ProcessTracking,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            capacity: 300,
            processes: ProcessTracking::OnDemand,
        }
    }
}

/// A counter to sample. A wildcard instance yields one series per instance,
/// following instances as they come and go.
#[derive(Clone, Debug)]
pub struct CounterSpec {
    pub path: CounterPath,
    /// Instances of a wildcard to leave out.
    pub exclude: Vec<String>,
}

impl From<CounterPath> for CounterSpec {
    fn from(path: CounterPath) -> Self {
        Self {
            path,
            exclude: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SeriesSnapshot {
    pub id: SeriesId,
    pub subscription: SubscriptionId,
    pub path: CounterPath,
    pub samples: Vec<Sample>,
    pub stats: Stats,
    /// Whether an alert rule applies to the latest reading.
    pub alerting: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Collections completed since the collector started.
    pub ticks: u64,
    pub interval: Duration,
    pub capacity: usize,
    pub paused: bool,
    pub series: Vec<SeriesSnapshot>,
    /// Oldest first, with timestamps shared with the samples. There may be
    /// fewer of these than samples; see [`ProcessTracking`].
    pub processes: Vec<Arc<ProcessTick>>,
    /// Alerts that went off within the window, oldest first.
    pub alerts: Vec<Arc<Alert>>,
}

#[derive(Clone, Debug)]
pub enum CollectorEvent {
    AddFailed {
        subscription: SubscriptionId,
        path: CounterPath,
        reason: String,
    },
    Warning(String),
}

enum Command {
    Add(SubscriptionId, CounterSpec),
    Remove(SeriesId),
    RemoveAll,
    Clear,
    SetInterval(Duration),
    SetCapacity(usize),
    SetPaused(bool),
    SetWatched(bool),
    SetAlerts(Vec<AlertRule>),
    Shutdown,
}

/// Handle to the sampling thread, which stops when this is dropped.
pub struct Collector {
    commands: Sender<Command>,
    events: Receiver<CollectorEvent>,
    reader: SnapshotReader,
    next_subscription: AtomicU64,
    worker: Option<JoinHandle<()>>,
}

impl Collector {
    /// Starts sampling. `on_update` runs on the worker with each snapshot it
    /// publishes, so it must be quick.
    pub fn spawn(
        config: CollectorConfig,
        on_update: impl FnMut(&Snapshot) + Send + 'static,
    ) -> Result<Self, PdhError> {
        let (commands, command_rx) = unbounded();
        let (event_tx, events) = unbounded();
        let (ready_tx, ready_rx) = unbounded();
        let shared = Arc::new(Mutex::new(Arc::new(Snapshot::default())));
        let reader = SnapshotReader(Arc::clone(&shared));
        let worker = std::thread::Builder::new()
            .name("perfmon-collector".into())
            .spawn(move || {
                // PDH handles are not `Send`, so the query is opened in here.
                let query = match PdhQuery::open() {
                    Ok(query) => query,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                Worker {
                    query,
                    interval: config.interval.clamp(MIN_INTERVAL, MAX_INTERVAL),
                    capacity: config.capacity.max(2),
                    paused: false,
                    resuming: false,
                    subscriptions: Vec::new(),
                    series: Vec::new(),
                    next_series: 0,
                    tracking: config.processes,
                    watched: false,
                    sampler: ProcessSampler::new(),
                    sampled_at: f64::NEG_INFINITY,
                    processes: Vec::new(),
                    watch: Watch::default(),
                    alerts: Vec::new(),
                    ticks: 0,
                    last_t: 0.0,
                    last_error: None,
                    events: event_tx,
                    shared,
                    on_update: Box::new(on_update),
                }
                .run(&command_rx);
            })
            .expect("the OS can start a thread");
        ready_rx.recv().expect("the worker reports readiness")?;
        Ok(Self {
            commands,
            events,
            reader,
            next_subscription: AtomicU64::new(1),
            worker: Some(worker),
        })
    }

    fn send(&self, command: Command) {
        // Fails only if the worker is gone, when there is nothing to control.
        let _ = self.commands.send(command);
    }

    /// Queues a counter; failures arrive as [`CollectorEvent::AddFailed`].
    pub fn add(&self, spec: impl Into<CounterSpec>) -> SubscriptionId {
        let id = SubscriptionId(self.next_subscription.fetch_add(1, Ordering::Relaxed));
        self.send(Command::Add(id, spec.into()));
        id
    }

    pub fn remove(&self, id: SeriesId) {
        self.send(Command::Remove(id));
    }

    pub fn remove_all(&self) {
        self.send(Command::RemoveAll);
    }

    /// Discards history but keeps sampling the same counters.
    pub fn clear(&self) {
        self.send(Command::Clear);
    }

    pub fn set_interval(&self, interval: Duration) {
        self.send(Command::SetInterval(interval));
    }

    pub fn set_capacity(&self, capacity: usize) {
        self.send(Command::SetCapacity(capacity));
    }

    pub fn set_paused(&self, paused: bool) {
        self.send(Command::SetPaused(paused));
    }

    /// Lists processes about once a second while someone is looking.
    pub fn set_watched(&self, watched: bool) {
        self.send(Command::SetWatched(watched));
    }

    /// Replaces the alert rules. They apply to counters that are being
    /// sampled; they do not add any.
    pub fn set_alerts(&self, rules: Vec<AlertRule>) {
        self.send(Command::SetAlerts(rules));
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.reader.get()
    }

    /// A handle other threads can use to read snapshots.
    pub fn reader(&self) -> SnapshotReader {
        self.reader.clone()
    }

    pub fn events(&self) -> &Receiver<CollectorEvent> {
        &self.events
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone)]
pub struct SnapshotReader(Arc<Mutex<Arc<Snapshot>>>);

impl SnapshotReader {
    pub fn get(&self) -> Arc<Snapshot> {
        Arc::clone(&self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

struct Subscription {
    id: SubscriptionId,
    path: CounterPath,
    counter: CounterId,
    excluded: HashSet<String>,
    warned_limit: bool,
}

struct Series {
    id: SeriesId,
    subscription: SubscriptionId,
    path: CounterPath,
    key: String,
    ring: Ring,
    /// The last tick that brought this series a reading.
    updated: u64,
}

struct Worker {
    query: PdhQuery,
    interval: Duration,
    capacity: usize,
    paused: bool,
    /// The next collection only re-primes rate counters after a pause.
    resuming: bool,
    subscriptions: Vec<Subscription>,
    series: Vec<Series>,
    next_series: u64,
    tracking: ProcessTracking,
    watched: bool,
    sampler: ProcessSampler,
    /// When processes were last listed, on the samples' clock.
    sampled_at: f64,
    processes: Vec<Arc<ProcessTick>>,
    watch: Watch,
    alerts: Vec<Arc<Alert>>,
    ticks: u64,
    last_t: f64,
    last_error: Option<PdhError>,
    events: Sender<CollectorEvent>,
    shared: Arc<Mutex<Arc<Snapshot>>>,
    on_update: Box<dyn FnMut(&Snapshot) + Send>,
}

impl Worker {
    fn run(mut self, commands: &Receiver<Command>) {
        self.publish();
        let mut next_tick = Instant::now();
        loop {
            let received = if self.paused {
                commands.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                commands.recv_deadline(next_tick)
            };
            match received {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(command) => {
                    let was_paused = self.paused;
                    let old_interval = self.interval;
                    let mut added = matches!(command, Command::Add(..));
                    self.apply(command);
                    // Apply bursts of commands before publishing once.
                    while let Ok(command) = commands.try_recv() {
                        if matches!(command, Command::Shutdown) {
                            return;
                        }
                        added |= matches!(command, Command::Add(..));
                        self.apply(command);
                    }
                    if added && !self.paused {
                        // Adding makes PDH resample the query, so a tick right
                        // now would compute rates over a few milliseconds.
                        let result = self.query.collect();
                        self.report(result.err());
                    }
                    let now = Instant::now();
                    if added {
                        next_tick = now + self.interval.min(MAX_BASELINE);
                    } else if was_paused && !self.paused {
                        next_tick = now;
                    } else if self.interval != old_interval {
                        next_tick = next_tick.min(now + self.interval);
                    }
                    self.publish();
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.tick();
                    self.publish();
                    // Skip missed ticks rather than bunching them up.
                    next_tick = (next_tick + self.interval).max(Instant::now());
                }
            }
        }
    }

    fn emit(&self, event: CollectorEvent) {
        let _ = self.events.send(event);
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Add(id, spec) => {
                let path = spec.path.clone();
                if let Err(reason) = self.add(id, spec) {
                    self.emit(CollectorEvent::AddFailed {
                        subscription: id,
                        path,
                        reason,
                    });
                }
            }
            Command::Remove(id) => self.remove(id),
            Command::RemoveAll => {
                for subscription in self.subscriptions.drain(..) {
                    self.query.remove(subscription.counter);
                }
                self.series.clear();
                self.processes.clear();
                self.alerts.clear();
            }
            Command::Clear => {
                self.series.iter_mut().for_each(|s| s.ring.clear());
                self.processes.clear();
                self.alerts.clear();
            }
            Command::SetInterval(interval) => {
                self.interval = interval.clamp(MIN_INTERVAL, MAX_INTERVAL);
            }
            Command::SetCapacity(capacity) => {
                self.capacity = capacity.max(2);
                for series in &mut self.series {
                    series.ring.set_capacity(self.capacity);
                }
            }
            Command::SetPaused(paused) => {
                self.resuming |= self.paused && !paused;
                self.paused = paused;
            }
            Command::SetWatched(watched) => self.watched = watched,
            Command::SetAlerts(rules) => self.watch.set(rules),
            Command::Shutdown => unreachable!("handled by run"),
        }
    }

    fn add(&mut self, id: SubscriptionId, spec: CounterSpec) -> Result<(), String> {
        let key = spec.path.key();
        let duplicate = self.subscriptions.iter().any(|s| s.path.key() == key)
            || self.series.iter().any(|s| s.key == key);
        if duplicate {
            return Err("already being monitored".into());
        }
        let counter = self.query.add(&spec.path).map_err(|e| e.to_string())?;
        if !spec.path.is_wildcard() {
            self.push_series(id, spec.path.clone());
        }
        self.subscriptions.push(Subscription {
            id,
            path: spec.path,
            counter,
            excluded: spec.exclude.iter().map(|i| i.to_lowercase()).collect(),
            warned_limit: false,
        });
        Ok(())
    }

    fn push_series(&mut self, subscription: SubscriptionId, path: CounterPath) -> usize {
        self.next_series += 1;
        self.series.push(Series {
            id: SeriesId(self.next_series),
            subscription,
            key: path.key(),
            path,
            ring: Ring::new(self.capacity),
            updated: 0,
        });
        self.series.len() - 1
    }

    fn remove(&mut self, id: SeriesId) {
        let Some(index) = self.series.iter().position(|s| s.id == id) else {
            return;
        };
        let removed = self.series.remove(index);
        let owner = removed.subscription;
        let still_used = self.series.iter().any(|s| s.subscription == owner);
        let Some(index) = self.subscriptions.iter().position(|s| s.id == owner) else {
            return;
        };
        if still_used {
            let instance = removed.path.instance.unwrap_or_default();
            self.subscriptions[index]
                .excluded
                .insert(instance.to_lowercase());
        } else {
            let subscription = self.subscriptions.remove(index);
            self.query.remove(subscription.counter);
        }
    }

    fn tick(&mut self) {
        // A wall clock stepped backwards must not reorder the time axis.
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let t = wall.as_secs_f64().max(self.last_t + 0.001);
        self.last_t = t;

        if !self.query.is_empty() {
            let result = self.query.collect();
            self.report(result.err());
        }
        let priming = std::mem::take(&mut self.resuming);
        self.ticks += 1;
        if priming {
            // Rates computed now would average over the whole pause.
            self.series.iter_mut().for_each(|s| s.ring.push(t, None));
            self.sample_processes(t, false);
            return;
        }
        for index in 0..self.subscriptions.len() {
            if self.subscriptions[index].path.is_wildcard() {
                self.record_wildcard(index, t);
            } else {
                let subscription = &self.subscriptions[index];
                let value = self.query.value(subscription.counter);
                let id = subscription.id;
                if let Some(series) = self.series.iter_mut().find(|s| s.subscription == id) {
                    series.ring.push(t, value.as_ref().ok().copied().flatten());
                }
                self.report(value.err());
            }
        }
        self.check_alerts(t);
    }

    /// Runs the alert rules, and lists processes at once if any goes off.
    fn check_alerts(&mut self, t: f64) {
        let mut fired = Vec::new();
        for series in &self.series {
            let latest = series.ring.samples().back().filter(|s| s.t == t);
            if let Some(value) = latest.and_then(|s| s.value) {
                fired.extend(self.watch.check(series.id, &series.path, t, value));
            }
        }
        self.watch
            .retain(|id| self.series.iter().any(|s| s.id == id));
        self.sample_processes(t, !fired.is_empty());
        let recent = self.processes.last();
        for mut alert in fired {
            alert.process = recent.and_then(|p| p.top(alert.resource()).first().cloned());
            self.alerts.push(Arc::new(alert));
        }
        let oldest = self.oldest(t);
        let expired = self.alerts.partition_point(|a| a.t < oldest);
        let excess = self.alerts.len().saturating_sub(MAX_ALERTS);
        self.alerts.drain(..expired.max(excess));
    }

    /// The start of the window that ends at `t`.
    fn oldest(&self, t: f64) -> f64 {
        t - self.capacity as f64 * self.interval.as_secs_f64()
    }

    fn sample_processes(&mut self, t: f64, alerted: bool) {
        let gap = t - self.sampled_at;
        let due = match self.tracking {
            ProcessTracking::Off => false,
            ProcessTracking::EveryTick => true,
            ProcessTracking::OnDemand => {
                // Ticks are never exactly on time.
                let slack = self.interval.as_secs_f64() / 2.0;
                let anomalous =
                    |s: &Series| s.ring.samples().back().is_some_and(Sample::is_anomaly);
                // Usage needs two listings, so the first reading comes soon.
                let eager = self.watched || self.processes.is_empty();
                alerted
                    || gap + slack >= IDLE_PROCESS_GAP
                    || (eager && gap + slack >= WATCHED_PROCESS_GAP)
                    || (gap >= MIN_PROCESS_GAP && self.series.iter().any(anomalous))
            }
        };
        if due {
            self.sampled_at = t;
            self.processes.extend(self.sampler.sample(t).map(Arc::new));
        }
        let oldest = self.oldest(t);
        let expired = self.processes.partition_point(|p| p.t < oldest);
        let excess = self.processes.len().saturating_sub(self.capacity);
        self.processes.drain(..expired.max(excess));
    }

    /// Reports an error once rather than on every tick it persists.
    fn report(&mut self, error: Option<PdhError>) {
        if let Some(error) = error
            && self.last_error.as_ref() != Some(&error)
        {
            self.emit(CollectorEvent::Warning(error.to_string()));
            self.last_error = Some(error);
        }
    }

    fn record_wildcard(&mut self, index: usize, t: f64) {
        let id = self.subscriptions[index].id;
        let mut values = match self.query.values(self.subscriptions[index].counter) {
            Ok(values) => values,
            Err(error) => {
                self.report(Some(error));
                Vec::new()
            }
        };
        // If the series limit bites, keep the most active instances.
        values.sort_by(|a, b| {
            let rank = |v: Option<f64>| v.unwrap_or(f64::MIN);
            rank(b.1).total_cmp(&rank(a.1))
        });

        let mut count = self.series.iter().filter(|s| s.subscription == id).count();
        for (instance, value) in values {
            let known = |s: &Series| {
                s.subscription == id && s.path.instance.as_deref() == Some(instance.as_str())
            };
            let slot = match self.series.iter().position(known) {
                Some(slot) => slot,
                None => {
                    let path = self.subscriptions[index].path.with_instance(&instance);
                    let key = path.key();
                    if self.series.iter().any(|s| s.key == key) {
                        continue;
                    }
                    let subscription = &mut self.subscriptions[index];
                    if value.is_none() || subscription.excluded.contains(&instance.to_lowercase()) {
                        continue;
                    }
                    if count >= MAX_WILDCARD_SERIES {
                        if !std::mem::replace(&mut subscription.warned_limit, true) {
                            let message = format!(
                                "{} matches more than {MAX_WILDCARD_SERIES} instances; \
                                 showing the most active",
                                subscription.path
                            );
                            self.emit(CollectorEvent::Warning(message));
                        }
                        continue;
                    }
                    count += 1;
                    self.push_series(id, path)
                }
            };
            self.series[slot].ring.push(t, value);
            self.series[slot].updated = self.ticks;
        }
        for series in self.series.iter_mut().filter(|s| s.subscription == id) {
            if series.updated != self.ticks {
                series.ring.push(t, None);
            }
        }
        // Forget instances whose data has entirely scrolled out of the window.
        self.series
            .retain(|s| s.subscription != id || s.ring.has_values() || s.ring.samples().is_empty());
    }

    fn publish(&mut self) {
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        // Usually nobody holds the last snapshot, and copying the samples over
        // it takes microseconds, so a second set of buffers is not worth it.
        if let Some(snapshot) = Arc::get_mut(&mut shared) {
            self.fill(snapshot);
        } else {
            let mut next = Snapshot::default();
            self.fill(&mut next);
            *shared = Arc::new(next);
        }
        // Released before the next publish, which can then reuse it.
        let published = Arc::clone(&shared);
        drop(shared);
        (self.on_update)(&published);
    }

    /// Overwrites `snapshot`, reusing its buffers.
    fn fill(&self, snapshot: &mut Snapshot) {
        snapshot.ticks = self.ticks;
        snapshot.interval = self.interval;
        snapshot.capacity = self.capacity;
        snapshot.paused = self.paused;
        snapshot.processes.clone_from(&self.processes);
        snapshot.alerts.clone_from(&self.alerts);
        snapshot.series.truncate(self.series.len());
        for (i, series) in self.series.iter().enumerate() {
            if snapshot.series.get(i).is_none_or(|s| s.id != series.id) {
                snapshot.series.truncate(i);
                snapshot.series.push(SeriesSnapshot {
                    id: series.id,
                    subscription: series.subscription,
                    path: series.path.clone(),
                    samples: Vec::with_capacity(self.capacity),
                    stats: Stats::default(),
                    alerting: false,
                });
            }
            let slot = &mut snapshot.series[i];
            let (older, newer) = series.ring.samples().as_slices();
            slot.samples.clear();
            slot.samples.extend_from_slice(older);
            slot.samples.extend_from_slice(newer);
            slot.stats = Stats::compute(&slot.samples);
            slot.alerting = self.watch.is_active(series.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(
        collector: &Collector,
        what: &str,
        done: impl Fn(&Snapshot) -> bool,
    ) -> Arc<Snapshot> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let snapshot = collector.snapshot();
            if done(&snapshot) {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn fast(capacity: usize) -> Collector {
        let config = CollectorConfig {
            interval: MIN_INTERVAL,
            capacity,
            processes: ProcessTracking::EveryTick,
        };
        Collector::spawn(config, |_| ()).unwrap()
    }

    fn path(text: &str) -> CounterPath {
        text.parse().unwrap()
    }

    #[test]
    fn samples_counters_into_a_bounded_window() {
        let collector = fast(5);
        collector.add(path(r"\Processor(_Total)\% Processor Time"));
        collector.add(path(r"\Memory\Available MBytes"));
        collector.add(path(r"\memory\available mbytes"));
        collector.add(path(r"\Nope\Nada"));
        let snapshot = wait_for(&collector, "full windows", |s| {
            s.ticks > 9 && s.series.len() == 2 && s.series.iter().all(|s| s.samples.len() == 5)
        });
        assert!((1..=5).contains(&snapshot.processes.len()));
        let last = snapshot.series[0].samples.last().unwrap().t;
        assert_eq!(snapshot.processes.last().unwrap().t, last);
        let rejected = collector.events().try_iter().count();
        assert_eq!(rejected, 2, "duplicate and unknown counters");

        collector.remove(snapshot.series[0].id);
        wait_for(&collector, "removal", |s| s.series.len() == 1);
    }

    #[test]
    fn pause_stops_sampling_and_resume_leaves_a_gap() {
        let collector = fast(50);
        collector.add(path(r"\Processor(_Total)\% Processor Time"));
        wait_for(&collector, "data", |s| {
            s.series.iter().any(|s| s.samples.len() > 2)
        });
        collector.set_paused(true);
        let ticks = wait_for(&collector, "pause", |s| s.paused).ticks;
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(collector.snapshot().ticks, ticks);
        collector.set_paused(false);
        let resumed = wait_for(&collector, "resume", |s| s.ticks > ticks + 2);
        let samples = &resumed.series[0].samples;
        assert_eq!(samples.iter().filter(|s| s.value.is_none()).count(), 1);
        assert!(samples.last().unwrap().value.is_some());
    }

    #[test]
    fn first_reading_covers_a_whole_interval() {
        let collector = fast(20);
        wait_for(&collector, "an idle tick", |s| s.ticks > 0);
        let added = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        collector.add(path(r"\System\Context Switches/sec"));
        collector.add(path(r"\PhysicalDisk(*)\Disk Bytes/sec"));
        let snapshot = wait_for(&collector, "a sample", |s| {
            s.series.iter().any(|s| !s.samples.is_empty())
        });
        let first = snapshot.series[0].samples[0];
        assert!(first.value.is_some_and(|v| v > 0.0), "{first:?}");
        let baseline = first.t - added.as_secs_f64();
        assert!(baseline > 0.09, "only {baseline} s");
    }

    #[test]
    fn wildcard_expands_and_respects_exclusions() {
        let collector = fast(20);
        collector.add(CounterSpec {
            path: path(r"\Processor(*)\% Processor Time"),
            exclude: vec!["_total".into()],
        });
        let cores = wait_for(&collector, "instances", |s| s.series.len() > 1);
        let instance = |s: &SeriesSnapshot| s.path.instance.clone().unwrap();
        assert!(cores.series.iter().all(|s| instance(s) != "_Total"));
        let removed = &cores.series[0];
        collector.remove(removed.id);
        let ticks = cores.ticks;
        let after = wait_for(&collector, "later ticks", |s| s.ticks > ticks + 4);
        assert!(
            after
                .series
                .iter()
                .all(|s| instance(s) != instance(removed))
        );
    }

    #[test]
    fn lists_processes_only_when_there_is_a_reason() {
        let config = CollectorConfig {
            interval: MIN_INTERVAL,
            capacity: 300,
            processes: ProcessTracking::OnDemand,
        };
        let collector = Collector::spawn(config, |_| ()).unwrap();
        // Free memory could turn anomalous, which would also be a reason.
        collector.add(path(r"\Memory\Available MBytes"));
        let first = wait_for(&collector, "a reading", |s| !s.processes.is_empty());
        let idle = wait_for(&collector, "ticks", |s| s.ticks > first.ticks + 15);
        let calm = |s: &SeriesSnapshot| !s.samples.iter().any(Sample::is_anomaly);
        if idle.series.iter().all(calm) {
            assert_eq!(idle.processes.len(), 1, "nobody is looking");
        }
        collector.set_watched(true);
        let watched = wait_for(&collector, "more", |s| {
            s.processes.len() > idle.processes.len()
        });
        let t = watched.processes[idle.processes.len()].t;
        assert!(watched.series[0].samples.iter().any(|s| s.t == t));
    }

    #[test]
    fn an_alert_names_the_top_process() {
        let config = CollectorConfig {
            interval: MIN_INTERVAL,
            ..Default::default()
        };
        let collector = Collector::spawn(config, |_| ()).unwrap();
        collector.add(path(r"\Memory\Available MBytes"));
        // The first listing of processes only sets a baseline.
        wait_for(&collector, "a listing", |s| !s.processes.is_empty());
        collector.set_alerts(vec![AlertRule {
            counter: path(r"\Memory\Available MBytes"),
            condition: crate::alert::Condition::Above,
            threshold: 0.0,
            samples: 2,
        }]);
        let snapshot = wait_for(&collector, "an alert", |s| !s.alerts.is_empty());
        let alert = &snapshot.alerts[0];
        assert!(alert.process.as_ref().is_some_and(|p| p.pid > 0));
        assert!(snapshot.processes.iter().any(|p| p.t == alert.t));
        let later = wait_for(&collector, "ticks", |s| s.ticks > snapshot.ticks + 4);
        assert_eq!(later.alerts.len(), 1, "still the same occurrence");
        assert!(later.series[0].alerting);
    }

    #[test]
    fn a_held_snapshot_is_never_overwritten() {
        let collector = fast(50);
        collector.add(path(r"\Memory\Available MBytes"));
        let held = wait_for(&collector, "data", |s| {
            s.series.iter().any(|s| s.samples.len() > 1)
        });
        let count = held.series[0].samples.len();
        wait_for(&collector, "later ticks", |s| s.ticks > held.ticks + 4);
        assert_eq!(held.series[0].samples.len(), count);
    }
}
