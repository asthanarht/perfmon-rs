//! Command-line sampling without a window.

use std::{
    cell::Cell,
    error::Error,
    fs::{self, File},
    io::{BufWriter, Write},
    net::SocketAddr,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use crossbeam_channel::{bounded, never, select, tick, unbounded};
use perfmon_export::{CsvRecorder, Log, MetricsServer, StreamConfig, WebhookStreamer};
use perfmon_pdh::{
    CatalogLoader, Collector, CollectorConfig, CollectorEvent, CounterPath, ProcessTracking,
    SeriesId, Snapshot,
};

use crate::{
    alerting::{self, AlertActions, AlertWatch},
    collector_set::Run,
    format,
    profile::{AlertSettings, MAX_HISTORY, Profile},
};

/// How often to look whether someone asked a collector set to stop.
const STOP_CHECK: Duration = Duration::from_millis(500);

pub struct Options {
    pub profile: Profile,
    /// The collector set being recorded, to `output`.
    pub set: Option<Run>,
    pub duration: Option<Duration>,
    /// Bytes the output may grow to.
    pub max_size: Option<u64>,
    pub output: Option<PathBuf>,
    pub metrics: Option<SocketAddr>,
    pub stream: Option<StreamConfig>,
}

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run(options: Options) -> Result<()> {
    // Kept until the end, as it marks the set as being recorded.
    let result = sample(&options);
    if options.set.is_some()
        && let Some(path) = &options.output
        && fs::metadata(path).is_ok_and(|file| file.len() == 0)
    {
        let _ = fs::remove_file(path);
    }
    result
}

fn sample(options: &Options) -> Result<()> {
    let extension = options.output.as_ref().map(|path| {
        let extension = path.extension().unwrap_or_default();
        extension.to_string_lossy().to_lowercase()
    });
    let json = match extension.as_deref() {
        Some("json") => true,
        Some("csv") | None => false,
        Some(_) => return Err("--output must end in .csv or .json".into()),
    };
    let interval = Duration::from_millis(options.profile.interval_ms);
    let capacity = match options.duration {
        // A JSON log is written at the end, so it has to fit in memory.
        Some(duration) if json => {
            let samples = duration.as_secs_f64() / interval.as_secs_f64();
            (samples.ceil() as usize + 1).clamp(2, MAX_HISTORY)
        }
        None if json => MAX_HISTORY,
        _ => options.profile.history,
    };

    let (streamer, mut feed) = match &options.stream {
        Some(config) => {
            let target = config.resolve()?;
            if config.exposes_credentials() {
                eprintln!("Warning: anyone on the network can read credentials sent over http");
            }
            let (streamer, feed) = WebhookStreamer::start(target, || ())?;
            eprintln!("Streaming to {}", config.url);
            (Some(streamer), Some(feed))
        }
        None => (None, None),
    };

    let (ticks, updated) = bounded(1);
    let config = CollectorConfig {
        interval,
        capacity,
        processes: if json {
            ProcessTracking::EveryTick
        } else if streamer.is_some() || !options.profile.alerts.is_empty() {
            ProcessTracking::OnDemand
        } else {
            ProcessTracking::Off
        },
    };
    let actions = AlertActions::default();
    actions.set(options.profile.alerts.clone());
    let mut watch = AlertWatch::new(actions, |error| eprintln!("Warning: {error}"));
    let collector = Collector::spawn(config, move |snapshot| {
        let news = watch.check(snapshot);
        for alert in &news.alerts {
            let details = alerting::details(alert).replace('\n', ", ");
            let time = format::time(alert.t);
            eprintln!("{time} Alert: {}: {details}", alerting::title(alert));
        }
        if let Some(feed) = &mut feed {
            feed.push(snapshot, news.push);
        }
        let _ = ticks.try_send(());
    })?;
    let rules = options.profile.alerts.iter().map(AlertSettings::rule);
    collector.set_alerts(rules.collect());
    for counter in &options.profile.counters {
        collector.add(counter.spec());
    }

    // Open the output first so that a bad path fails before sampling starts.
    let output: Option<Box<dyn Write>> = match (&options.output, options.metrics) {
        (Some(path), _) if !json => Some(Box::new(BufWriter::new(File::create(path)?))),
        (Some(path), _) => {
            File::create(path)?;
            None
        }
        (None, None) if streamer.is_none() => Some(Box::new(std::io::stdout())),
        (None, _) => None,
    };
    let mut recorder = output.map(|out| Recorder::new(out, options.max_size));
    let mut memory = options.max_size.filter(|_| json).map(JsonLimit::new);
    let poll = match options.set {
        Some(_) => tick(STOP_CHECK),
        None => never(),
    };

    let _server = match options.metrics {
        Some(address) => {
            let server = MetricsServer::start(address, collector.reader())
                .map_err(|e| format!("could not serve metrics on {address}: {e}"))?;
            eprintln!("Serving metrics at http://{}/metrics", server.address());
            Some(server)
        }
        None => None,
    };

    let (stop, stopped) = unbounded();
    ctrlc::set_handler(move || {
        let _ = stop.send(());
    })?;
    // Registering counters can take a second, so the clock starts with the
    // first sample, or eventually regardless if no instance ever turns up.
    let launched = Instant::now();
    let mut expired = never();
    let mut remaining = options.duration;

    let mut failed = 0;
    let mut reported = None;
    loop {
        let mut done = select! {
            recv(updated) -> _ => false,
            recv(stopped) -> _ => true,
            recv(expired) -> _ => true,
            recv(poll) -> _ => {
                if !options.set.as_ref().is_some_and(Run::should_stop) {
                    continue;
                }
                true
            }
        };
        for event in collector.events().try_iter() {
            match event {
                CollectorEvent::AddFailed { path, reason, .. } => {
                    eprintln!("Skipped {path}: {reason}");
                    failed += 1;
                }
                CollectorEvent::Warning(message) => eprintln!("Warning: {message}"),
            }
        }
        if failed == options.profile.counters.len() {
            return Err("none of the counters could be added".into());
        }
        if let Some(status) = streamer.as_ref().map(WebhookStreamer::status) {
            let error = status.last_error.filter(|_| status.failing);
            match &error {
                Some(error) if reported != Some(error.clone()) => eprintln!("Push failed: {error}"),
                None if reported.is_some() => eprintln!("Push works again"),
                _ => {}
            }
            reported = error;
        }
        let snapshot = collector.snapshot();
        let sampled = snapshot.series.iter().any(|s| !s.samples.is_empty());
        if (sampled || launched.elapsed() > Duration::from_secs(10))
            && let Some(duration) = remaining.take()
        {
            expired = crossbeam_channel::after(duration);
        }
        if let Some(recorder) = &mut recorder
            && !recorder.record(&snapshot, done)?
        {
            return Ok(());
        }
        let full = recorder.as_ref().is_some_and(Recorder::is_full)
            || memory.as_mut().is_some_and(|m| m.is_reached(&snapshot));
        if full && !done {
            eprintln!("Stopped at the size limit");
            done = true;
        }
        if done {
            break;
        }
    }
    if let Some(status) = streamer.map(WebhookStreamer::finish) {
        let (sent, dropped) = (status.sent_batches, status.dropped_batches);
        eprintln!("Batches delivered: {sent}, dropped: {dropped}");
    }
    if json && let Some(path) = &options.output {
        Log::from_snapshot(&collector.snapshot()).save(path)?;
    }
    if let Some(path) = &options.output {
        eprintln!("Saved {}", path.display());
    }
    Ok(())
}

/// Counts the bytes that pass through.
struct Counted {
    out: Box<dyn Write>,
    written: Rc<Cell<u64>>,
}

impl Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.out.write(bytes)?;
        self.written.set(self.written.get() + count as u64);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Tells when a JSON log, which is written at the end, would be too large.
/// Measuring it takes a while, so that is done ever more often as it fills up.
struct JsonLimit {
    limit: u64,
    /// The number of samples at which to measure again.
    next: u64,
}

impl JsonLimit {
    fn new(limit: u64) -> Self {
        Self { limit, next: 1 }
    }

    fn is_reached(&mut self, snapshot: &Snapshot) -> bool {
        let count = snapshot.series.iter().map(|s| s.samples.len()).max();
        let count = count.unwrap_or(0) as u64;
        if count < self.next {
            return false;
        }
        let size = Log::from_snapshot(snapshot).json_size();
        let room = self.limit.saturating_sub(size) / (size / count).max(1);
        self.next = count + (room / 2).max(1);
        room < 2
    }
}

/// Appends new samples to a CSV whose columns are fixed at the first row.
struct Recorder {
    out: Option<Counted>,
    csv: Option<CsvRecorder<Counted>>,
    columns: Vec<SeriesId>,
    last: f64,
    written: Rc<Cell<u64>>,
    longest_row: u64,
    limit: Option<u64>,
}

impl Recorder {
    fn new(out: Box<dyn Write>, limit: Option<u64>) -> Self {
        let written = Rc::new(Cell::new(0));
        let counted = Counted {
            out,
            written: Rc::clone(&written),
        };
        Self {
            out: Some(counted),
            csv: None,
            columns: Vec::new(),
            last: 0.0,
            written,
            longest_row: 0,
            limit,
        }
    }

    /// Whether another row might exceed the limit.
    fn is_full(&self) -> bool {
        let next = self.written.get() + self.longest_row;
        self.limit.is_some_and(|limit| next > limit)
    }

    /// Returns false once the reader of a pipe has gone away.
    fn record(&mut self, snapshot: &Snapshot, finishing: bool) -> Result<bool> {
        match self.try_record(snapshot, finishing) {
            Err(error) if is_broken_pipe(&*error) => Ok(false),
            result => result.map(|()| true),
        }
    }

    fn try_record(&mut self, snapshot: &Snapshot, finishing: bool) -> Result<()> {
        let mut times: Vec<f64> = snapshot
            .series
            .iter()
            .flat_map(|s| s.samples.iter().rev().map(|s| s.t))
            .filter(|&t| t > self.last)
            .collect();
        times.sort_by(f64::total_cmp);
        times.dedup();
        for t in times {
            if self.is_full() {
                break;
            }
            let values = |id: &SeriesId| {
                let series = snapshot.series.iter().find(|s| s.id == *id)?;
                let index = series.samples.binary_search_by(|s| s.t.total_cmp(&t));
                series.samples[index.ok()?].value
            };
            if self.csv.is_none() {
                // Wildcard instances of rates only appear with the second
                // sample. Rows held back until then are not lost.
                let ready = snapshot.series.iter().any(|s| s.samples.len() > 1);
                if !ready && !finishing {
                    return Ok(());
                }
                self.columns = snapshot.series.iter().map(|s| s.id).collect();
                let paths: Vec<CounterPath> =
                    snapshot.series.iter().map(|s| s.path.clone()).collect();
                let out = self.out.take().expect("used once, for the header");
                self.csv = Some(CsvRecorder::new(out, t, &paths)?);
            }
            if let Some(csv) = &mut self.csv {
                csv.flush()?;
                let before = self.written.get();
                csv.write_row(t, self.columns.iter().map(values))?;
                csv.flush()?;
                self.longest_row = self.longest_row.max(self.written.get() - before);
            }
            self.last = t;
        }
        Ok(())
    }
}

fn is_broken_pipe(error: &(dyn Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::WriteZero
            );
        }
        current = error.source();
    }
    false
}

/// Prints every counter path whose text contains all words of `filter`.
pub fn list(filter: &str) -> Result<()> {
    let (updates, updated) = unbounded();
    let loader = CatalogLoader::spawn(move || {
        let _ = updates.send(());
    });
    let catalog = loop {
        updated.recv()?;
        let catalog = loader.get();
        if let Some(error) = &catalog.error {
            return Err(error.clone().into());
        }
        if !catalog.loading {
            break catalog;
        }
    };
    let filter = filter.to_lowercase();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for object in &catalog.objects {
        for counter in &object.counters {
            let instance = object.multi_instance.then_some("*");
            let path = CounterPath::new(&object.name, instance, &counter.name).to_string();
            let lower = path.to_lowercase();
            if filter.split_whitespace().all(|word| lower.contains(word))
                && writeln!(out, "{path}").is_err()
            {
                return Ok(());
            }
        }
    }
    let _ = out.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use perfmon_pdh::{Sample, SeriesSnapshot, Stats, SubscriptionId};

    use super::*;

    fn snapshot(count: u32) -> Snapshot {
        let samples = (1..=count).map(|i| Sample {
            t: f64::from(i),
            value: Some(f64::from(i)),
            z: None,
        });
        let mut snapshot = Snapshot::default();
        snapshot.series.push(SeriesSnapshot {
            id: SeriesId(1),
            subscription: SubscriptionId(1),
            path: r"\Memory\Pages/sec".parse().unwrap(),
            samples: samples.collect(),
            stats: Stats::default(),
            alerting: false,
        });
        snapshot
    }

    #[test]
    fn stops_a_csv_before_the_limit() {
        #[derive(Clone, Default)]
        struct Shared(Rc<std::cell::RefCell<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Shared::default();
        let mut recorder = Recorder::new(Box::new(out.clone()), Some(1000));
        for count in 2..100 {
            recorder.record(&snapshot(count), false).unwrap();
        }
        assert!(recorder.is_full());
        let size = out.0.borrow().len();
        assert!((900..=1000).contains(&size), "{size}");
        assert!(out.0.borrow().ends_with(b"\n"));
    }

    #[test]
    fn stops_a_json_log_before_the_limit() {
        let mut limit = JsonLimit::new(2000);
        let count = (1..500).find(|n| limit.is_reached(&snapshot(*n))).unwrap();
        let size = Log::from_snapshot(&snapshot(count)).json_size();
        assert!((1600..=2000).contains(&size), "{size}");
    }
}
