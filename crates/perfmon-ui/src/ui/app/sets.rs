//! Keeps the navigation tree up to date and carries out what is asked of
//! collector sets, away from the thread that draws.

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};

use crate::{
    collector_set::{Listing, Recurrence, Schedule, Store},
    format,
    profile::{Profile, StreamSettings},
    ui::{
        app::{App, Message, Page, lock},
        geometry::Rect,
        schedule_dialog,
        sidebar::{self, Details, Event, Node},
        widgets::{Cursor, Ui, id},
        window,
    },
};

/// How often to look for sets and reports that something else changed.
const REFRESH: Duration = Duration::from_secs(2);

enum Request {
    Watch(bool),
    Refresh,
}

pub struct Sets {
    pub store: Store,
    listing: Arc<Mutex<Listing>>,
    requests: Sender<Request>,
    pub details: Option<Details>,
    pub schedule: Option<Schedule>,
    pub limited: bool,
    pub busy: bool,
}

impl Sets {
    pub fn new(
        store: Store,
        visible: bool,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let listing = Arc::<Mutex<Listing>>::default();
        let (requests, received) = unbounded();
        let (theirs, from) = (Arc::clone(&listing), store.clone());
        std::thread::Builder::new()
            .name("collector-sets".into())
            .spawn(move || watch(&from, &theirs, &received, visible, wake))?;
        Ok(Self {
            store,
            listing,
            requests,
            details: None,
            schedule: None,
            limited: false,
            busy: false,
        })
    }

    pub fn listing(&self) -> Listing {
        lock(&self.listing).clone()
    }

    pub fn set_visible(&self, visible: bool) {
        let _ = self.requests.send(Request::Watch(visible));
    }

    pub fn refresh(&self) {
        let _ = self.requests.send(Request::Refresh);
    }
}

fn watch(
    store: &Store,
    shared: &Mutex<Listing>,
    requests: &Receiver<Request>,
    mut visible: bool,
    wake: impl Fn(),
) {
    loop {
        if visible {
            let listing = store.list();
            let mut shared = lock(shared);
            if *shared != listing {
                *shared = listing;
                drop(shared);
                wake();
            }
        }
        let request = if visible {
            requests.recv_timeout(REFRESH)
        } else {
            requests.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match request {
            Ok(Request::Watch(on)) => visible = on,
            Ok(Request::Refresh) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// What a set records, as shown below the tree.
fn describe(set: &Profile, schedule: Option<Schedule>) -> Vec<String> {
    let counters = match set.counters.len() {
        1 => "1 counter".to_owned(),
        n => format!("{n} counters"),
    };
    let every = match set.interval_ms {
        ms if ms < 1000 => format!("{ms} ms"),
        ms => format!("{} s", ms as f64 / 1000.0),
    };
    let collect = set.collect.clone().unwrap_or_default();
    let mut limits = Vec::new();
    limits.extend(
        collect
            .duration_sec
            .map(|s| format!("after {}", format::duration(s as f64))),
    );
    limits.extend(collect.max_size_mb.map(|mb| format!("at {mb} MB")));
    let limits = match limits.is_empty() {
        true => "Runs until stopped".into(),
        false => format!("Stops {}", limits.join(" or ")),
    };
    let schedule = match schedule {
        None => "Not scheduled".into(),
        Some(s) if s.recurrence == Recurrence::Once => {
            format!("Scheduled for {}", s.start.format("%Y-%m-%d %H:%M"))
        }
        Some(s) => format!(
            "{} from {}",
            s.recurrence.name(),
            s.start.format("%Y-%m-%d %H:%M")
        ),
    };
    let mut lines = vec![format!("{counters} every {every}"), limits, schedule];
    match set.alerts.len() {
        0 => {}
        1 => lines.push("1 alert".into()),
        n => lines.push(format!("{n} alerts")),
    }
    lines.extend(set.stream.as_ref().map(|s| format!("Streams to {}", s.url)));
    lines
}

impl App {
    pub(super) fn set_sidebar(&mut self, visible: bool) {
        self.show_sidebar = visible;
        self.sets.set_visible(visible);
    }

    /// Draws the tree at the left of `rest` and takes its room.
    pub(super) fn show_tree(&mut self, ui: &mut Ui, rest: &mut Rect) -> Option<Event> {
        if !self.show_sidebar {
            return None;
        }
        // The graph keeps at least half of a narrow window.
        let most = (rest.width() * 0.4).min(420.0);
        let side = rest.cut_left(self.sidebar_width.min(most));
        ui.canvas.fill(
            Rect::new(side.right - 1.0, side.top, 1.0, side.height()),
            ui.theme().line,
        );
        let listing = self.sets.listing();
        let shown = match (self.page, &self.open_report) {
            (Page::Summary, _) => Node::Performance,
            (Page::Graph, Some(path)) if self.replay.is_some() => Node::Report(path.clone()),
            _ => Node::Monitor,
        };
        let input = sidebar::Input {
            listing: &listing,
            shown: &shown,
            details: self.sets.details.as_ref(),
            busy: self.sets.busy,
        };
        let mut place = side;
        place.right -= 1.0;
        let event = self.sidebar.show(ui, place, &input);
        let edge = Rect::new(side.right - 3.0, side.top, 6.0, side.height());
        if let Some(x) = ui.splitter(id("sidebar-edge"), edge, Cursor::Horizontal) {
            self.sidebar_width = (x - side.left).clamp(180.0, most.max(180.0));
            ui.redraw();
        }
        event
    }

    pub(super) fn handle_tree(&mut self, ui: &mut Ui, event: Event) {
        ui.redraw();
        match event {
            Event::Summary => self.show_page(Page::Summary),
            Event::Monitor => self.show_page(Page::Graph),
            Event::NewSet => self.new_set(ui),
            Event::Select(name) => self.load_details(name),
            Event::Open(path) => {
                self.show_page(Page::Graph);
                self.load_report(path);
            }
            Event::Start(name) => {
                let note = format!("{name} is recording.");
                self.set_work(name, move |store, name| store.start(name).map(|()| note));
            }
            Event::Stop(name) => {
                let note = format!("{name} stopped. Its file is under Reports.");
                self.set_work(name, move |store, name| store.stop(name).map(|()| note));
            }
            Event::Schedule(name) => {
                let (schedule, limited) = (self.sets.schedule, self.sets.limited);
                self.schedule_dialog.open(ui, name, schedule, limited);
            }
            Event::Edit(name) => {
                let store = self.sets.store.clone();
                self.in_background(move |send| send(Message::ProfileLoaded(store.load(&name))));
            }
            Event::ShowFolder(name) => {
                let folder = self.sets.store.reports(&name);
                if folder.is_dir() {
                    window::open_url(&folder.to_string_lossy());
                } else {
                    self.notify(format!("{name} has not recorded anything yet."), false);
                }
            }
            Event::Delete(name) => {
                let note = format!("{name} was deleted. Its reports were kept.");
                self.set_work(name, move |store, name| store.delete(name).map(|()| note));
            }
        }
    }

    fn new_set(&mut self, ui: &mut Ui) {
        let current = self.current_profile();
        let config = self.stream_dialog.config();
        let stream = (!config.url.is_empty()).then(|| {
            let (stream, omitted) = StreamSettings::without_secrets(config);
            // A set runs with only what is in its file.
            let config = stream.config();
            if stream.lacks_secret() {
                Err("sets cannot use a typed secret, only a variable.".into())
            } else if config.exposes_credentials() {
                Err("sets send credentials only over https.".into())
            } else {
                config.resolve().map(|_| (stream, omitted))
            }
        });
        let presets = self.presets.clone();
        self.set_dialog.open(ui, current, presets, stream);
    }

    /// Does `work` in the background and tells what came of it.
    fn set_work(
        &mut self,
        name: String,
        work: impl FnOnce(&Store, &str) -> Result<String, String> + Send + 'static,
    ) {
        self.sets.busy = true;
        let store = self.sets.store.clone();
        self.in_background(move |send| {
            let result = work(&store, &name);
            send(Message::SetDone(name, result));
        });
    }

    pub(super) fn load_details(&mut self, name: String) {
        self.sets.schedule = None;
        let store = self.sets.store.clone();
        self.in_background(move |send| {
            let details = store.load(&name).map(|set| {
                // A set can be used without its schedule being known.
                let schedule = store.scheduled(&name).ok().flatten();
                (set, schedule)
            });
            send(Message::SetLoaded(name, details));
        });
    }

    pub(super) fn details_loaded(
        &mut self,
        name: String,
        result: Result<(Profile, Option<Schedule>), String>,
    ) {
        if self.sidebar.selected_set() != Some(&name) {
            return;
        }
        let lines = match result {
            Ok((set, schedule)) => {
                self.sets.schedule = schedule;
                let collect = set.collect.clone().unwrap_or_default();
                self.sets.limited = collect.duration_sec.is_some() || collect.max_size_mb.is_some();
                describe(&set, schedule)
            }
            Err(e) => vec![e],
        };
        self.sets.details = Some(Details { name, lines });
    }

    pub(super) fn set_done(&mut self, name: String, result: Result<String, String>) {
        self.sets.busy = false;
        self.sets.refresh();
        match result {
            Ok(note) => self.notify(note, false),
            Err(e) => self.notify(e, true),
        }
        if self.sidebar.selected_set() == Some(&name) && self.sets.store.definition(&name).exists()
        {
            self.load_details(name);
        }
    }

    pub(super) fn set_created(&mut self, ui: &mut Ui, name: String, result: Result<(), String>) {
        if result.is_ok() {
            self.sets.refresh();
            self.sidebar.select(Node::Set(name.clone()));
            self.load_details(name);
        }
        self.set_dialog.finish(ui, result);
    }

    pub(super) fn set_dialogs(&mut self, ui: &mut Ui) {
        if let Some(set) = self.set_dialog.show(ui) {
            let (store, listing) = (self.sets.store.clone(), Arc::clone(&self.sets.listing));
            self.in_background(move |send| {
                let result = store.create(&set);
                // The set is selected next, so the tree has to know it by then.
                let sets = store.list();
                *lock(&listing) = sets;
                send(Message::SetCreated(set.name, result));
            });
        }
        match self.schedule_dialog.show(ui) {
            Some(schedule_dialog::Outcome::Save(name, schedule)) => {
                let note = format!("{name} is scheduled.");
                self.set_work(name, move |store, name| {
                    store.schedule(name, schedule).map(|()| note)
                });
            }
            Some(schedule_dialog::Outcome::Remove(name)) => {
                let note = format!("{name} is no longer scheduled.");
                self.set_work(name, move |store, name| {
                    store.unschedule(name).map(|()| note)
                });
            }
            None => {}
        }
    }

    fn load_report(&mut self, path: std::path::PathBuf) {
        self.in_background(move |send| send(load_report(&path)));
    }
}

fn load_report(path: &Path) -> Message {
    match super::load_log(path) {
        Message::LogLoaded(_, Ok(log)) => Message::ReportLoaded(path.to_owned(), log),
        other => other,
    }
}
