//! Exporters for perfmon-rs: CSV and JSON logs, a Prometheus endpoint, and
//! batches of samples pushed to a URL.
#![forbid(unsafe_code)]

mod auth;
mod csv_log;
mod log;
mod prometheus;
mod webhook;

pub use auth::{AuthProvider, DEFAULT_RESOURCE, Secret};
pub use csv_log::CsvRecorder;
pub use log::{Log, LogCounter, LogError};
pub use prometheus::{MetricsServer, render};
pub use webhook::{
    Feed, MAX_PUSH_INTERVAL, MIN_PUSH_INTERVAL, Reply, StreamConfig, StreamStatus, StreamTarget,
    WebhookStreamer, is_shareable, test_endpoint,
};
