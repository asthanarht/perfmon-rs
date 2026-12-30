//! Compares the overhead of `perfmon-rs` with Windows Performance Monitor.
//!
//! Both are observed from this separate process. See the README for the method.

#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod console;
mod report;
mod scenario;
#[allow(unsafe_code)]
mod target;
#[allow(unsafe_code)]
mod trace;

use std::{
    error::Error,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    thread::{available_parallelism, sleep},
    time::{Duration, Instant},
};

use clap::Parser;

use report::{App, DiskFootprint, Measurement, ScenarioResult, Timing};
use scenario::{Scenario, Workload};
use target::{Job, Target};

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const MEGABYTE: f64 = 1_048_576.0;

/// Compare the overhead of perfmon-rs with Windows Performance Monitor
#[derive(Parser)]
#[command(version)]
struct Options {
    /// Runs of every scenario; the report shows medians
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    runs: u32,
    /// Scenarios to run
    #[arg(long, value_enum, value_delimiter = ',', default_value = "a,b,c")]
    scenarios: Vec<Scenario>,
    /// Seconds to measure CPU and memory for
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..))]
    duration: u64,
    /// Seconds to time counter collections for, in a separate launch
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(3..))]
    trace_duration: u64,
    /// Seconds to wait after a program starts before measuring it
    #[arg(long, default_value_t = 5)]
    warmup: u64,
    /// Seconds to wait after a program is stopped
    #[arg(long, default_value_t = 5)]
    cooldown: u64,
    /// Raw process telemetry; the report and polling times are written beside it
    #[arg(long, default_value = "benchmark_results.csv")]
    output: PathBuf,
    /// Benchmark this executable instead of building one
    #[arg(long)]
    perfmon_rs: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run(&Options::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: &Options) -> Result<()> {
    target::prepare_observer();
    target::check_unlocked()?;
    if target::on_battery() {
        eprintln!("warning: running on battery, so results will vary more");
    }
    let rust_exe = match &options.perfmon_rs {
        Some(path) => path.canonicalize()?,
        None => build()?,
    };
    let system = Path::new(&std::env::var("SystemRoot")?).join("System32");
    let size = |path: &Path| -> Result<u64> { Ok(fs::metadata(path)?.len()) };
    let mut disk = DiskFootprint {
        native: 0,
        rust: size(&rust_exe)?,
    };
    for file in ["perfmon.exe", "mmc.exe", "pdh.dll"] {
        disk.native += size(&system.join(file))?;
    }

    let settings = Settings::new()?;
    let mut bench = Bench {
        options,
        job: Job::new()?,
        cores: available_parallelism()?.get() as f64,
        telemetry: csv(
            &options.output,
            "run,scenario,app,elapsed_ms,private_working_set_bytes,working_set_bytes,\
             commit_bytes,cpu_time_ms,cpu_percent,cycles",
        )?,
        polls: csv(
            &beside(&options.output, "_polls.csv"),
            "run,scenario,app,elapsed_ms,interval_ms",
        )?,
    };
    let mut prepared = Vec::new();
    for &scenario in &options.scenarios {
        let workload = Workload::new(scenario)?;
        let console = settings.file(&format!("{}.msc", scenario.id()));
        let profile = settings.file(&format!("{}.toml", scenario.id()));
        console::write_console(&workload, &console)?;
        workload.write_profile(&profile)?;
        let native = vec![text(&system.join("mmc.exe"))?, text(&console)?];
        let rust = vec![text(&rust_exe)?, "--profile".into(), text(&profile)?];
        let result = ScenarioResult {
            scenario,
            interval_ms: workload.interval_ms,
            counters: workload.counters.len(),
            native: Vec::new(),
            rust: Vec::new(),
        };
        prepared.push((result, native, rust));
    }

    for run in 1..=options.runs {
        for (result, native, rust) in &mut prepared {
            // Taking turns to go first cancels out any effect of the order.
            let mut order = [App::Native, App::Rust];
            if run % 2 == 0 {
                order.reverse();
            }
            for app in order {
                let (command, measurements) = match app {
                    App::Native => (&*native, &mut result.native),
                    App::Rust => (&*rust, &mut result.rust),
                };
                let id = result.scenario.id();
                eprint!("run {run}, scenario {id}, {:<11} ", app.name());
                target::check_unlocked()?;
                let label = format!("{run},{id},{}", app.name());
                let measured = bench
                    .measure(&label, command, result.interval_ms)
                    .map_err(|e| format!("{}: {e}", app.name()))?;
                eprintln!(
                    "{:6.1} MB private, {:6.3}% CPU, every {:.1} ms",
                    measured.private_working_set_mb,
                    measured.cpu_average,
                    measured.timing.interval_ms
                );
                measurements.push(measured);
            }
        }
    }

    let results: Vec<_> = prepared.into_iter().map(|(result, ..)| result).collect();
    let environment = format!(
        "Median of {} run{} of {} s on Windows {}, {}, {} logical processors.",
        options.runs,
        if options.runs == 1 { "" } else { "s" },
        options.duration,
        windows_build()?,
        std::env::consts::ARCH,
        bench.cores
    );
    let report = report::markdown(&environment, &results, &disk);
    fs::write(beside(&options.output, ".md"), &report)?;
    println!("{report}");
    Ok(())
}

struct Bench<'a> {
    options: &'a Options,
    job: Job,
    cores: f64,
    telemetry: BufWriter<File>,
    polls: BufWriter<File>,
}

impl Bench<'_> {
    fn measure(
        &mut self,
        label: &str,
        command: &[String],
        interval_ms: u32,
    ) -> Result<Measurement> {
        let mut measurement = self.observe(label, command)?;
        self.cool_down();
        let trace = trace::record(
            &self.job,
            command,
            Duration::from_secs(self.options.warmup),
            Duration::from_secs(self.options.trace_duration),
        )?;
        self.cool_down();
        for pair in trace.graph.windows(2) {
            let (at, gap) = (millis(pair[1]), millis(pair[1] - pair[0]));
            writeln!(self.polls, "{label},{at:.3},{gap:.3}")?;
        }
        self.polls.flush()?;
        measurement.first_sample_ms = millis(trace.first);
        measurement.timing = Timing::new(&trace.graph, f64::from(interval_ms))
            .ok_or("no counter collections were seen")?;
        Ok(measurement)
    }

    /// Samples CPU and memory every 250 ms, with nothing attached.
    fn observe(&mut self, label: &str, command: &[String]) -> Result<Measurement> {
        let mut target = Target::launch(&self.job, command, 0)?;
        let (window, startup) = target.wait_until_responsive()?;
        target::place(window)?;
        sleep(Duration::from_secs(self.options.warmup));

        let start = Instant::now();
        let first = target.usage()?;
        let mut previous = (start, first);
        let mut last = previous;
        let (mut private, mut commit, mut peak) = (Vec::new(), Vec::new(), 0f64);
        let samples = self.options.duration * 1000 / SAMPLE_INTERVAL.as_millis() as u64;
        for sample in 1..=samples as u32 {
            sleep((start + SAMPLE_INTERVAL * sample).saturating_duration_since(Instant::now()));
            if target.has_exited()? {
                return Err("the program exited while being measured".into());
            }
            last = (Instant::now(), target.usage()?);
            let (at, usage) = last;
            let cpu = self.percent(usage.cpu - previous.1.cpu, at - previous.0);
            peak = peak.max(cpu);
            private.push(usage.private_working_set as f64 / MEGABYTE);
            commit.push(usage.commit as f64 / MEGABYTE);
            writeln!(
                self.telemetry,
                "{label},{:.1},{},{},{},{:.3},{cpu:.3},{}",
                millis(at - start),
                usage.private_working_set,
                usage.working_set,
                usage.commit,
                millis(usage.cpu - first.cpu),
                usage.cycles - first.cycles,
            )?;
            previous = last;
        }
        self.telemetry.flush()?;
        target.terminate()?;

        let elapsed = last.0 - start;
        Ok(Measurement {
            startup_ms: millis(startup),
            private_working_set_mb: report::median(private),
            commit_mb: report::median(commit),
            cpu_average: self.percent(last.1.cpu - first.cpu, elapsed),
            cpu_peak: peak,
            megacycles_per_second: (last.1.cycles - first.cycles) as f64
                / 1e6
                / elapsed.as_secs_f64(),
            ..Default::default()
        })
    }

    /// CPU time as a share of all logical processors.
    fn percent(&self, cpu: Duration, elapsed: Duration) -> f64 {
        cpu.as_secs_f64() / elapsed.as_secs_f64() / self.cores * 100.0
    }

    fn cool_down(&self) {
        sleep(Duration::from_secs(self.options.cooldown));
    }
}

/// A temporary directory for the generated settings, removed on drop.
struct Settings(PathBuf);

impl Settings {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("perfmon-bench-{}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Builds `perfmon-rs` with the release profile and returns its path.
fn build() -> Result<PathBuf> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\..");
    let target = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .ok_or("cannot tell where to build perfmon-rs; use --perfmon-rs")?
        .to_owned();
    let status = Command::new("cargo")
        .args(["build", "--release", "--package", "perfmon-ui"])
        .arg("--target-dir")
        .arg(&target)
        .current_dir(workspace)
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("building perfmon-rs failed".into());
    }
    Ok(target.join(r"release\perfmon-rs.exe"))
}

fn windows_build() -> Result<String> {
    let output = Command::new("cmd").args(["/c", "ver"]).output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text
        .trim()
        .trim_end_matches(']')
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .to_owned())
}

fn csv(path: &Path, header: &str) -> Result<BufWriter<File>> {
    let file = File::create(path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let mut writer = BufWriter::new(file);
    writeln!(writer, "{header}")?;
    Ok(writer)
}

/// `results.csv` with its extension replaced by `suffix`.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(suffix);
    path.with_file_name(name)
}

fn text(path: &Path) -> Result<String> {
    let text = path.to_str().ok_or("a path is not valid Unicode")?;
    Ok(text.trim_start_matches(r"\\?\").to_owned())
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
