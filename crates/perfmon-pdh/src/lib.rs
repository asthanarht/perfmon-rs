//! Safe access to Windows Performance Data Helper (PDH) counters.
//!
//! * [`pdh_engine`] wraps the raw PDH API with RAII guards.
//! * [`process`] attributes CPU, memory and I/O load to individual processes.
//! * [`collector`] samples both on a background thread and publishes snapshots.
//! * [`alert`] decides when a counter has crossed a fixed value.
//! * [`catalog`] indexes every available counter on a background thread.
#![deny(unsafe_code)]

pub mod alert;
pub mod catalog;
pub mod collector;
#[allow(unsafe_code)]
pub mod console;
pub mod path;
#[allow(unsafe_code)]
pub mod pdh_engine;
#[allow(unsafe_code)]
pub mod process;
pub mod stats;

pub use alert::{Alert, AlertRule, Condition};
pub use catalog::{Catalog, CatalogLoader, CounterInfo, ObjectInfo};
pub use collector::{
    Collector, CollectorConfig, CollectorEvent, CounterSpec, IDLE_PROCESS_GAP, MAX_INTERVAL,
    MIN_INTERVAL, ProcessTracking, SeriesId, SeriesSnapshot, Snapshot, SnapshotReader,
    SubscriptionId,
};
pub use path::CounterPath;
pub use pdh_engine::{BinaryLog, PdhError, PdhQuery};
pub use process::{ProcessSampler, ProcessTick, ProcessUsage, Resource};
pub use stats::{ANOMALY_THRESHOLD, Ring, Sample, Stats};
