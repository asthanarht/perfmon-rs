//! What happens when an alert goes off: notifications, commands, and picking
//! the ones to push to a URL.

use std::{
    collections::HashMap,
    fmt::Display,
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
    time::Duration,
};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use perfmon_pdh::{Alert, Condition, Resource, Snapshot};

use crate::{format, notification::Notifier, profile::AlertSettings};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// How long the icon stays after a notification, which goes with it.
const ICON_LIFETIME: Duration = Duration::from_secs(10);

/// Alert settings that can be changed while a collector runs.
#[derive(Clone, Default)]
pub struct AlertActions(Arc<Mutex<Vec<AlertSettings>>>);

impl AlertActions {
    pub fn set(&self, settings: Vec<AlertSettings>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = settings;
    }

    fn matching(&self, alert: &Alert) -> Vec<AlertSettings> {
        let settings = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let matching = settings.iter().filter(|s| s.rule() == *alert.rule);
        matching.cloned().collect()
    }
}

/// Alerts seen for the first time.
#[derive(Default)]
pub struct News {
    pub alerts: Vec<Arc<Alert>>,
    /// Those of `alerts` to send to a URL at once.
    pub push: Vec<Arc<Alert>>,
}

/// Follows a collector's snapshots and acts on new alerts. The work is done on
/// a thread of its own, which starts with the first alert that needs it.
pub struct AlertWatch {
    actions: AlertActions,
    seen: u64,
    failed: Arc<dyn Fn(String) + Send + Sync>,
    runner: Option<(Sender<Task>, JoinHandle<()>)>,
}

enum Task {
    Notify(Arc<Alert>),
    Run(Arc<Alert>, String),
}

impl AlertWatch {
    /// `failed` is told when a command cannot be started.
    pub fn new(actions: AlertActions, failed: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            actions,
            seen: 0,
            failed: Arc::new(failed),
            runner: None,
        }
    }

    pub fn check(&mut self, snapshot: &Snapshot) -> News {
        let mut news = News::default();
        for alert in snapshot.alerts.iter().filter(|a| a.number > self.seen) {
            news.alerts.push(Arc::clone(alert));
        }
        for alert in &news.alerts {
            self.seen = self.seen.max(alert.number);
            let settings = self.actions.matching(alert);
            if settings.iter().any(|s| s.push) {
                news.push.push(Arc::clone(alert));
            }
            if settings.iter().any(|s| s.notify) {
                self.start(Task::Notify(Arc::clone(alert)));
            }
            for setting in settings.into_iter().filter(|s| s.trusted) {
                if let Some(command) = setting.command {
                    self.start(Task::Run(Arc::clone(alert), command));
                }
            }
        }
        news
    }

    fn start(&mut self, task: Task) {
        let (tasks, _) = self.runner.get_or_insert_with(|| {
            let (tasks, received) = unbounded();
            let failed = Arc::clone(&self.failed);
            (tasks, thread::spawn(move || work(&received, &*failed)))
        });
        let _ = tasks.send(task);
    }
}

impl Drop for AlertWatch {
    fn drop(&mut self) {
        if let Some((tasks, thread)) = self.runner.take() {
            drop(tasks);
            // Finishes what was asked for, without waiting for the commands.
            let _ = thread.join();
        }
    }
}

fn work(tasks: &Receiver<Task>, failed: &dyn Fn(String)) {
    let mut notifier: Option<Notifier> = None;
    let mut running: HashMap<String, Child> = HashMap::new();
    loop {
        let task = if notifier.is_some() {
            tasks.recv_timeout(ICON_LIFETIME)
        } else {
            tasks.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match task {
            Ok(Task::Notify(alert)) => {
                if notifier.is_none() {
                    notifier = Notifier::new().ok();
                }
                if let Some(notifier) = &mut notifier {
                    notifier.show(&title(&alert), &details(&alert));
                }
            }
            Ok(Task::Run(alert, command)) => {
                let busy = |child: &mut Child| matches!(child.try_wait(), Ok(None));
                // A slow command must not pile up while a value goes to and fro.
                if running.get_mut(&command).is_some_and(busy) {
                    continue;
                }
                match prepare(&command, &alert).and_then(|mut c| c.spawn()) {
                    Ok(child) => {
                        running.insert(command, child);
                    }
                    Err(e) => failed(format!("Could not run \"{command}\" for an alert: {e}")),
                }
            }
            Err(RecvTimeoutError::Timeout) => notifier = None,
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Splits off the program, and passes on the rest as it was written.
fn prepare(text: &str, alert: &Alert) -> std::io::Result<Command> {
    let text = text.trim();
    let (program, arguments) = match text.strip_prefix('"').and_then(|t| t.split_once('"')) {
        Some(parts) => parts,
        None => text.split_once(' ').unwrap_or((text, "")),
    };
    if program.is_empty() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut command = Command::new(program);
    command.raw_arg(arguments.trim());
    let condition = match alert.rule.condition {
        Condition::Above => "above",
        Condition::Below => "below",
    };
    let mut set = |name: &str, value: &dyn Display| {
        command.env(name, value.to_string());
    };
    set("PERFMON_COUNTER", &alert.path);
    set("PERFMON_VALUE", &alert.value);
    set("PERFMON_CONDITION", &condition);
    set("PERFMON_THRESHOLD", &alert.rule.threshold);
    set("PERFMON_TIME", &format::date_time(alert.t));
    // Always set, so that a script never sees the values of someone else.
    let (pid, name) = match &alert.process {
        Some(process) => (process.pid.to_string(), process.name.as_str()),
        None => (String::new(), ""),
    };
    set("PERFMON_PID", &pid);
    set("PERFMON_PROCESS", &name);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

/// Such as "Available MBytes below 500".
pub fn title(alert: &Alert) -> String {
    let side = match alert.rule.condition {
        Condition::Above => "above",
        Condition::Below => "below",
    };
    format!(
        "{} {side} {}",
        alert.path.counter,
        format::plain(alert.rule.threshold)
    )
}

/// The counter, its value, and the process behind it.
pub fn details(alert: &Alert) -> String {
    let mut text = format!("{} is {}", alert.path, format::number(alert.value));
    if let Some(process) = &alert.process {
        let resource = Resource::for_counter(&alert.path.object, &alert.path.counter);
        text.push_str(&format!(
            "\n{} uses the most {}: {}",
            process.name,
            match resource {
                Resource::Cpu => "CPU",
                Resource::Memory => "memory",
                Resource::Io => "I/O",
            },
            format::usage(process, resource)
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use perfmon_pdh::SeriesId;

    use super::*;

    #[test]
    fn runs_only_trusted_commands_once_per_alert() {
        let folder = std::env::temp_dir().join(format!("perfmon-alert-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let script = folder.join("a script.cmd");
        let output = folder.join("out.txt");
        std::fs::write(&script, "@echo %PERFMON_VALUE%,%PERFMON_PID%,%1>>%2\r\n").unwrap();
        let mut settings = AlertSettings {
            counter: r"\Memory\Pages/sec".parse().unwrap(),
            condition: Condition::Above,
            threshold: 5.0,
            samples: 1,
            notify: false,
            push: true,
            command: Some(format!("\"{}\" x {}", script.display(), output.display())),
            trusted: false,
        };
        let alert = |number| {
            Arc::new(Alert {
                number,
                rule: Arc::new(settings.rule()),
                series: SeriesId(1),
                path: settings.counter.clone(),
                t: 0.0,
                value: 6.5,
                process: None,
            })
        };
        let mut snapshot = Snapshot {
            alerts: vec![alert(1)],
            ..Default::default()
        };
        let second = alert(2);
        let actions = AlertActions::default();
        actions.set(vec![settings.clone()]);
        let mut watch = AlertWatch::new(actions.clone(), |e| panic!("{e}"));
        assert_eq!(watch.check(&snapshot).push.len(), 1);
        settings.trusted = true;
        actions.set(vec![settings]);
        snapshot.alerts.push(second);
        assert_eq!(watch.check(&snapshot).alerts.len(), 1);
        assert_eq!(watch.check(&snapshot).alerts.len(), 0);
        let started = Instant::now();
        let text = loop {
            match std::fs::read_to_string(&output) {
                Ok(text) if !text.is_empty() => break text,
                _ if started.elapsed() > Duration::from_secs(10) => panic!("nothing was run"),
                _ => thread::sleep(Duration::from_millis(20)),
            }
        };
        assert_eq!(text.trim(), "6.5,,x");
        drop(watch);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
