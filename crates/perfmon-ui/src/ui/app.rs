//! The main window: owns all state and applies the actions views ask for.

mod bars;
mod sets;

use std::{
    collections::{BTreeMap, HashSet},
    error::Error,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use perfmon_export::{
    Feed, Log, MetricsServer, Reply, StreamConfig, StreamTarget, WebhookStreamer, test_endpoint,
};
use perfmon_pdh::{
    CatalogLoader, Collector, CollectorConfig, CollectorEvent, CounterPath, ProcessTracking,
    SeriesSnapshot, Snapshot, SubscriptionId,
};

use crate::{
    alerting::{AlertActions, AlertWatch},
    collector_set::{Schedule, Store, file_name},
    format,
    profile::{
        AlertSettings, CollectSettings, GraphSettings, Profile, ProfileCounter, Rgb, StreamSettings,
    },
    search::SearchWorker,
    ui::{
        Action, Options,
        add_dialog::{AddDialog, Outcome},
        alerts_dialog::AlertsDialog,
        app::sets::Sets,
        geometry::{Color, Rect},
        graph::{self, Graph},
        histogram,
        inspector::Inspector,
        legend::Legend,
        palette::Palette,
        replay::Replay,
        report, rgb,
        schedule_dialog::ScheduleDialog,
        series::{Styles, View, auto_scale},
        set_dialog::SetDialog,
        sidebar::Sidebar,
        stream_dialog::{self, Activity, StreamDialog},
        summary::Summary,
        widgets::{Cursor, Ui, id, key},
        window::{self, FileRequest, Waker},
    },
};

const NOTICE_LIFETIME: Duration = Duration::from_secs(6);
const MAX_NOTICES: usize = 4;
/// The least time between updates of the figures around the graph, which could
/// not be read any faster.
pub const FIGURES_GAP: Duration = Duration::from_millis(250);
const DEFAULT_PORT: u16 = 9182;
/// Time between frames while a log is playing.
const REPLAY_FRAME: Duration = Duration::from_millis(50);
const PROFILE_FILES: &[(&str, &str)] = &[("Profile", "*.toml")];

/// Results of work done away from the UI thread.
enum Message {
    DialogClosed,
    ColorPicked(String, Color),
    ProfileLoaded(Result<Profile, String>),
    LogLoaded(String, Result<Log, String>),
    Saved(String),
    Failed(String),
    MetricsStarted(Result<MetricsServer, String>),
    MetricsStopped,
    StreamTested(Result<Reply, String>),
    StreamStarted(Result<(WebhookStreamer, Feed), String>),
    StreamStopped,
    ReportLoaded(PathBuf, Log),
    SetLoaded(String, Result<(Profile, Option<Schedule>), String>),
    SetCreated(String, Result<(), String>),
    /// What was done to a set, or why not.
    SetDone(String, Result<String, String>),
}

struct Notice {
    text: String,
    error: bool,
    at: Instant,
}

enum Metrics {
    Off,
    Starting,
    On(MetricsServer),
    Stopping,
}

enum Stream {
    Off,
    Starting,
    On(WebhookStreamer),
    Stopping,
}

/// What the last frame of the whole window looked like.
struct Drawn {
    at: Instant,
    graph: Rect,
    series: usize,
}

/// What a new sample puts out of date.
pub enum Stale {
    Nothing,
    Part(Rect),
    /// Everything, but not before [`FIGURES_GAP`] has passed.
    Later,
    All,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Summary,
    Graph,
}

/// The ways to look at the counters.
#[derive(Clone, Copy, PartialEq)]
enum ViewMode {
    Line,
    Histogram,
    Report,
}

#[derive(Clone, Copy, PartialEq)]
enum ThemeChoice {
    System,
    Light,
    Dark,
}

pub struct App {
    waker: Waker,
    collector: Collector,
    /// Loaded on first use: it brings every performance provider into memory.
    catalog: Option<CatalogLoader>,
    search: SearchWorker,
    messages: (Sender<Message>, Receiver<Message>),

    profile_name: String,
    description: String,
    presets: Vec<Profile>,
    settings: GraphSettings,
    interval_ms: u64,
    history: usize,
    paused: bool,
    subscriptions: BTreeMap<SubscriptionId, ProfileCounter>,
    styles: Styles,
    /// Used only when this becomes a collector set.
    collect: Option<CollectSettings>,
    alerts: Vec<AlertSettings>,
    /// Shared with the collector's thread, which acts on alerts.
    alert_actions: AlertActions,

    selected: Option<String>,
    pinned: Option<f64>,
    replay: Option<Replay>,
    /// The report being replayed, if it was opened from the tree.
    open_report: Option<PathBuf>,
    /// When the log being played was last moved forward.
    advanced: Option<Instant>,
    metrics: Metrics,
    port: u16,
    bind: IpAddr,
    stream: Stream,
    /// Filled while streaming; the collector's thread hands it every sample.
    feed: Arc<Mutex<Option<Feed>>>,
    notices: Vec<Notice>,
    busy: bool,
    /// Whether the collector was told that someone is looking around.
    watched: bool,

    theme: ThemeChoice,
    drawn: Option<Drawn>,
    page: Page,
    mode: ViewMode,
    /// Samples only while it is on screen.
    summary: Option<Summary>,
    sets: Sets,
    sidebar: Sidebar,
    sidebar_width: f32,
    show_sidebar: bool,
    graph: Graph,
    legend: Legend,
    legend_height: f32,
    inspector: Inspector,
    inspector_width: f32,
    show_inspector: bool,
    palette: Palette,
    add_dialog: AddDialog,
    alerts_dialog: AlertsDialog,
    set_dialog: SetDialog,
    schedule_dialog: ScheduleDialog,
    stream_dialog: StreamDialog,
}

impl App {
    pub fn new(waker: Waker, options: Options) -> Result<Self, Box<dyn Error>> {
        let wake = move || waker.wake();
        let messages = unbounded();
        let feed = Arc::<Mutex<Option<Feed>>>::default();
        let fed = Arc::clone(&feed);
        let alert_actions = AlertActions::default();
        let sender: Sender<Message> = messages.0.clone();
        let mut watch = AlertWatch::new(alert_actions.clone(), move |error| {
            let _ = sender.send(Message::Failed(error));
            waker.wake();
        });
        let sampled = move |snapshot: &Snapshot| {
            let news = watch.check(snapshot);
            if let Some(feed) = &mut *lock(&fed) {
                feed.push(snapshot, news.push);
            }
            waker.sampled();
        };
        let config = CollectorConfig {
            interval: Duration::from_millis(options.profile.interval_ms),
            capacity: options.profile.history,
            processes: ProcessTracking::OnDemand,
        };
        let mut app = Self {
            waker,
            collector: Collector::spawn(config, sampled)?,
            catalog: None,
            search: SearchWorker::spawn(wake),
            messages,
            profile_name: String::new(),
            description: String::new(),
            presets: Profile::presets(),
            settings: GraphSettings::default(),
            interval_ms: options.profile.interval_ms,
            history: options.profile.history,
            paused: false,
            subscriptions: BTreeMap::new(),
            styles: Styles::default(),
            collect: None,
            alerts: Vec::new(),
            alert_actions,
            selected: None,
            pinned: None,
            replay: None,
            open_report: None,
            advanced: None,
            metrics: Metrics::Off,
            port: options.metrics.map_or(DEFAULT_PORT, |a| a.port()),
            bind: options.bind,
            stream: Stream::Off,
            feed,
            notices: Vec::new(),
            busy: false,
            watched: false,
            theme: ThemeChoice::System,
            drawn: None,
            page: Page::Graph,
            mode: ViewMode::Line,
            summary: None,
            sets: Sets::new(Store::open()?, true, wake)?,
            sidebar: Sidebar::default(),
            sidebar_width: 236.0,
            show_sidebar: true,
            graph: Graph::default(),
            legend: Legend::default(),
            legend_height: 210.0,
            inspector: Inspector::default(),
            inspector_width: 310.0,
            show_inspector: true,
            palette: Palette::default(),
            add_dialog: AddDialog::default(),
            alerts_dialog: AlertsDialog::default(),
            set_dialog: SetDialog::default(),
            schedule_dialog: ScheduleDialog::default(),
            stream_dialog: StreamDialog::default(),
        };
        app.apply_profile(options.profile);
        if let Some(address) = options.metrics {
            app.start_metrics(address);
        }
        if let Some(config) = options.stream {
            app.stream_dialog.fill(config);
            app.start_stream();
        }
        if let Some(path) = options.log {
            app.in_background(move |send| send(load_log(&path)));
        }
        Ok(app)
    }

    pub fn wants_dark(&self, system_dark: bool) -> bool {
        match self.theme {
            ThemeChoice::System => system_dark,
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
        }
    }

    /// Draws the window and handles whatever the user did.
    pub fn frame(&mut self, ui: &mut Ui, owner: isize) {
        self.receive(ui);
        if let Some(oldest) = self.notices.iter().find(|n| !n.error) {
            ui.wake_after(NOTICE_LIFETIME.saturating_sub(oldest.at.elapsed()));
        }
        let watched = ui.input.pointer.is_some();
        if watched != self.watched {
            self.watched = watched;
            self.collector.set_watched(watched);
        }
        self.shortcuts(ui);
        self.advance(ui);

        let mut rest = ui.canvas.area();
        let snapshot = self.snapshot();
        rest.top = self.toolbar(ui, owner, rest, &snapshot);
        rest.top = self.notice_bar(ui, rest);
        rest.top = self.replay_bar(ui, rest);
        // The toolbar may have swapped a log for live data or the reverse.
        let snapshot = self.snapshot();
        let views = self.views(&snapshot);
        let range = self.time_range(&views);
        if self.pinned.is_some_and(|t| t < range.0) {
            self.pinned = None;
        }

        let mut actions = Vec::new();
        let status = rest.cut_bottom(28.0);
        ui.rule(status.left, status.right, status.top);
        self.status_bar(ui, status.inset(10.0, 4.0), &snapshot, &views);

        let event = self.show_tree(ui, &mut rest);
        self.drawn = None;
        match (&self.summary, self.page) {
            (Some(summary), Page::Summary) => summary.show(ui, rest.inset(0.0, 1.0)),
            _ => self.counters_page(ui, rest, &snapshot, &views, range, &mut actions),
        }

        self.menus(ui, owner);
        self.legend.show_menu(ui, &views, &mut actions);
        drop(views);
        if !actions.is_empty() {
            ui.redraw();
        }
        for action in actions {
            self.apply(action, owner);
        }
        self.dialogs(ui);
        self.show_alerts(ui);
        self.set_dialogs(ui);
        if let Some(event) = event {
            self.handle_tree(ui, event);
        }
        let activity = match &self.stream {
            Stream::Off => Activity::Off,
            Stream::Starting | Stream::Stopping => Activity::Changing,
            Stream::On(streamer) => Activity::On(streamer.status()),
        };
        match self.stream_dialog.show(ui, &activity) {
            Some(stream_dialog::Outcome::Test) => self.test_stream(),
            Some(stream_dialog::Outcome::Start) => self.start_stream(),
            Some(stream_dialog::Outcome::Stop) => self.stop_stream(),
            None => return,
        }
        ui.redraw();
    }

    /// The graph, or another view of the counters, with the table below it
    /// and the processes beside it.
    fn counters_page(
        &mut self,
        ui: &mut Ui,
        mut rest: Rect,
        snapshot: &Snapshot,
        views: &[View<'_>],
        range: (f64, f64),
        actions: &mut Vec<Action>,
    ) {
        // The report already has everything that is in the table.
        if self.mode != ViewMode::Report || views.is_empty() {
            let most = (rest.height() - 140.0).max(80.0);
            let legend = rest.cut_bottom(self.legend_height.clamp(80.0, most));
            ui.rule(legend.left, legend.right, legend.top);
            let selected = self.selected.as_deref();
            let place = legend.inset(10.0, 6.0);
            self.legend.show(ui, place, views, selected, actions);
            let edge = Rect::new(legend.left, legend.top - 3.0, legend.width(), 6.0);
            if let Some(y) = ui.splitter(id("legend-edge"), edge, Cursor::Vertical) {
                self.legend_height = (legend.bottom - y).clamp(80.0, most);
                ui.redraw();
            }
        }

        // A narrow window has no room for the tree, the graph and this.
        if self.show_inspector && rest.width() >= self.inspector_width + 260.0 {
            let side = rest.cut_right(self.inspector_width);
            let line = Rect::new(side.left, side.top, 1.0, side.height());
            ui.canvas.fill(line, ui.theme().line);
            let place = side.inset(10.0, 6.0);
            let (selected, pinned) = (self.selected.as_deref(), self.pinned);
            self.inspector
                .show(ui, place, snapshot, views, selected, pinned, actions);
            let edge = Rect::new(side.left - 3.0, side.top, 6.0, side.height());
            if let Some(x) = ui.splitter(id("inspector-edge"), edge, Cursor::Horizontal) {
                self.inspector_width = (side.right - x).clamp(230.0, 460.0);
                ui.redraw();
            }
        }

        if views.is_empty() {
            self.empty(ui, rest);
            return;
        }
        // Leaves out the line drawn along the top, and the ones beside it.
        let graph = rest.inset(1.0, 1.0);
        self.drawn = Some(Drawn {
            at: Instant::now(),
            graph,
            series: snapshot.series.len(),
        });
        actions.extend(self.draw_view(ui, graph, snapshot, views, range));
    }

    fn draw_view(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        snapshot: &Snapshot,
        views: &[View<'_>],
        range: (f64, f64),
    ) -> Option<Action> {
        let inner = area.inset(7.0, 7.0);
        let selected = self.selected.as_deref();
        match self.mode {
            ViewMode::Line => {}
            ViewMode::Histogram => {
                let clicked = histogram::show(ui, inner, views, &self.settings, selected);
                return clicked.map(Action::Select);
            }
            ViewMode::Report => {
                return report::show(ui, inner, views, selected).map(Action::Select);
            }
        }
        let input = graph::Input {
            views,
            snapshot,
            settings: &self.settings,
            selected: self.selected.as_deref(),
            pinned: self.pinned,
            range,
            still: self.paused || self.replay.is_some(),
        };
        let clicked = self.graph.show(ui, inner, &input);
        clicked.map(|t| Action::Pin(Some(t)))
    }

    /// What to repaint for a new sample. The graph alone will do most of the
    /// time.
    pub fn stale(&self, ui: &Ui) -> Stale {
        if !self.collector.events().is_empty() || !self.messages.1.is_empty() {
            return Stale::All;
        }
        if self.page == Page::Summary {
            // Its own samples keep it up to date.
            return Stale::Nothing;
        }
        let Some(drawn) = self.drawn.as_ref() else {
            return Stale::All;
        };
        let same = drawn.at.elapsed() < FIGURES_GAP
            && self.replay.is_none()
            && self.collector.snapshot().series.len() == drawn.series;
        if !same {
            Stale::All
        } else if self.mode == ViewMode::Report {
            Stale::Later
        } else if ui.is_clear(drawn.graph) {
            Stale::Part(drawn.graph)
        } else {
            Stale::All
        }
    }

    fn show_page(&mut self, page: Page) {
        self.page = page;
        if page == Page::Graph {
            if let Some(summary) = self.summary.take() {
                // Dropping waits for a sample that is being taken.
                self.in_background(move |_| drop(summary));
            }
        } else if self.summary.is_none() {
            match Summary::new(self.waker) {
                Ok(summary) => self.summary = Some(summary),
                Err(e) => {
                    self.page = Page::Graph;
                    self.notify(format!("Could not show the System Summary: {e}"), true);
                }
            }
        }
    }

    fn return_to_live(&mut self) {
        self.replay = None;
        self.open_report = None;
        self.reset_view();
    }

    fn start_replay(&mut self, name: String, log: Log, report: Option<PathBuf>) {
        match Replay::new(name, log) {
            Some(replay) => {
                self.reset_view();
                self.replay = Some(replay);
                self.open_report = report;
                self.show_page(Page::Graph);
            }
            None => self.notify("The log has no samples.", true),
        }
    }

    /// Repaints only the graph. Returns false if the device was lost.
    pub fn refresh_graph(&mut self, ui: &mut Ui, area: Rect) -> bool {
        let snapshot = self.snapshot();
        let views = self.views(&snapshot);
        let range = self.time_range(&views);
        ui.repaint(area, |ui| {
            self.draw_view(ui, area, &snapshot, &views, range);
        })
    }

    fn snapshot(&mut self) -> Arc<Snapshot> {
        match &mut self.replay {
            Some(replay) => replay.snapshot(),
            None => self.collector.snapshot(),
        }
    }

    /// Moves a playing log forward by the time that has passed.
    fn advance(&mut self, ui: &mut Ui) {
        let Some(replay) = self.replay.as_mut().filter(|r| r.playing) else {
            self.advanced = None;
            return;
        };
        let now = Instant::now();
        if let Some(before) = self.advanced.replace(now) {
            replay.advance((now - before).as_secs_f64());
        }
        ui.wake_after(REPLAY_FRAME);
    }

    /// Runs `work` on its own thread; it reports back through `send`.
    fn in_background(&self, work: impl FnOnce(&dyn Fn(Message)) + Send + 'static) {
        let sender = self.messages.0.clone();
        let waker = self.waker;
        thread::spawn(move || {
            work(&|message| {
                // Fails only while the window is closing.
                let _ = sender.send(message);
                waker.wake();
            });
        });
    }

    fn notify(&mut self, text: impl Into<String>, error: bool) {
        self.notices.push(Notice {
            text: text.into(),
            error,
            at: Instant::now(),
        });
        if self.notices.len() > MAX_NOTICES {
            self.notices.remove(0);
        }
    }

    fn receive(&mut self, ui: &mut Ui) {
        while let Ok(event) = self.collector.events().try_recv() {
            match event {
                CollectorEvent::AddFailed {
                    subscription,
                    path,
                    reason,
                } => {
                    self.subscriptions.remove(&subscription);
                    self.notify(format!("Could not add {path}: {reason}"), true);
                }
                CollectorEvent::Warning(text) => self.notify(text, true),
            }
        }
        while let Ok(message) = self.messages.1.try_recv() {
            match message {
                Message::DialogClosed => self.busy = false,
                Message::ColorPicked(key, color) => {
                    if let Some(style) = self.styles().0.get_mut(&key) {
                        style.color = color;
                    }
                }
                Message::ProfileLoaded(Ok(profile)) => {
                    self.return_to_live();
                    self.apply_profile(profile);
                    self.show_page(Page::Graph);
                }
                Message::LogLoaded(name, Ok(log)) => self.start_replay(name, log, None),
                Message::ReportLoaded(path, log) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.start_replay(name.into_owned(), log, Some(path.clone()));
                }
                Message::SetLoaded(name, details) => self.details_loaded(name, details),
                Message::SetCreated(name, result) => self.set_created(ui, name, result),
                Message::SetDone(name, result) => self.set_done(name, result),
                Message::ProfileLoaded(Err(e)) | Message::LogLoaded(_, Err(e)) => {
                    self.notify(e, true);
                }
                Message::Failed(e) => self.notify(e, true),
                Message::Saved(text) => self.notify(text, false),
                Message::MetricsStarted(Ok(server)) => self.metrics = Metrics::On(server),
                Message::MetricsStarted(Err(e)) => {
                    self.metrics = Metrics::Off;
                    self.notify(format!("Could not serve metrics: {e}"), true);
                }
                Message::MetricsStopped => self.metrics = Metrics::Off,
                Message::StreamTested(result) => self.stream_dialog.tested(result),
                Message::StreamStarted(Ok((streamer, feed))) => {
                    *lock(&self.feed) = Some(feed);
                    self.stream = Stream::On(streamer);
                }
                Message::StreamStarted(Err(e)) => {
                    self.stream = Stream::Off;
                    self.stream_failed(e);
                }
                Message::StreamStopped => self.stream = Stream::Off,
            }
        }
        self.notices
            .retain(|n| n.error || n.at.elapsed() < NOTICE_LIFETIME);
    }

    // Profiles

    fn apply_profile(&mut self, profile: Profile) {
        self.collector.remove_all();
        self.subscriptions.clear();
        self.styles = Styles::default();
        self.reset_view();
        self.profile_name = profile.name;
        self.description = profile.description;
        self.settings = profile.graph;
        self.interval_ms = profile.interval_ms;
        self.history = profile.history;
        self.collector
            .set_interval(Duration::from_millis(self.interval_ms));
        self.collector.set_capacity(self.history);
        self.set_paused(false);
        self.collect = profile.collect;
        let blocked = |a: &AlertSettings| a.command.is_some() && !a.trusted;
        if profile.alerts.iter().any(blocked) {
            let text =
                "This profile has an alert that runs a command. Allow it under Alerts first.";
            self.notify(text, true);
        }
        self.set_alerts(profile.alerts);
        if let Some(stream) = profile.stream {
            if matches!(self.stream, Stream::Off) {
                self.stream_dialog.fill(stream.config());
            } else if StreamSettings::without_secrets(stream.config()).0
                != StreamSettings::without_secrets(self.stream_dialog.config()).0
            {
                let text = "Still streaming to the previous URL, not the one in this profile.";
                self.notify(text, true);
            }
        }
        for counter in profile.counters {
            self.subscribe(counter);
        }
    }

    fn set_alerts(&mut self, alerts: Vec<AlertSettings>) {
        let rules = alerts.iter().map(AlertSettings::rule).collect();
        self.collector.set_alerts(rules);
        self.alert_actions.set(alerts.clone());
        self.alerts = alerts;
    }

    fn open_alerts(&mut self, ui: &mut Ui) {
        let counters = self.alert_counters();
        let selected = counters
            .iter()
            .find(|c| Some(c.key()) == self.selected)
            .or(counters.first());
        self.alerts_dialog.open(ui, selected.cloned());
    }

    /// The counters asked for, and the instances of those with a wildcard.
    fn alert_counters(&self) -> Vec<CounterPath> {
        let snapshot = self.collector.snapshot();
        let mut counters = Vec::new();
        for (id, counter) in &self.subscriptions {
            counters.push(counter.path.clone());
            if counter.path.is_wildcard() {
                let instances = self.wanted(&snapshot).into_iter();
                let instances = instances.filter(|s| s.subscription == *id);
                counters.extend(instances.map(|s| s.path.clone()));
            }
        }
        counters
    }

    fn show_alerts(&mut self, ui: &mut Ui) {
        if !self.alerts_dialog.is_open() {
            return;
        }
        let counters = self.alert_counters();
        let streaming = matches!(self.stream, Stream::On(_));
        let changed = self
            .alerts_dialog
            .show(ui, &self.alerts, &counters, streaming);
        if let Some(alerts) = changed {
            self.set_alerts(alerts);
        }
    }

    fn subscribe(&mut self, counter: ProfileCounter) {
        let id = self.collector.add(counter.spec());
        // A fresh request replaces any style left by an earlier removal.
        self.styles.0.remove(&counter.path.key());
        self.subscriptions.insert(id, counter);
    }

    fn reset_view(&mut self) {
        self.selected = None;
        self.pinned = None;
        self.graph.reset_zoom();
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.collector.set_paused(paused);
    }

    fn current_profile(&self) -> Profile {
        let snapshot = self.collector.snapshot();
        let counters = self.subscriptions.iter().map(|(id, counter)| {
            let mut counter = counter.clone();
            let styles: Vec<_> = snapshot
                .series
                .iter()
                .filter(|s| s.subscription == *id && !excluded(&counter, s))
                .filter_map(|s| self.styles.0.get(&s.path.key()))
                .collect();
            if let Some(first) = styles.first() {
                counter.visible = styles.iter().any(|s| s.visible);
                let shared = styles.iter().all(|s| s.scale == first.scale);
                counter.scale = first.scale.filter(|_| shared);
                if !counter.path.is_wildcard() {
                    counter.color = Some(rgb(first.color));
                }
            }
            counter
        });
        let counters: Vec<_> = counters.collect();
        // An alert on a counter that is gone would make the file invalid.
        let used = |a: &&AlertSettings| counters.iter().any(|c| a.concerns(&c.path));
        let alerts = self.alerts.iter().filter(used).cloned().collect();
        Profile {
            name: self.profile_name.clone(),
            description: self.description.clone(),
            interval_ms: self.interval_ms,
            history: self.history,
            graph: self.settings.clone(),
            stream: None,
            collect: self.collect.clone(),
            counters,
            alerts,
        }
    }

    // Files

    /// Shows a file dialog off the UI thread, then hands the choice to `work`.
    fn with_dialog(
        &mut self,
        owner: isize,
        request: FileRequest,
        work: impl FnOnce(PathBuf) -> Message + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.in_background(move |send| {
            let picked = window::pick_file(owner, &request);
            send(Message::DialogClosed);
            match picked {
                Ok(Some(path)) => send(work(path)),
                Ok(None) => {}
                Err(e) => send(Message::Failed(format!("Could not show the dialog: {e}"))),
            }
        });
    }

    fn pick_color(&mut self, owner: isize, key: String) {
        let Some(color) = self.styles().0.get(&key).map(|s| s.color) else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.in_background(move |send| {
            let picked = window::pick_color(owner, color);
            send(Message::DialogClosed);
            if let Some(color) = picked {
                send(Message::ColorPicked(key, color));
            }
        });
    }

    fn open_profile(&mut self, owner: isize) {
        let request = FileRequest {
            title: "Open profile",
            filters: PROFILE_FILES,
            save_as: None,
        };
        self.with_dialog(owner, request, |path| {
            let loaded = Profile::load(&path);
            Message::ProfileLoaded(loaded.map_err(|e| format!("{}: {e}", path.display())))
        });
    }

    fn save_profile(&mut self, owner: isize) {
        let mut profile = self.current_profile();
        let mut note = String::new();
        let config = self.stream_dialog.config();
        if !config.url.is_empty() {
            let (stream, omitted) = StreamSettings::without_secrets(config);
            profile.stream = Some(stream);
            note.push_str(" with the URL to stream to");
            if !omitted.is_empty() {
                note.push_str(&format!(
                    ", but without {}, which may be secret",
                    omitted.join(", ")
                ));
            }
        }
        let request = FileRequest {
            title: "Save profile",
            filters: PROFILE_FILES,
            save_as: Some(format!("{}.toml", file_name(&profile.name))),
        };
        self.with_dialog(owner, request, move |path| {
            if let Some(stem) = path.file_stem()
                && *stem != *file_name(&profile.name)
            {
                profile.name = stem.to_string_lossy().into_owned();
            }
            saved(profile.save(&path), &path, &note)
        });
    }

    fn export(&mut self, owner: isize, snapshot: Arc<Snapshot>) {
        let request = FileRequest {
            title: "Export samples",
            filters: &[
                ("CSV, readable by perfmon and Excel", "*.csv"),
                ("JSON, with process data", "*.json"),
            ],
            save_as: Some(format!("perfmon-{}.csv", format::file_stamp())),
        };
        self.with_dialog(owner, request, move |path| {
            saved(Log::from_snapshot(&snapshot).save(&path), &path, "")
        });
    }

    fn open_log(&mut self, owner: isize) {
        let request = FileRequest {
            title: "Load log",
            filters: &[("Counter log", "*.csv;*.json;*.blg")],
            save_as: None,
        };
        self.with_dialog(owner, request, |path| load_log(&path));
    }

    // Metrics

    fn start_metrics(&mut self, address: SocketAddr) {
        self.metrics = Metrics::Starting;
        let reader = self.collector.reader();
        self.in_background(move |send| {
            let server = MetricsServer::start(address, reader);
            let error = |e| format!("{address}: {e}");
            send(Message::MetricsStarted(server.map_err(error)));
        });
    }

    fn stop_metrics(&mut self) {
        if let Metrics::On(server) = std::mem::replace(&mut self.metrics, Metrics::Stopping) {
            // Dropping waits for the port to be released.
            self.in_background(move |send| {
                drop(server);
                send(Message::MetricsStopped);
            });
        }
    }

    // Streaming

    /// The target in the dialog, or `None` after reporting what is wrong.
    fn stream_target(&mut self) -> Option<StreamTarget> {
        let config: StreamConfig = self.stream_dialog.config();
        config.resolve().map_err(|e| self.stream_failed(e)).ok()
    }

    fn stream_failed(&mut self, error: String) {
        if self.stream_dialog.is_open() {
            self.stream_dialog.tested(Err(error));
        } else {
            self.notify(format!("Could not stream: {error}"), true);
        }
    }

    fn test_stream(&mut self) {
        if let Some(target) = self.stream_target() {
            self.stream_dialog.testing();
            self.in_background(move |send| send(Message::StreamTested(test_endpoint(&target))));
        }
    }

    fn start_stream(&mut self) {
        if let Some(target) = self.stream_target() {
            self.stream = Stream::Starting;
            self.stream_dialog.reset_test();
            let waker = self.waker;
            self.in_background(move |send| {
                let started = WebhookStreamer::start(target, move || waker.wake());
                send(Message::StreamStarted(started));
            });
        }
    }

    fn stop_stream(&mut self) {
        lock(&self.feed).take();
        if let Stream::On(streamer) = std::mem::replace(&mut self.stream, Stream::Stopping) {
            // Dropping waits for the last batch.
            self.in_background(move |send| {
                drop(streamer);
                send(Message::StreamStopped);
            });
        }
    }

    // Series

    fn styles(&mut self) -> &mut Styles {
        match &mut self.replay {
            Some(replay) => &mut replay.styles,
            None => &mut self.styles,
        }
    }

    /// Live series still wanted; the collector catches up with removals later.
    fn wanted<'a>(&self, snapshot: &'a Snapshot) -> Vec<&'a SeriesSnapshot> {
        let wanted = |s: &&SeriesSnapshot| {
            let counter = self.subscriptions.get(&s.subscription);
            counter.is_some_and(|c| !excluded(c, s))
        };
        snapshot.series.iter().filter(wanted).collect()
    }

    fn views<'a>(&mut self, snapshot: &'a Snapshot) -> Vec<View<'a>> {
        let live = self.replay.is_none();
        let series: Vec<&SeriesSnapshot> = if live {
            self.wanted(snapshot)
        } else {
            snapshot.series.iter().collect()
        };
        let mut views = Vec::with_capacity(series.len());
        for series in series {
            let key = series.path.key();
            let styles = match &mut self.replay {
                Some(replay) => &mut replay.styles,
                None => &mut self.styles,
            };
            if !styles.0.contains_key(&key) {
                let counter = self.subscriptions.get(&series.subscription);
                let counter = counter.filter(|_| live);
                let color =
                    counter
                        .and_then(|c| c.color)
                        .map(|Rgb([r, g, b])| Color { r, g, b, a: 255 });
                let scale = counter.and_then(|c| c.scale);
                styles.create(&key, color, scale, counter.is_none_or(|c| c.visible));
            }
            let Some(style) = styles.0.get_mut(&key) else {
                continue;
            };
            style.auto_scale = auto_scale(&series.path.counter, series.stats.max, style.auto_scale);
            views.push(View {
                key,
                series,
                style: style.clone(),
            });
        }
        views
    }

    /// Keys of everything on the graph or on its way there.
    fn monitored(&self) -> HashSet<String> {
        let snapshot = self.collector.snapshot();
        let series = self.wanted(&snapshot).into_iter().map(|s| s.path.key());
        let requested = self.subscriptions.values();
        let requested = requested.filter(|c| c.exclude.is_empty());
        series.chain(requested.map(|c| c.path.key())).collect()
    }

    fn remove(&mut self, key: &str) {
        if self.selected.as_deref() == Some(key) {
            self.selected = None;
        }
        if let Some(replay) = &mut self.replay {
            replay.remove(key);
            return;
        }
        let snapshot = self.collector.snapshot();
        let wanted = self.wanted(&snapshot);
        let Some(series) = wanted.iter().find(|s| s.path.key() == key) else {
            return;
        };
        let siblings = wanted
            .iter()
            .filter(|s| s.subscription == series.subscription)
            .count();
        self.collector.remove(series.id);
        self.styles.0.remove(key);
        match self.subscriptions.get_mut(&series.subscription) {
            Some(counter) if counter.path.is_wildcard() && siblings > 1 => {
                counter.exclude.extend(series.path.instance.clone());
            }
            _ => {
                self.subscriptions.remove(&series.subscription);
            }
        }
    }

    fn apply(&mut self, action: Action, owner: isize) {
        match action {
            Action::Select(key) => {
                self.selected = (self.selected.as_ref() != Some(&key)).then_some(key);
            }
            Action::Focus(key) => self.selected = Some(key),
            Action::Pin(t) => self.pinned = t,
            Action::Remove(key) => self.remove(&key),
            Action::PickColor(key) => self.pick_color(owner, key),
            Action::SetVisible(key, visible) => {
                if let Some(style) = self.styles().0.get_mut(&key) {
                    style.visible = visible;
                }
            }
            Action::SetScale(key, scale) => {
                if let Some(style) = self.styles().0.get_mut(&key) {
                    style.scale = scale;
                }
            }
        }
    }

    // Views

    fn toggle_playing(&mut self) {
        match &mut self.replay {
            Some(replay) => replay.toggle(),
            None => self.set_paused(!self.paused),
        }
    }

    fn shortcuts(&mut self, ui: &mut Ui) {
        if self.palette.is_open()
            || self.add_dialog.is_open()
            || self.alerts_dialog.is_open()
            || self.set_dialog.is_open()
            || self.schedule_dialog.is_open()
            || self.stream_dialog.is_open()
            || self.busy
        {
            return;
        }
        if ui.input.ctrl && ui.take_key(u16::from(b'K')) {
            ui.close_popup();
            if self.replay.is_some() {
                self.notify("Return to live before adding counters.", false);
            } else {
                self.palette.open(ui);
            }
            return;
        }
        if ui.has_focus() || ui.any_popup() || self.page == Page::Summary {
            return;
        }
        if ui.take_key(key::SPACE) {
            self.toggle_playing();
        }
        if ui.take_key(key::DELETE)
            && let Some(key) = self.selected.clone()
        {
            self.remove(&key);
        }
    }

    fn time_range(&self, views: &[View<'_>]) -> (f64, f64) {
        if let Some(replay) = &self.replay {
            return (replay.start, replay.end.max(replay.start + 1.0));
        }
        let last = views
            .iter()
            .filter_map(|v| Some(v.series.samples.last()?.t));
        let end = last.fold(f64::NEG_INFINITY, f64::max);
        let end = if end.is_finite() {
            end
        } else {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64())
        };
        let span = self.history as f64 * self.interval_ms as f64 / 1000.0;
        (end - span, end)
    }

    fn dialogs(&mut self, ui: &mut Ui) {
        if !self.palette.is_open() && !self.add_dialog.is_open() {
            return;
        }
        let waker = self.waker;
        let loader = self
            .catalog
            .get_or_insert_with(|| CatalogLoader::spawn(move || waker.wake()));
        let catalog = loader.get();
        let monitored = self.monitored();
        let mut added = Vec::new();
        added.extend(self.palette.show(ui, &catalog, &self.search, &monitored));
        match self.add_dialog.show(ui, &catalog, &monitored) {
            Some(Outcome::Add(paths)) => added.extend(paths),
            Some(Outcome::Refresh) => {
                if let Some(loader) = &self.catalog {
                    loader.refresh();
                }
            }
            None => {}
        }
        if !added.is_empty() {
            self.show_page(Page::Graph);
        }
        for path in added {
            if !monitored.contains(&path.key()) {
                let object = catalog.objects.iter().find(|o| o.name == path.object);
                if path.is_wildcard() && object.is_some_and(|o| o.instances.is_empty()) {
                    self.notify(format!(
                        "{path} has no instances right now. They will be graphed when they appear."
                    ), false);
                }
                self.subscribe(path.into());
            }
        }
    }
}

fn excluded(counter: &ProfileCounter, series: &SeriesSnapshot) -> bool {
    let instance = series.path.instance.as_deref().unwrap_or_default();
    counter
        .exclude
        .iter()
        .any(|e| e.eq_ignore_ascii_case(instance))
}

fn metrics_url(address: SocketAddr) -> String {
    if address.ip().is_unspecified() {
        format!("http://localhost:{}/metrics", address.port())
    } else {
        format!("http://{address}/metrics")
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn saved<E: std::fmt::Display>(result: Result<(), E>, path: &Path, note: &str) -> Message {
    match result {
        Ok(()) => Message::Saved(format!("Saved {}{note}", path.display())),
        Err(e) => Message::Failed(format!("Could not save {}: {e}", path.display())),
    }
}

fn load_log(path: &Path) -> Message {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let log = Log::load(path).map_err(|e| format!("Could not load {}: {e}", path.display()));
    Message::LogLoaded(name.to_string_lossy().into_owned(), log)
}
