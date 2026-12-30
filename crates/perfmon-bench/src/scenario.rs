//! The three workloads. Wildcards are expanded once, so that both programs are
//! given exactly the same counter paths.

use std::{fs, io, path::Path};

use clap::ValueEnum;
use perfmon_pdh::{
    CounterPath, PdhQuery,
    pdh_engine::{ObjectItems, enum_object_items},
};
use serde::Serialize;

use crate::Result;

/// Points kept on the graph.
pub const HISTORY: u32 = 300;
const STRESS_COUNTERS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Scenario {
    /// 1 counter every 1000 ms
    A,
    /// 15 counters every 500 ms
    B,
    /// 50 counters every 100 ms
    C,
}

impl Scenario {
    pub fn id(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::A => "A: idle baseline",
            Self::B => "B: standard workload",
            Self::C => "C: high-frequency stress",
        }
    }
}

pub struct Workload {
    pub scenario: Scenario,
    pub interval_ms: u32,
    pub counters: Vec<CounterPath>,
}

impl Workload {
    pub fn new(scenario: Scenario) -> Result<Self> {
        let (interval_ms, counters) = match scenario {
            Scenario::A => (1000, vec![total("Processor", "% Processor Time")]),
            Scenario::B => (500, standard()?),
            Scenario::C => (100, stress()?),
        };
        let mut query = PdhQuery::open()?;
        for path in &counters {
            query.add(path).map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(Self {
            scenario,
            interval_ms,
            counters,
        })
    }

    pub fn write_profile(&self, path: &Path) -> Result<()> {
        #[derive(Serialize)]
        struct Counter {
            path: String,
        }
        #[derive(Serialize)]
        struct Profile {
            name: String,
            interval_ms: u32,
            history: u32,
            counters: Vec<Counter>,
        }
        let profile = Profile {
            name: format!("Benchmark {}", self.scenario.id()),
            interval_ms: self.interval_ms,
            history: HISTORY,
            counters: self
                .counters
                .iter()
                .map(|c| Counter {
                    path: c.to_string(),
                })
                .collect(),
        };
        fs::write(path, toml::to_string(&profile)?)?;
        Ok(())
    }
}

fn total(object: &str, counter: &str) -> CounterPath {
    CounterPath::new(object, Some("_Total"), counter)
}

fn instances(object: &str) -> Result<Vec<String>> {
    let ObjectItems { instances, .. } = enum_object_items(object)?;
    Ok(instances
        .into_iter()
        .filter(|i| !i.contains("_Total"))
        .collect())
}

fn standard() -> Result<Vec<CounterPath>> {
    let adapters = instances("Network Interface")?;
    let adapter = adapters
        .first()
        .ok_or_else(|| io::Error::other("scenario B needs a network adapter"))?;
    let mut paths = Vec::new();
    for counter in [
        "% Processor Time",
        "% User Time",
        "% Privileged Time",
        "Interrupts/sec",
    ] {
        paths.push(total("Processor", counter));
    }
    for counter in [
        "Available MBytes",
        "% Committed Bytes In Use",
        "Pages/sec",
        "Cache Bytes",
    ] {
        paths.push(CounterPath::new("Memory", None, counter));
    }
    for counter in [
        "% Disk Time",
        "Disk Read Bytes/sec",
        "Disk Write Bytes/sec",
        "Avg. Disk Queue Length",
    ] {
        paths.push(total("PhysicalDisk", counter));
    }
    for counter in ["Bytes Received/sec", "Bytes Sent/sec", "Packets/sec"] {
        paths.push(CounterPath::new(
            "Network Interface",
            Some(adapter),
            counter,
        ));
    }
    Ok(paths)
}

/// The standard set, then every disk, then as many per-core counters as fit.
fn stress() -> Result<Vec<CounterPath>> {
    let mut paths = standard()?;
    let wildcards: [(&str, &[&str]); 3] = [
        ("PhysicalDisk", &["Disk Bytes/sec", "Disk Transfers/sec"]),
        (
            "Processor",
            &["% Processor Time", "% User Time", "% Privileged Time"],
        ),
        (
            "Processor Information",
            &[
                "Interrupts/sec",
                "% Idle Time",
                "Processor Frequency",
                "% Processor Utility",
                "DPC Rate",
                "C1 Transitions/sec",
                "% Interrupt Time",
                "% DPC Time",
            ],
        ),
    ];
    for (object, counters) in wildcards {
        let instances = instances(object)?;
        for counter in counters {
            for instance in &instances {
                paths.push(CounterPath::new(object, Some(instance), counter));
            }
        }
    }
    if paths.len() < STRESS_COUNTERS {
        return Err(format!("this computer has only {} suitable counters", paths.len()).into());
    }
    paths.truncate(STRESS_COUNTERS);
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn workloads_have_the_advertised_distinct_counters() {
        for (scenario, count) in [(Scenario::A, 1), (Scenario::B, 15), (Scenario::C, 50)] {
            let workload = Workload::new(scenario).unwrap();
            let keys: HashSet<_> = workload.counters.iter().map(CounterPath::key).collect();
            assert_eq!(keys.len(), count);
        }
    }
}
