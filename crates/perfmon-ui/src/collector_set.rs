//! User defined data collector sets: definitions to record from, the
//! background processes doing so, their schedules, and what they recorded.
//!
//! Everything lives in files, so that a recording outlives the window that
//! started it and any window can see it.

use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use chrono::{Datelike, NaiveDateTime};

use crate::{
    format, package,
    profile::{CollectSettings, Profile},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const FILE_SHARE_READ: u32 = 1;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
const DELETE: u32 = 0x0001_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
/// How long a new process gets to say that it is recording.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// The folder that holds the sets and their reports.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub sets: Vec<SetInfo>,
    /// By the set that recorded them, newest first.
    pub reports: Vec<(String, Vec<PathBuf>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SetInfo {
    pub name: String,
    pub running: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recurrence {
    Once,
    Hourly,
    #[default]
    Daily,
    Weekly,
}

impl Recurrence {
    pub const ALL: [Self; 4] = [Self::Once, Self::Hourly, Self::Daily, Self::Weekly];

    pub fn name(self) -> &'static str {
        match self {
            Self::Once => "Once",
            Self::Hourly => "Hourly",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Schedule {
    /// Local time.
    pub start: NaiveDateTime,
    pub recurrence: Recurrence,
}

/// Proof that this process is the one recording a set. Windows removes the
/// file behind it when the process ends, however it does.
pub struct Run {
    _marker: File,
    stop: PathBuf,
    pub output: PathBuf,
}

impl Run {
    /// Whether someone asked for the recording to end.
    pub fn should_stop(&self) -> bool {
        self.stop.exists()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.stop);
    }
}

/// `name` without characters Windows forbids in file names.
pub fn file_name(name: &str) -> String {
    let clean = |c: char| {
        if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
            '-'
        } else {
            c
        }
    };
    let name: String = name.chars().map(clean).collect();
    name.trim_matches([' ', '.']).to_owned()
}

impl Store {
    pub fn open() -> Result<Self, String> {
        Ok(Self {
            root: package::data_folder(&local_app_data()?),
        })
    }

    fn sets(&self) -> PathBuf {
        self.root.join("collector-sets")
    }

    /// The folder with what `name` recorded.
    pub fn reports(&self, name: &str) -> PathBuf {
        self.root.join("reports").join(file_name(name))
    }

    /// A file that belongs to the set `name`.
    fn file(&self, name: &str, extension: &str) -> PathBuf {
        let name = file_name(name);
        self.sets().join(format!("{name}.{extension}"))
    }

    pub fn definition(&self, name: &str) -> PathBuf {
        self.file(name, "toml")
    }

    pub fn load(&self, name: &str) -> Result<Profile, String> {
        let path = self.definition(name);
        Profile::load(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Adds a set under a name that is not taken yet.
    pub fn create(&self, profile: &Profile) -> Result<(), String> {
        let name = file_name(&profile.name);
        if name.is_empty() || name != profile.name {
            return Err("Choose a name without any of < > : \" / \\ | ? *".into());
        }
        let path = self.definition(&name);
        if path.exists() {
            return Err(format!("There already is a set called {name}."));
        }
        let saved = fs::create_dir_all(self.sets()).map_err(|e| e.to_string());
        saved
            .and_then(|()| profile.save(&path).map_err(|e| e.to_string()))
            .map_err(|e| format!("Could not save the set: {e}"))
    }

    /// Removes the definition and its schedule, but not the reports.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        if self.is_running(name) {
            return Err(format!("{name} is recording. Stop it first."));
        }
        self.unschedule(name)?;
        let _ = fs::remove_file(self.file(name, "log"));
        fs::remove_file(self.definition(name)).map_err(|e| format!("Could not delete {name}: {e}"))
    }

    pub fn list(&self) -> Listing {
        let mut sets: Vec<_> = files(&self.sets())
            .filter(|path| has_extension(path, &["toml"]))
            .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
            .map(|name| SetInfo {
                running: self.is_running(&name),
                name,
            })
            .collect();
        sets.sort_by_key(|s| s.name.to_lowercase());
        let unfinished: Vec<_> = sets
            .iter()
            .filter(|s| s.running)
            .filter_map(|s| self.running_output(&s.name))
            .collect();
        let mut reports = Vec::new();
        for folder in files(&self.root.join("reports")).filter(|p| p.is_dir()) {
            let mut found: Vec<_> = files(&folder)
                .filter(|path| has_extension(path, &["csv", "json", "blg"]))
                .filter(|path| !unfinished.contains(path))
                .collect();
            // Names end in the time, but others may have been put here.
            found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
            if let Some(name) = folder.file_name().filter(|_| !found.is_empty()) {
                reports.push((name.to_string_lossy().into_owned(), found));
            }
        }
        reports.sort_by_key(|(name, _)| name.to_lowercase());
        Listing { sets, reports }
    }

    /// Whether some process is recording the set.
    pub fn is_running(&self, name: &str) -> bool {
        let marker = self.file(name, "running");
        // The process holds the file so that nobody can delete it. A power
        // failure can leave one behind that nobody holds.
        marker.exists() && fs::remove_file(&marker).is_err() && marker.exists()
    }

    fn running_output(&self, name: &str) -> Option<PathBuf> {
        let text = fs::read_to_string(self.file(name, "running")).ok()?;
        Some(PathBuf::from(text.lines().nth(1)?))
    }

    /// Makes this the process that records the set.
    pub fn begin(&self, name: &str, collect: &CollectSettings) -> Result<Run, String> {
        let failed = |e: std::io::Error| format!("could not start recording {name}: {e}");
        if self.is_running(name) {
            return Err(format!("{name} is already being recorded"));
        }
        let mut marker = OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_WRITE | DELETE)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(self.file(name, "running"))
            .map_err(|e| match e.kind() {
                ErrorKind::AlreadyExists => format!("{name} is already being recorded"),
                _ => failed(e),
            })?;
        let folder = self.reports(name);
        fs::create_dir_all(&folder).map_err(failed)?;
        let (stamp, extension) = (format::file_stamp(), collect.format.extension());
        let output = folder.join(format!("{}-{stamp}.{extension}", file_name(name)));
        let text = format!("{}\n{}\n", std::process::id(), output.display());
        marker.write_all(text.as_bytes()).map_err(failed)?;
        let stop = self.file(name, "stop");
        let _ = fs::remove_file(&stop);
        Ok(Run {
            _marker: marker,
            stop,
            output,
        })
    }

    /// Starts recording in a process of its own, and waits until it does.
    pub fn start(&self, name: &str) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("Could not start {name}: {e}");
        if self.is_running(name) {
            return Err(format!("{name} is already being recorded."));
        }
        let log = self.file(name, "log");
        let mut child = Command::new(std::env::current_exe().map_err(failed)?)
            .args(["--headless", "--collector-set", name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&log).map_err(failed)?)
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(failed)?;
        let started = Instant::now();
        while !self.is_running(name) {
            if let Some(status) = child.try_wait().map_err(failed)? {
                if status.success() {
                    break;
                }
                let text = fs::read_to_string(&log).unwrap_or_default();
                let reason = text.lines().last().unwrap_or("it ended at once");
                let reason = reason.trim_start_matches("error: ");
                return Err(format!("Could not start {name}: {reason}"));
            }
            if started.elapsed() > START_TIMEOUT {
                return Err(format!("{name} is taking long to start."));
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// Asks the recording process to finish its file and end.
    pub fn stop(&self, name: &str) -> Result<(), String> {
        if !self.is_running(name) {
            return Ok(());
        }
        fs::write(self.file(name, "stop"), "").map_err(|e| format!("Could not stop {name}: {e}"))
    }

    pub fn schedule(&self, name: &str, schedule: Schedule) -> Result<(), String> {
        let program = package::stable_program(&local_app_data()?).map_err(|e| e.to_string())?;
        let xml = task_xml(&program, name, schedule);
        let bytes: Vec<u8> = std::iter::once(0xfeff)
            .chain(xml.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        let file = self.file(name, "task.xml");
        fs::write(&file, bytes).map_err(|e| e.to_string())?;
        let path = file.display().to_string();
        let result = schtasks(&["/Create", "/TN", &task_name(name), "/XML", &path, "/F"]);
        let _ = fs::remove_file(&file);
        check(&result?)
    }

    pub fn unschedule(&self, name: &str) -> Result<(), String> {
        if self.scheduled(name)?.is_none() {
            return Ok(());
        }
        check(&schtasks(&["/Delete", "/TN", &task_name(name), "/F"])?)
    }

    /// When the set is due to be recorded, if it is.
    pub fn scheduled(&self, name: &str) -> Result<Option<Schedule>, String> {
        let output = schtasks(&["/Query", "/TN", &task_name(name), "/XML"])?;
        if !output.status.success() {
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(parse_task(&text.replace('\0', "")))
    }
}

fn local_app_data() -> Result<PathBuf, String> {
    let local = std::env::var_os("LOCALAPPDATA").filter(|p| !p.is_empty());
    Ok(local.ok_or("LOCALAPPDATA is not set")?.into())
}

fn files(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten();
    entries.filter_map(|entry| Some(entry.ok()?.path()))
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    wanted.iter().any(|w| extension.eq_ignore_ascii_case(w))
}

fn task_name(name: &str) -> String {
    format!(r"\perfmon-rs\{}", file_name(name))
}

fn schtasks(arguments: &[&str]) -> Result<Output, String> {
    Command::new("schtasks.exe")
        .args(arguments)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Could not run schtasks.exe: {e}"))
}

fn check(output: &Output) -> Result<(), String> {
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim().trim_start_matches("ERROR: ");
    Err(format!("Windows did not accept the schedule: {text}"))
}

const TIME: &str = "%Y-%m-%dT%H:%M:%S";

/// The task in the format of Task Scheduler. Unlike the switches of
/// `schtasks`, it does not depend on the user's date format.
fn task_xml(program: &Path, name: &str, schedule: Schedule) -> String {
    let start = schedule.start.format(TIME);
    let boundary = format!("<StartBoundary>{start}</StartBoundary>");
    let trigger = match schedule.recurrence {
        Recurrence::Once => format!("<TimeTrigger>{boundary}</TimeTrigger>"),
        Recurrence::Hourly => format!(
            "<TimeTrigger><Repetition><Interval>PT1H</Interval></Repetition>\
             {boundary}</TimeTrigger>"
        ),
        Recurrence::Daily => format!(
            "<CalendarTrigger>{boundary}<ScheduleByDay>\
             <DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>"
        ),
        Recurrence::Weekly => {
            const DAYS: [&str; 7] = [
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ];
            let day = DAYS[schedule.start.weekday().num_days_from_monday() as usize];
            format!(
                "<CalendarTrigger>{boundary}<ScheduleByWeek><WeeksInterval>1</WeeksInterval>\
                 <DaysOfWeek><{day} /></DaysOfWeek></ScheduleByWeek></CalendarTrigger>"
            )
        }
    };
    // conhost keeps the console of the process from flashing up.
    let arguments = format!(
        "--headless \"{}\" --headless --collector-set \"{name}\"",
        program.display()
    );
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Records the perfmon-rs data collector set "{}"</Description></RegistrationInfo>
  <Triggers>{trigger}</Triggers>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions><Exec><Command>conhost.exe</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>
"#,
        escape(name),
        escape(&arguments)
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn parse_task(xml: &str) -> Option<Schedule> {
    let (_, rest) = xml.split_once("<StartBoundary>")?;
    let (start, _) = rest.split_once("</StartBoundary>")?;
    let start = NaiveDateTime::parse_from_str(start.trim().get(..19)?, TIME).ok()?;
    let recurrence = if xml.contains("<ScheduleByDay>") {
        Recurrence::Daily
    } else if xml.contains("<ScheduleByWeek>") {
        Recurrence::Weekly
    } else if xml.contains("<Repetition>") {
        Recurrence::Hourly
    } else {
        Recurrence::Once
    };
    Some(Schedule { start, recurrence })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_file_names() {
        assert_eq!(file_name(".NET / Memory"), "NET - Memory");
        assert_eq!(file_name("General System"), "General System");
    }

    #[test]
    fn follows_a_recording_from_start_to_report() {
        let root = std::env::temp_dir().join(format!("perfmon-sets-{}", std::process::id()));
        let store = Store { root: root.clone() };
        let mut profile = Profile::preset("general").unwrap();
        profile.name = "My set".into();
        store.create(&profile).unwrap();
        assert!(store.create(&profile).is_err());
        assert_eq!(store.load("My set").unwrap(), profile);

        let run = store.begin("My set", &CollectSettings::default()).unwrap();
        fs::write(&run.output, "x").unwrap();
        assert!(store.begin("My set", &CollectSettings::default()).is_err());
        assert!(store.delete("My set").is_err());
        let listing = store.list();
        assert!(listing.sets[0].running && listing.reports.is_empty());
        assert!(!run.should_stop());
        store.stop("My set").unwrap();
        assert!(run.should_stop());

        let output = run.output.clone();
        drop(run);
        let listing = store.list();
        assert!(!listing.sets[0].running);
        assert_eq!(listing.reports, [("My set".to_owned(), vec![output])]);
        // What a power failure leaves behind does not count.
        fs::write(store.file("My set", "running"), "1\n").unwrap();
        assert!(!store.is_running("My set"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_back_schedules() {
        let start = NaiveDateTime::parse_from_str("2026-03-01T02:30:00", TIME).unwrap();
        for recurrence in Recurrence::ALL {
            let schedule = Schedule { start, recurrence };
            let xml = task_xml(Path::new(r"C:\a b\p.exe"), "R&D", schedule);
            assert_eq!(parse_task(&xml), Some(schedule));
            assert!(xml.contains(
                r"--headless &quot;C:\a b\p.exe&quot; --headless --collector-set &quot;R&amp;D&quot;"
            ));
        }
    }
}
