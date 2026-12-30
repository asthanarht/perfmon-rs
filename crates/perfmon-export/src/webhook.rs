//! Pushes samples to a URL as JSON, in batches, from a thread of its own.
//!
//! A [`Feed`] takes samples on the collector's thread and never waits. The
//! streamer always empties the feed's queue, even while the endpoint is slow
//! or down, and forgets the oldest batches once too many samples are waiting.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    error::Error as _,
    io,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread::JoinHandle,
    time::Duration,
};

use chrono::{DateTime, SecondsFormat, Utc};
use perfmon_pdh::{Alert, Condition, ProcessTick, ProcessUsage, SeriesId, Snapshot};
use reqwest::{
    Client, Request, Response, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue},
    redirect,
};
use serde::{Serialize, Serializer};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot},
    time::{Instant, MissedTickBehavior},
};

use crate::auth::{AuthProvider, IMDS, Token, TokenSource, header};

pub const MIN_PUSH_INTERVAL: Duration = Duration::from_millis(100);
pub const MAX_PUSH_INTERVAL: Duration = Duration::from_secs(60);
/// Collections that may wait for delivery.
const CAPACITY: usize = 512;
/// Keeps requests to a reasonable size when flushes are rare.
const MAX_BATCH: usize = 128;
const ATTEMPTS: u32 = 5;
const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long stopping may take to deliver what is left.
const FAREWELL: Duration = Duration::from_secs(2);
const MAX_REPLY: usize = 4096;
/// Only these may be used in a profile, which could come from anyone and must
/// not be able to send off other secrets.
pub(crate) const VARIABLE_PREFIX: &str = "PERFMON_";

/// Where to send samples. URL and header values may refer to environment
/// variables as in `Bearer ${PERFMON_WEBHOOK_TOKEN}`.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamConfig {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Time between batches.
    pub interval: Duration,
    /// Send only counters that are anomalous, while they are.
    pub anomalies_only: bool,
    pub auth: AuthProvider,
    /// Whether the user agreed to send credentials unencrypted.
    pub allow_insecure_http: bool,
}

impl StreamConfig {
    /// Whether anyone on the network could read headers, tokens or secrets.
    pub fn exposes_credentials(&self) -> bool {
        Url::parse(self.url.trim()).is_ok_and(|url| self.exposes_credentials_to(&url))
    }

    fn exposes_credentials_to(&self, url: &Url) -> bool {
        let exposed = |url: &Url| url.scheme() == "http" && !is_local(url);
        let secretive =
            self.auth != AuthProvider::None || !self.headers.is_empty() || self.url.contains("${");
        let token_url = self.auth.token_url();
        secretive && exposed(url)
            || token_url.is_some_and(|t| Url::parse(t.trim()).is_ok_and(|t| exposed(&t)))
    }

    /// Fills in environment variables and checks that the result is usable.
    /// Errors never contain the value of a variable or header.
    pub fn resolve(&self) -> Result<StreamTarget, String> {
        self.resolve_with(|name| std::env::var(name).ok(), IMDS)
    }

    pub(crate) fn resolve_with(
        &self,
        variable: impl Fn(&str) -> Option<String>,
        imds: &str,
    ) -> Result<StreamTarget, String> {
        let url = expand(self.url.trim(), &variable)?;
        if url.is_empty() {
            return Err("Enter a URL to send samples to.".into());
        }
        let url = Url::parse(&url).map_err(|e| format!("The URL is not valid: {e}."))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err("The URL must start with http:// or https://.".into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("Use an Authorization header instead of a password in the URL.".into());
        }
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        for (name, value) in &self.headers {
            let (name, value) = header(name, &expand(value, &variable)?)?;
            headers.insert(name, value);
        }
        let tokens = self.auth.resolve(&mut headers, &variable, imds)?;
        if self.exposes_credentials_to(&url) && !self.allow_insecure_http {
            return Err(
                "Anyone on the network could read the credentials, because they would be sent \
                 over http. Use https, or allow this explicitly."
                    .into(),
            );
        }
        Ok(StreamTarget {
            url,
            headers,
            tokens,
            interval: self.interval.clamp(MIN_PUSH_INTERVAL, MAX_PUSH_INTERVAL),
            anomalies_only: self.anomalies_only,
        })
    }
}

/// Splits `text` into literal parts and the names inside `${…}`.
fn parts(text: &str) -> Vec<(&str, Option<&str>)> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${")
        && let Some(length) = rest[start..].find('}')
    {
        parts.push((&rest[..start], Some(&rest[start + 2..start + length])));
        rest = &rest[start + length + 1..];
    }
    parts.push((rest, None));
    parts
}

fn expand(text: &str, variable: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    for (literal, name) in parts(text) {
        out.push_str(literal);
        let Some(name) = name else { continue };
        if !name.starts_with(VARIABLE_PREFIX) {
            return Err(format!(
                "${{{name}}} cannot be used: only variables starting with {VARIABLE_PREFIX} can."
            ));
        }
        let value = variable(name);
        out.push_str(&value.ok_or_else(|| format!("The variable {name} is not set."))?);
    }
    Ok(out)
}

/// Whether a header value is safe to write to a shared file: nothing but
/// variables and a scheme such as `Bearer`.
pub fn is_shareable(value: &str) -> bool {
    let parts = parts(value);
    let literal: String = parts.iter().map(|p| p.0).collect();
    let literal = literal.trim().to_lowercase();
    parts.iter().any(|p| p.1.is_some())
        && ["", "bearer", "basic", "token", "apikey", "splunk"].contains(&literal.as_str())
}

/// A checked [`StreamConfig`], with its secrets filled in.
#[derive(Clone, Debug)]
pub struct StreamTarget {
    url: Url,
    headers: HeaderMap,
    /// Where the Authorization header comes from, unless it is a fixed one.
    tokens: Option<Arc<TokenSource>>,
    interval: Duration,
    anomalies_only: bool,
}

pub(crate) fn is_local(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        let host = host.trim_matches(['[', ']']);
        host == "localhost"
            || host
                .parse()
                .is_ok_and(|ip: std::net::IpAddr| ip.is_loopback())
    })
}

/// A client that connects directly or as the system is set up to.
pub(crate) fn client(direct: bool) -> Result<Client, String> {
    let mut builder = Client::builder()
        .timeout(TIMEOUT)
        // Following one could hand the headers to another server.
        .redirect(redirect::Policy::none())
        .user_agent(concat!("perfmon-rs/", env!("CARGO_PKG_VERSION")));
    if direct {
        builder = builder.no_proxy();
    }
    builder.build().map_err(describe)
}

impl StreamTarget {
    fn client(&self) -> Result<Client, String> {
        client(is_local(&self.url))
    }

    fn request(&self, client: &Client, batch: &Batch<'_>) -> Result<Request, String> {
        let body = serde_json::to_vec(batch).map_err(|e| e.to_string())?;
        let request = client.post(self.url.clone());
        let request = request.headers(self.headers.clone()).body(body);
        request.build().map_err(describe)
    }
}

// What is sent

struct Reading {
    path: Arc<str>,
    value: Option<f64>,
    z: Option<f64>,
}

struct Tick {
    t: f64,
    interval: Duration,
    readings: Vec<Reading>,
    alerts: Vec<Arc<Alert>>,
    /// Present only when a reading is anomalous or an alert went off.
    processes: Option<Arc<ProcessTick>>,
}

#[derive(Serialize)]
struct Batch<'a> {
    host: &'a str,
    timestamp_utc: String,
    /// Tells repeated deliveries apart from new ones.
    sequence: u64,
    interval_ms: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    test: bool,
    samples: Vec<SampleBody<'a>>,
}

#[derive(Serialize)]
struct SampleBody<'a> {
    timestamp_utc: String,
    #[serde(serialize_with = "as_map")]
    counters: &'a [Reading],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    anomalies: Vec<Anomaly<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    alerts: Vec<AlertBody<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_processes: Option<TopProcesses<'a>>,
}

#[derive(Serialize)]
struct AlertBody<'a> {
    counter: String,
    value: f64,
    condition: Condition,
    threshold: f64,
    samples: u32,
    process: Option<&'a ProcessUsage>,
}

impl<'a> AlertBody<'a> {
    fn new(alert: &'a Alert) -> Self {
        Self {
            counter: alert.path.to_string(),
            value: alert.value,
            condition: alert.rule.condition,
            threshold: alert.rule.threshold,
            samples: alert.rule.samples,
            process: alert.process.as_ref(),
        }
    }
}

#[derive(Serialize)]
struct Anomaly<'a> {
    counter: &'a str,
    value: Option<f64>,
    z_score: f64,
}

#[derive(Serialize)]
struct TopProcesses<'a> {
    timestamp_utc: String,
    cpu: &'a [ProcessUsage],
    memory: &'a [ProcessUsage],
    io: &'a [ProcessUsage],
}

fn as_map<S: Serializer>(readings: &[Reading], serializer: S) -> Result<S::Ok, S::Error> {
    let known = readings.iter().filter(|r| r.value.is_some());
    serializer.collect_map(known.map(|r| (&*r.path, r.value)))
}

fn utc(t: f64) -> String {
    DateTime::from_timestamp_micros((t * 1e6) as i64)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn host() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".into())
}

impl<'a> Batch<'a> {
    fn new(host: &'a str, sequence: u64, ticks: &'a [Tick]) -> Self {
        let interval = ticks.last().map_or(Duration::ZERO, |t| t.interval);
        Self {
            host,
            timestamp_utc: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            sequence,
            interval_ms: interval.as_millis() as u64,
            test: false,
            samples: ticks.iter().map(SampleBody::new).collect(),
        }
    }
}

impl<'a> SampleBody<'a> {
    fn new(tick: &'a Tick) -> Self {
        let anomaly = |r: &'a Reading| {
            Some(Anomaly {
                counter: &r.path,
                value: r.value,
                z_score: r.z?,
            })
        };
        Self {
            timestamp_utc: utc(tick.t),
            counters: &tick.readings,
            anomalies: tick.readings.iter().filter_map(anomaly).collect(),
            alerts: tick.alerts.iter().map(|a| AlertBody::new(a)).collect(),
            top_processes: tick.processes.as_ref().map(|p| TopProcesses {
                timestamp_utc: utc(p.t),
                cpu: &p.top_cpu,
                memory: &p.top_memory,
                io: &p.top_io,
            }),
        }
    }
}

/// Hands samples to a [`WebhookStreamer`].
pub struct Feed {
    sender: mpsc::Sender<Tick>,
    state: Arc<State>,
    anomalies_only: bool,
    ticks: u64,
    paths: HashMap<SeriesId, Arc<str>>,
}

impl Feed {
    /// Queues the latest sample of every counter, once per collection.
    /// `alerts` are ones that just went off, and are sent without delay.
    pub fn push(&mut self, snapshot: &Snapshot, alerts: Vec<Arc<Alert>>) {
        if std::mem::replace(&mut self.ticks, snapshot.ticks) == snapshot.ticks {
            return;
        }
        let mut readings = Vec::with_capacity(snapshot.series.len());
        let mut newest = 0.0f64;
        let mut anomalous = false;
        for series in &snapshot.series {
            let Some(sample) = series.samples.last().filter(|s| s.value.is_some()) else {
                continue;
            };
            if self.anomalies_only && !sample.is_anomaly() {
                continue;
            }
            anomalous |= sample.is_anomaly();
            newest = newest.max(sample.t);
            let path = self.paths.entry(series.id);
            readings.push(Reading {
                path: Arc::clone(path.or_insert_with(|| series.path.to_string().into())),
                value: sample.value,
                z: sample.z.filter(|_| sample.is_anomaly()),
            });
        }
        if self.paths.len() > snapshot.series.len() {
            let current: HashSet<_> = snapshot.series.iter().map(|s| s.id).collect();
            self.paths.retain(|id, _| current.contains(id));
        }
        if readings.is_empty() && alerts.is_empty() {
            return;
        }
        let explained = anomalous || !alerts.is_empty();
        let processes = snapshot.processes.last().filter(|_| explained);
        let tick = Tick {
            t: alerts.iter().map(|a| a.t).fold(newest, f64::max),
            interval: snapshot.interval,
            readings,
            alerts,
            processes: processes.cloned(),
        };
        // The streamer empties the queue all the time, so it can only be full
        // if that thread got no processor time for hundreds of collections.
        if let Err(mpsc::error::TrySendError::Full(_)) = self.sender.try_send(tick) {
            self.state.update(|s| s.dropped_batches += 1);
        }
    }
}

// Delivery

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamStatus {
    pub last_status_code: Option<u16>,
    pub sent_batches: u64,
    pub dropped_batches: u64,
    /// Kept after a recovery; see `failing`.
    pub last_error: Option<String>,
    /// Whether the latest attempt failed.
    pub failing: bool,
}

struct State {
    status: Mutex<StreamStatus>,
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl State {
    fn get(&self) -> MutexGuard<'_, StreamStatus> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reports the change unless only the number of sent batches went up.
    fn update(&self, change: impl FnOnce(&mut StreamStatus)) {
        let mut status = self.get();
        let mut before = status.clone();
        change(&mut status);
        before.sent_batches = status.sent_batches;
        let notable = before != *status;
        drop(status);
        if notable {
            (self.on_change)();
        }
    }
}

pub(crate) struct Failure {
    pub status: Option<u16>,
    pub text: String,
    /// Whether the same request could succeed later.
    pub temporary: bool,
}

/// What an endpoint answered to a test.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub reason: &'static str,
    /// The beginning of the response.
    pub body: String,
    /// How long the access token that was sent stays valid.
    pub token_lifetime: Option<Duration>,
}

impl Reply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

pub(crate) fn describe(error: reqwest::Error) -> String {
    if error.is_timeout() {
        return format!("No answer within {} seconds.", TIMEOUT.as_secs());
    }
    let connecting = error.is_connect();
    // The URL may contain a secret.
    let error = error.without_url();
    // The innermost error is the one that says what happened.
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text = inner.to_string();
        source = inner.source();
    }
    if connecting {
        format!("Could not connect: {text}")
    } else {
        text
    }
}

pub(crate) async fn beginning(mut response: Response, limit: usize) -> String {
    let mut body = Vec::new();
    while body.len() < limit
        && let Ok(Some(chunk)) = response.chunk().await
    {
        body.extend_from_slice(&chunk);
    }
    body.truncate(limit);
    String::from_utf8_lossy(&body).trim().to_owned()
}

async fn send(
    client: Client,
    request: Request,
    tokens: Option<Arc<TokenSource>>,
) -> Result<Reply, Failure> {
    let Some(tokens) = tokens else {
        return send_once(&client, request, None).await;
    };
    let copy = request.try_clone().expect("the body is in memory");
    let token = tokens.token().await?;
    let reply = send_once(&client, request, Some(&token)).await?;
    if reply.status != 401 {
        return Ok(reply);
    }
    tokens.forget().await;
    if token.fresh {
        return Ok(reply);
    }
    // It was accepted before, so it may have been revoked since.
    let token = tokens.token().await?;
    send_once(&client, copy, Some(&token)).await
}

async fn send_once(
    client: &Client,
    mut request: Request,
    token: Option<&Token>,
) -> Result<Reply, Failure> {
    if let Some(token) = token {
        let value = token.value.clone();
        request.headers_mut().insert(AUTHORIZATION, value);
    }
    let response = client.execute(request).await.map_err(|e| Failure {
        status: None,
        text: describe(e),
        temporary: true,
    })?;
    let status = response.status();
    Ok(Reply {
        status: status.as_u16(),
        reason: status.canonical_reason().unwrap_or_default(),
        body: beginning(response, MAX_REPLY).await,
        token_lifetime: token.map(Token::lifetime),
    })
}

async fn deliver(
    client: Client,
    request: Request,
    tokens: Option<Arc<TokenSource>>,
    delay: Duration,
) -> Result<u16, Failure> {
    tokio::time::sleep(delay).await;
    let reply = send(client, request, tokens).await?;
    if reply.is_success() {
        return Ok(reply.status);
    }
    let mut text = format!("HTTP {} {}", reply.status, reply.reason);
    if let Some(line) = reply.body.lines().next() {
        text.push_str(": ");
        text.extend(line.chars().take(200));
    }
    Err(Failure {
        status: Some(reply.status),
        text,
        temporary: matches!(reply.status, 408 | 429 | 500..),
    })
}

fn runtime() -> io::Result<Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

/// Sends a sample batch marked as a test, and waits for the answer.
pub fn test_endpoint(target: &StreamTarget) -> Result<Reply, String> {
    let host = host();
    let tick = Tick {
        t: Utc::now().timestamp_micros() as f64 / 1e6,
        interval: Duration::from_secs(1),
        readings: vec![Reading {
            path: r"\Processor(_Total)\% Processor Time".into(),
            value: Some(12.5),
            z: None,
        }],
        alerts: Vec::new(),
        processes: None,
    };
    let mut batch = Batch::new(&host, 0, std::slice::from_ref(&tick));
    batch.test = true;
    let client = target.client()?;
    let request = target.request(&client, &batch)?;
    let runtime = runtime().map_err(|e| e.to_string())?;
    let reply = runtime.block_on(send(client, request, target.tokens.clone()));
    // A name lookup cannot be cancelled and need not be waited for.
    runtime.shutdown_background();
    reply.map_err(|failure| failure.text)
}

/// Delivers what its [`Feed`] is given until dropped, which blocks for up to
/// two seconds while the last batch is sent.
pub struct WebhookStreamer {
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
    state: Arc<State>,
}

impl WebhookStreamer {
    /// `on_change` runs on the streamer's thread when the status changes in
    /// any way but another batch having been sent.
    pub fn start(
        target: StreamTarget,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Self, Feed), String> {
        Self::start_with(target, FIRST_BACKOFF, on_change)
    }

    fn start_with(
        target: StreamTarget,
        backoff: Duration,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Self, Feed), String> {
        let (sender, receiver) = mpsc::channel(CAPACITY);
        let (stop, stopped) = oneshot::channel();
        let state = Arc::new(State {
            status: Mutex::default(),
            on_change: Box::new(on_change),
        });
        let feed = Feed {
            sender,
            state: Arc::clone(&state),
            anomalies_only: target.anomalies_only,
            ticks: 0,
            paths: HashMap::new(),
        };
        let courier = Courier {
            client: target.client()?,
            target,
            host: host(),
            state: Arc::clone(&state),
            pending: Vec::new(),
            queue: VecDeque::new(),
            sequence: 0,
            backoff,
            failures: 0,
        };
        let runtime = runtime().map_err(|e| e.to_string())?;
        let worker = std::thread::Builder::new()
            .name("perfmon-webhook".into())
            .spawn(move || {
                runtime.block_on(courier.run(receiver, stopped));
                runtime.shutdown_background();
            })
            .map_err(|e| e.to_string())?;
        let streamer = Self {
            stop: Some(stop),
            worker: Some(worker),
            state,
        };
        Ok((streamer, feed))
    }

    pub fn status(&self) -> StreamStatus {
        self.state.get().clone()
    }

    /// Stops like dropping does, and returns the final status.
    pub fn finish(mut self) -> StreamStatus {
        self.join();
        self.status()
    }

    fn join(&mut self) {
        self.stop = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for WebhookStreamer {
    fn drop(&mut self) {
        self.join();
    }
}

struct Sending {
    request: Request,
    attempts: u32,
    result: Pin<Box<dyn Future<Output = Result<u16, Failure>> + Send>>,
}

struct Courier {
    client: Client,
    target: StreamTarget,
    host: String,
    state: Arc<State>,
    pending: Vec<Tick>,
    queue: VecDeque<Vec<Tick>>,
    sequence: u64,
    backoff: Duration,
    /// Temporary failures since the last success, across batches.
    failures: u32,
}

impl Courier {
    async fn run(mut self, mut samples: mpsc::Receiver<Tick>, mut stop: oneshot::Receiver<()>) {
        let interval = self.target.interval;
        let mut flush = tokio::time::interval_at(Instant::now() + interval, interval);
        flush.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut sending: Option<Sending> = None;
        loop {
            tokio::select! {
                // Resolves when the streamer lets go of the other end.
                _ = &mut stop => break,
                Some(tick) = samples.recv() => {
                    let urgent = !tick.alerts.is_empty();
                    self.pending.push(tick);
                    if urgent || self.pending.len() >= MAX_BATCH {
                        self.seal();
                    }
                }
                _ = flush.tick() => self.seal(),
                result = async { sending.as_mut().expect("checked").result.as_mut().await },
                    if sending.is_some() =>
                {
                    let last = sending.take().expect("checked");
                    sending = self.settle(last, result);
                }
            }
            if sending.is_none() {
                sending = self.next();
            }
        }
        while let Ok(tick) = samples.try_recv() {
            self.pending.push(tick);
        }
        self.seal();
        // An endpoint that is down will not be back within two seconds.
        if self.failures == 0 {
            sending = sending.or_else(|| self.next());
            let _ = tokio::time::timeout(FAREWELL, async {
                while let Some(last) = &mut sending {
                    let result = last.result.as_mut().await;
                    if result.is_err() {
                        break;
                    }
                    let last = sending.take().expect("checked");
                    self.settle(last, result);
                    sending = self.next();
                }
            })
            .await;
        }
        let left = self.queue.len() + usize::from(sending.is_some());
        self.state.update(|s| s.dropped_batches += left as u64);
    }

    /// Closes the current batch, making room for it if necessary.
    fn seal(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.queue.push_back(std::mem::take(&mut self.pending));
        while self.queue.iter().map(Vec::len).sum::<usize>() > CAPACITY {
            self.queue.pop_front();
            self.state.update(|s| s.dropped_batches += 1);
        }
    }

    fn next(&mut self) -> Option<Sending> {
        let ticks = self.queue.pop_front()?;
        self.sequence += 1;
        let batch = Batch::new(&self.host, self.sequence, &ticks);
        match self.target.request(&self.client, &batch) {
            Ok(request) => Some(self.attempt(request, 1)),
            Err(text) => {
                self.state.update(|s| {
                    s.failing = true;
                    s.dropped_batches += 1;
                    s.last_error = Some(text);
                });
                None
            }
        }
    }

    fn attempt(&self, request: Request, attempts: u32) -> Sending {
        let delay = match self.failures {
            0 => Duration::ZERO,
            n => (self.backoff * 2u32.pow((n - 1).min(10))).min(MAX_BACKOFF),
        };
        let copy = request.try_clone().expect("the body is in memory");
        Sending {
            request,
            attempts,
            result: Box::pin(deliver(
                self.client.clone(),
                copy,
                self.target.tokens.clone(),
                delay,
            )),
        }
    }

    /// Records a result, and returns another attempt if it is worth one.
    fn settle(&mut self, last: Sending, result: Result<u16, Failure>) -> Option<Sending> {
        let failure = match result {
            Ok(code) => {
                self.failures = 0;
                self.state.update(|s| {
                    s.last_status_code = Some(code);
                    s.sent_batches += 1;
                    s.failing = false;
                });
                return None;
            }
            Err(failure) => failure,
        };
        let again = failure.temporary && last.attempts < ATTEMPTS;
        self.failures = if failure.temporary {
            self.failures + 1
        } else {
            0
        };
        self.state.update(|s| {
            s.last_status_code = failure.status;
            s.last_error = Some(failure.text);
            s.failing = true;
            s.dropped_batches += u64::from(!again);
        });
        again.then(|| self.attempt(last.request, last.attempts + 1))
    }
}

#[cfg(test)]
mod tests {
    use perfmon_pdh::{AlertRule, Sample, SeriesSnapshot, Stats, SubscriptionId};
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    use super::*;

    const CPU: &str = r"\Processor(_Total)\% Processor Time";

    fn config(url: &str) -> StreamConfig {
        StreamConfig {
            url: url.into(),
            headers: Vec::new(),
            interval: MIN_PUSH_INTERVAL,
            anomalies_only: false,
            auth: AuthProvider::None,
            allow_insecure_http: false,
        }
    }

    /// One collection, 1000 seconds after the epoch plus `ticks`.
    fn snapshot(ticks: u64, values: &[(&str, f64, Option<f64>)]) -> Snapshot {
        let t = 1000.0 + ticks as f64;
        let series = |(i, &(path, value, z)): (usize, &(&str, f64, Option<f64>))| SeriesSnapshot {
            id: SeriesId(i as u64),
            subscription: SubscriptionId(i as u64),
            path: path.parse().unwrap(),
            samples: vec![Sample {
                t,
                value: Some(value),
                z,
            }],
            stats: Stats::default(),
            alerting: false,
        };
        let usage = ProcessUsage {
            pid: 42,
            name: "busy.exe".into(),
            cpu_percent: 90.0,
            working_set_bytes: 1,
            io_bytes_per_sec: 0.0,
        };
        Snapshot {
            ticks,
            interval: Duration::from_secs(1),
            series: values.iter().enumerate().map(series).collect(),
            processes: vec![Arc::new(ProcessTick {
                t,
                top_cpu: vec![usage],
                ..Default::default()
            })],
            ..Default::default()
        }
    }

    async fn server(responses: &[(u16, u64)]) -> MockServer {
        let server = MockServer::start().await;
        for &(status, times) in responses {
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status).set_body_string("noted\nmore"))
                .up_to_n_times(times)
                .mount(&server)
                .await;
        }
        server
    }

    fn start(config: &StreamConfig) -> (WebhookStreamer, Feed) {
        let target = config.resolve().unwrap();
        WebhookStreamer::start_with(target, Duration::from_millis(20), || ()).unwrap()
    }

    async fn until(streamer: &WebhookStreamer, done: impl Fn(&StreamStatus) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&streamer.status()) {
            assert!(Instant::now() < deadline, "{:?}", streamer.status());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn bodies(server: &MockServer) -> Vec<Value> {
        let requests = server.received_requests().await.unwrap();
        requests.iter().map(|r| r.body_json().unwrap()).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_batches_with_headers_and_processes() {
        let server = server(&[(202, 100)]).await;
        let mut config = config(&server.uri());
        config.interval = Duration::from_secs(60);
        config.headers = vec![("Authorization".into(), "Bearer abc".into())];
        let (streamer, mut feed) = start(&config);
        feed.push(&snapshot(1, &[(CPU, 5.0, Some(0.1))]), Vec::new());
        // The collector also publishes when nothing new was collected.
        feed.push(&snapshot(1, &[(CPU, 5.0, Some(0.1))]), Vec::new());
        feed.push(&snapshot(2, &[(CPU, 95.0, Some(8.0))]), Vec::new());
        // Stopping delivers what is left.
        drop(streamer);

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].headers["authorization"], "Bearer abc");
        assert_eq!(requests[0].headers["content-type"], "application/json");
        let mut body: Value = requests[0].body_json().unwrap();
        assert!(body["host"].is_string() && body["timestamp_utc"].is_string());
        assert_eq!(
            body["samples"].take(),
            json!([
                { "timestamp_utc": "1970-01-01T00:16:41.000Z", "counters": { CPU: 5.0 } },
                {
                    "timestamp_utc": "1970-01-01T00:16:42.000Z",
                    "counters": { CPU: 95.0 },
                    "anomalies": [{ "counter": CPU, "value": 95.0, "z_score": 8.0 }],
                    "top_processes": {
                        "timestamp_utc": "1970-01-01T00:16:42.000Z",
                        "cpu": [{
                            "pid": 42,
                            "name": "busy.exe",
                            "cpu_percent": 90.0,
                            "working_set_bytes": 1,
                            "io_bytes_per_sec": 0.0
                        }],
                        "memory": [],
                        "io": []
                    }
                }
            ])
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_alerts_without_waiting_for_the_interval() {
        let server = server(&[(200, 100)]).await;
        let mut config = config(&server.uri());
        config.interval = Duration::from_secs(60);
        config.anomalies_only = true;
        let (streamer, mut feed) = start(&config);
        let alert = Alert {
            number: 1,
            rule: Arc::new(AlertRule {
                counter: CPU.parse().unwrap(),
                condition: Condition::Above,
                threshold: 90.0,
                samples: 3,
            }),
            series: SeriesId(0),
            path: CPU.parse().unwrap(),
            t: 1001.0,
            value: 95.0,
            process: None,
        };
        feed.push(&snapshot(1, &[(CPU, 95.0, None)]), vec![Arc::new(alert)]);
        until(&streamer, |s| s.sent_batches == 1).await;
        let body = &bodies(&server).await[0]["samples"][0];
        assert_eq!(
            body["alerts"],
            json!([{
                "counter": CPU,
                "value": 95.0,
                "condition": "above",
                "threshold": 90.0,
                "samples": 3,
                "process": null
            }])
        );
        assert_eq!(body["timestamp_utc"], "1970-01-01T00:16:41.000Z");
        assert_eq!(body["top_processes"]["cpu"][0]["pid"], 42);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_only_anomalies_on_request() {
        let server = server(&[(200, 100)]).await;
        let mut config = config(&server.uri());
        config.anomalies_only = true;
        let (streamer, mut feed) = start(&config);
        let memory = r"\Memory\Available MBytes";
        feed.push(
            &snapshot(1, &[(CPU, 5.0, None), (memory, 1.0, None)]),
            Vec::new(),
        );
        feed.push(
            &snapshot(2, &[(CPU, 95.0, Some(8.0)), (memory, 1.0, None)]),
            Vec::new(),
        );
        drop(streamer);
        let bodies = bodies(&server).await;
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["samples"].as_array().unwrap().len(), 1);
        assert_eq!(bodies[0]["samples"][0]["counters"], json!({ CPU: 95.0 }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retries_until_the_endpoint_recovers() {
        let server = server(&[(503, 2), (200, 100)]).await;
        let (streamer, mut feed) = start(&config(&server.uri()));
        feed.push(&snapshot(1, &[(CPU, 5.0, None)]), Vec::new());
        until(&streamer, |s| s.sent_batches == 1).await;
        let status = streamer.status();
        assert_eq!(status.last_status_code, Some(200));
        assert_eq!((status.dropped_batches, status.failing), (0, false));
        let error = status.last_error.unwrap();
        assert_eq!(error, "HTTP 503 Service Unavailable: noted");
        let bodies = bodies(&server).await;
        assert_eq!(bodies.len(), 3);
        assert_eq!(bodies[0], bodies[2]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn gives_up_on_rejected_and_hopeless_batches() {
        let server = server(&[(401, 1), (500, 100)]).await;
        let (streamer, mut feed) = start(&config(&server.uri()));
        feed.push(&snapshot(1, &[(CPU, 5.0, None)]), Vec::new());
        until(&streamer, |s| s.dropped_batches == 1).await;
        assert_eq!(streamer.status().last_status_code, Some(401));
        assert_eq!(bodies(&server).await.len(), 1);
        feed.push(&snapshot(2, &[(CPU, 5.0, None)]), Vec::new());
        until(&streamer, |s| s.dropped_batches == 2).await;
        assert_eq!(bodies(&server).await.len(), 1 + ATTEMPTS as usize);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stalled_endpoint_costs_the_oldest_batches() {
        let server = MockServer::start().await;
        let stall = ResponseTemplate::new(200).set_delay(Duration::from_secs(2));
        Mock::given(method("POST"))
            .respond_with(stall)
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let (streamer, mut feed) = start(&config(&server.uri()));
        feed.push(&snapshot(1, &[(CPU, 1.0, None)]), Vec::new());
        tokio::time::sleep(Duration::from_millis(400)).await;
        let last = 1 + CAPACITY as u64 + 3 * MAX_BATCH as u64;
        for i in 2..=last {
            feed.push(&snapshot(i, &[(CPU, i as f64, None)]), Vec::new());
            if i % 100 == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        until(&streamer, |s| s.dropped_batches > 0).await;
        assert_eq!(streamer.status().sent_batches, 0, "still stalled");
        let newest = |b: &Value| {
            let samples = b["samples"].as_array().unwrap();
            samples.last().unwrap()["counters"][CPU].as_f64()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while bodies(&server).await.last().and_then(newest) != Some(last as f64) {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let bodies = bodies(&server).await;
        let received = bodies
            .iter()
            .map(|b| b["samples"].as_array().unwrap().len());
        assert!(received.sum::<usize>() <= 1 + CAPACITY);
        let second = bodies[1]["samples"][0]["counters"][CPU].as_f64().unwrap();
        assert!(second > 2.0, "the gap is at the old end");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_does_not_wait_for_an_endpoint_that_is_down() {
        // Nothing listens on a port that was just released.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = port.local_addr().unwrap();
        drop(port);
        let (streamer, mut feed) = start(&config(&format!("http://{address}/")));
        feed.push(&snapshot(1, &[(CPU, 5.0, None)]), Vec::new());
        until(&streamer, |s| s.failing).await;
        let error = streamer.status().last_error.unwrap();
        assert!(error.starts_with("Could not connect"), "{error}");
        let start = Instant::now();
        drop(streamer);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_test_reports_the_answer() {
        let server = server(&[(422, 1)]).await;
        let target = config(&server.uri()).resolve().unwrap();
        let reply = tokio::task::spawn_blocking(move || test_endpoint(&target));
        let reply = reply.await.unwrap().unwrap();
        assert_eq!((reply.status, reply.body.as_str()), (422, "noted\nmore"));
        assert_eq!(bodies(&server).await[0]["test"], true);
    }

    #[test]
    fn fills_in_variables_but_only_its_own() {
        let resolve = |url: &str, name: &str, value: &str| {
            let mut config = config(url);
            config.headers = vec![(name.into(), value.into())];
            config.resolve_with(|name| (name == "PERFMON_T").then(|| "s3cret".into()), IMDS)
        };
        let target = resolve(
            "https://example.com/${PERFMON_T}",
            "X-Key",
            "Bearer ${PERFMON_T}",
        );
        let target = target.unwrap();
        assert_eq!(target.url.path(), "/s3cret");
        assert_eq!(target.headers["x-key"], "Bearer s3cret");
        assert!(!format!("{:?}", target.headers).contains("s3cret"));

        let error = |url, name, value| resolve(url, name, value).unwrap_err();
        let good = "https://example.com";
        assert!(error(good, "X", "${AWS_SECRET}").contains("PERFMON_"));
        assert!(error(good, "X", "${PERFMON_NO}").contains("not set"));
        assert!(error(good, "a b", "x").contains("a b"));
        assert!(error(good, "X", "line\nbreak").contains("not valid"));
        assert!(error(good, "Content-Length", "3").contains("automatically"));
        assert!(error("ftp://example.com", "X", "x").contains("http"));
        assert!(error("https://a:b@example.com", "X", "x").contains("password"));
    }

    #[test]
    fn tells_secrets_from_references_to_them() {
        assert!(is_shareable("Bearer ${PERFMON_TOKEN}"));
        assert!(is_shareable("${PERFMON_TOKEN}"));
        assert!(!is_shareable("Bearer abc"));
        assert!(!is_shareable("hunter2"));
        assert!(!is_shareable("abc${PERFMON_TOKEN}"));
    }
}
