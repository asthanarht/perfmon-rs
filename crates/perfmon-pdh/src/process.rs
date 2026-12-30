//! Per-process CPU, memory and I/O sampling for spike attribution.

use std::{collections::HashMap, time::Instant};

use serde::{Deserialize, Serialize};
use windows::{
    Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation},
    Win32::{
        Foundation::STATUS_INFO_LENGTH_MISMATCH,
        System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION,
    },
};

const TOP_N: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Resource {
    Cpu,
    Memory,
    Io,
}

impl Resource {
    /// Guesses which resource best explains movement in a counter.
    pub fn for_counter(object: &str, counter: &str) -> Self {
        let text = format!("{object} {counter}").to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
        if has(&[
            "disk", "network", "tcp", "udp", "i/o", "io ", "read", "write",
        ]) {
            Self::Io
        } else if has(&[
            "memory",
            "page",
            "paging",
            "working set",
            "heap",
            "bytes",
            " gc",
        ]) {
            Self::Memory
        } else {
            Self::Cpu
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessUsage {
    pub pid: u32,
    pub name: String,
    /// Share of total machine CPU capacity, 0-100.
    pub cpu_percent: f64,
    pub working_set_bytes: u64,
    /// All read, write and control I/O: Windows does not split out disk here.
    pub io_bytes_per_sec: f64,
}

/// The heaviest processes at one collector tick.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessTick {
    pub t: f64,
    pub top_cpu: Vec<ProcessUsage>,
    pub top_memory: Vec<ProcessUsage>,
    pub top_io: Vec<ProcessUsage>,
    pub process_count: usize,
}

impl ProcessTick {
    pub fn top(&self, resource: Resource) -> &[ProcessUsage] {
        match resource {
            Resource::Cpu => &self.top_cpu,
            Resource::Memory => &self.top_memory,
            Resource::Io => &self.top_io,
        }
    }
}

#[derive(Clone, Copy)]
struct Totals {
    created: u64,
    cpu_100ns: u64,
    io_bytes: u64,
}

/// One process as Windows reports it, named by a slice of the listing.
struct Row<'a> {
    pid: u32,
    name: &'a [u16],
    totals: Totals,
    usage: Usage,
}

#[derive(Clone, Copy, Default)]
struct Usage {
    cpu_percent: f64,
    working_set_bytes: u64,
    io_bytes_per_sec: f64,
}

/// Computes usage from the difference between consecutive samples.
pub struct ProcessSampler {
    previous: HashMap<u32, Totals>,
    previous_at: Option<Instant>,
    cpus: f64,
    /// Bytes to offer Windows for the next listing.
    listing_size: usize,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    pub fn new() -> Self {
        Self {
            previous: HashMap::new(),
            previous_at: None,
            cpus: std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64),
            listing_size: 1 << 20,
        }
    }

    /// Samples every process. The first call only sets the baseline, and
    /// returns `None`, as does any failure to list processes.
    pub fn sample(&mut self, t: f64) -> Option<ProcessTick> {
        let listing = list_processes(&mut self.listing_size)?;
        let mut rows = parse(&listing);
        let now = Instant::now();
        let elapsed = self
            .previous_at
            .replace(now)
            .map(|before| (now - before).as_secs_f64())
            .filter(|secs| *secs > 0.0);

        for row in &mut rows {
            // Matching creation times guards against recycled PIDs.
            let before = self
                .previous
                .get(&row.pid)
                .filter(|p| p.created == row.totals.created);
            if let (Some(before), Some(secs)) = (before, elapsed) {
                let cpu = row.totals.cpu_100ns.saturating_sub(before.cpu_100ns) as f64 / 1e7;
                let io = row.totals.io_bytes.saturating_sub(before.io_bytes) as f64;
                row.usage.cpu_percent = cpu / secs / self.cpus * 100.0;
                row.usage.io_bytes_per_sec = io / secs;
            }
        }
        self.previous.clear();
        self.previous
            .extend(rows.iter().map(|row| (row.pid, row.totals)));
        elapsed?;
        Some(ProcessTick {
            t,
            top_cpu: top_by(&mut rows, |u| u.cpu_percent),
            top_memory: top_by(&mut rows, |u| u.working_set_bytes as f64),
            top_io: top_by(&mut rows, |u| u.io_bytes_per_sec),
            process_count: rows.len(),
        })
    }
}

fn top_by(rows: &mut [Row], key: impl Fn(&Usage) -> f64) -> Vec<ProcessUsage> {
    rows.sort_unstable_by(|a, b| key(&b.usage).total_cmp(&key(&a.usage)));
    rows.iter()
        .take(TOP_N)
        .filter(|row| key(&row.usage) > 0.0)
        .map(|row| ProcessUsage {
            pid: row.pid,
            name: String::from_utf16_lossy(row.name),
            cpu_percent: row.usage.cpu_percent,
            working_set_bytes: row.usage.working_set_bytes,
            io_bytes_per_sec: row.usage.io_bytes_per_sec,
        })
        .collect()
}

/// Fetches every process in one call, which costs a small fraction of opening
/// each one, and also covers processes that may not be opened. The buffer is
/// `u64` so that the records in it are aligned.
fn list_processes(size: &mut usize) -> Option<Vec<u64>> {
    // More processes may start between learning the size and using it.
    for _ in 0..4 {
        let mut buffer = vec![0_u64; size.div_ceil(8)];
        let mut needed = 0;
        // SAFETY: the buffer is writable for the length passed, and `needed`
        // is a writable local.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast(),
                u32::try_from(buffer.len() * 8).ok()?,
                &mut needed,
            )
        };
        if status.is_ok() {
            return Some(buffer);
        }
        if status != STATUS_INFO_LENGTH_MISMATCH {
            return None;
        }
        *size = (needed as usize).max(*size) + (128 << 10);
    }
    None
}

fn parse(listing: &[u64]) -> Vec<Row<'_>> {
    let bytes = size_of_val(listing);
    let base = listing.as_ptr().cast::<u8>();
    let mut rows = Vec::with_capacity(512);
    let mut offset = 0;
    while offset + size_of::<SYSTEM_PROCESS_INFORMATION>() <= bytes {
        // SAFETY: the record lies within the buffer, as just checked, and any
        // bit pattern is valid for its integer and raw pointer fields.
        let record: SYSTEM_PROCESS_INFORMATION = unsafe {
            base.add(offset)
                .cast::<SYSTEM_PROCESS_INFORMATION>()
                .read_unaligned()
        };
        let pid = record.UniqueProcessId.0 as usize as u32;
        // PID 0 is the idle process, not a consumer.
        if pid != 0 {
            // The SDK marks these fields reserved, but their layout has been
            // the same since Windows Vista: creation, user and kernel time
            // here, and bytes read, written and otherwise moved in the last
            // three I/O counters.
            let time = |at: usize| {
                let field = record.Reserved1[at..at + 8].try_into();
                u64::from_ne_bytes(field.expect("eight bytes"))
            };
            let start = (record.ImageName.Buffer.0 as usize).wrapping_sub(base as usize);
            let length = usize::from(record.ImageName.Length);
            let inside =
                start % 2 == 0 && start.checked_add(length).is_some_and(|end| end <= bytes);
            let name = if inside {
                // SAFETY: the name lies within the buffer, is aligned for
                // `u16`, and is borrowed for as long as the buffer is.
                unsafe { std::slice::from_raw_parts(base.add(start).cast(), length / 2) }
            } else {
                &[]
            };
            rows.push(Row {
                pid,
                name,
                totals: Totals {
                    created: time(24),
                    cpu_100ns: time(32) + time(40),
                    io_bytes: record.Reserved7[3..].iter().map(|v| *v as u64).sum(),
                },
                usage: Usage {
                    working_set_bytes: record.WorkingSetSize as u64,
                    ..Usage::default()
                },
            });
        }
        if record.NextEntryOffset == 0 {
            break;
        }
        offset += record.NextEntryOffset as usize;
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn attributes_cpu_to_a_busy_process() {
        let mut sampler = ProcessSampler::new();
        assert!(sampler.sample(0.0).is_none());
        let start = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().unwrap().get() {
                scope.spawn(|| while start.elapsed() < Duration::from_millis(600) {});
            }
        });
        let sampled = Instant::now();
        let tick = sampler.sample(1.0).unwrap();
        println!(
            "{} processes, sampled in {:?}",
            tick.process_count,
            sampled.elapsed()
        );
        let me = tick.top_cpu.iter().find(|p| p.pid == std::process::id());
        let me = me.expect("this busy process should rank in the CPU top list");
        assert!(me.cpu_percent > 5.0 && me.cpu_percent <= 101.0, "{me:?}");
        assert!(me.name.to_lowercase().starts_with("perfmon_pdh"), "{me:?}");
        assert!(tick.top_memory[0].working_set_bytes > 1 << 20);
    }

    #[test]
    fn reads_memory_and_io_like_the_documented_calls() {
        use windows::Win32::System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS},
        };
        let listing = list_processes(&mut (1 << 20)).unwrap();
        let rows = parse(&listing);
        let me = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
        let mut io = IO_COUNTERS::default();
        let mut memory = PROCESS_MEMORY_COUNTERS::default();
        // SAFETY: both out-pointers refer to writable locals of the right size.
        unsafe {
            let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            GetProcessIoCounters(GetCurrentProcess(), &mut io).unwrap();
            GetProcessMemoryInfo(GetCurrentProcess(), &mut memory, size).unwrap();
        }
        let total = io.ReadTransferCount + io.WriteTransferCount + io.OtherTransferCount;
        assert!(total.abs_diff(me.totals.io_bytes) < 1 << 20);
        let memory = memory.WorkingSetSize as f64;
        assert!((memory / me.usage.working_set_bytes as f64 - 1.0).abs() < 0.3);
    }

    #[test]
    fn picks_a_relevant_resource() {
        let pick = Resource::for_counter;
        assert_eq!(pick("Processor", "% Processor Time"), Resource::Cpu);
        assert_eq!(pick("Memory", "Available MBytes"), Resource::Memory);
        assert_eq!(pick("PhysicalDisk", "Disk Bytes/sec"), Resource::Io);
        assert_eq!(pick("Network Interface", "Bytes Total/sec"), Resource::Io);
    }
}
