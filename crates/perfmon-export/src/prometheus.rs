use std::{
    fmt::Write as _,
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    thread::JoinHandle,
    time::Duration,
};

use perfmon_pdh::{SeriesSnapshot, Snapshot, SnapshotReader};
use tiny_http::{Header, Method, Response, Server};

const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Renders a snapshot in the Prometheus text exposition format.
pub fn render(snapshot: &Snapshot) -> String {
    let mut out = String::new();
    let mut single = |name: &str, kind: &str, help: &str, value: f64| {
        let _ = writeln!(
            out,
            "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {value}"
        );
    };
    single(
        "perfmon_collections_total",
        "counter",
        "Collections completed since start.",
        snapshot.ticks as f64,
    );
    single(
        "perfmon_sample_interval_seconds",
        "gauge",
        "Configured sampling interval.",
        snapshot.interval.as_secs_f64(),
    );
    single(
        "perfmon_paused",
        "gauge",
        "1 while sampling is paused and counter values are stale.",
        f64::from(u8::from(snapshot.paused)),
    );
    family(
        &mut out,
        snapshot,
        "perfmon_counter_value",
        "Latest value of a Windows performance counter.",
        |s| s.stats.last,
    );
    family(
        &mut out,
        snapshot,
        "perfmon_counter_z_score",
        "Deviation of the latest value from the preceding window.",
        |s| s.stats.z_score,
    );
    out
}

fn family(
    out: &mut String,
    snapshot: &Snapshot,
    name: &str,
    help: &str,
    value: impl Fn(&SeriesSnapshot) -> Option<f64>,
) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
    for series in &snapshot.series {
        // A gap is left out so that Prometheus marks the series stale.
        let Some(value) = value(series) else { continue };
        let path = &series.path;
        let _ = write!(
            out,
            "{name}{{object=\"{}\",instance_name=\"{}\",counter=\"{}\"",
            escape(&path.object),
            escape(path.instance.as_deref().unwrap_or_default()),
            escape(&path.counter),
        );
        if let Some(machine) = &path.machine {
            let _ = write!(out, ",machine=\"{}\"", escape(machine));
        }
        let _ = writeln!(out, "}} {value}");
    }
}

fn escape(label: &str) -> String {
    label
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('\n', r"\n")
}

/// Serves `/metrics` until dropped.
pub struct MetricsServer {
    server: Option<Arc<Server>>,
    address: SocketAddr,
    worker: Option<JoinHandle<()>>,
}

impl MetricsServer {
    pub fn start(address: SocketAddr, reader: SnapshotReader) -> io::Result<Self> {
        let server = Arc::new(Server::http(address).map_err(io::Error::other)?);
        let address = server.server_addr().to_ip().unwrap_or(address);
        let listener = Arc::clone(&server);
        let worker = std::thread::Builder::new()
            .name("perfmon-metrics".into())
            .spawn(move || {
                // Ends when `unblock` interrupts the wait for a request.
                while let Ok(request) = listener.recv() {
                    let path = request.url().split('?').next().unwrap_or_default();
                    let readable = matches!(request.method(), Method::Get | Method::Head);
                    let (status, body) = match path {
                        _ if !readable => (405, "method not allowed\n".to_owned()),
                        "/metrics" => (200, render(&reader.get())),
                        "/" => (200, "perfmon-rs: metrics are at /metrics\n".to_owned()),
                        _ => (404, "not found; metrics are at /metrics\n".to_owned()),
                    };
                    let kind = Header::from_bytes("Content-Type", CONTENT_TYPE)
                        .expect("the header is valid ASCII");
                    let response = Response::from_string(body)
                        .with_status_code(status)
                        .with_header(kind);
                    // The client hanging up early is not our problem.
                    let _ = request.respond(response);
                }
            })?;
        Ok(Self {
            server: Some(server),
            address,
            worker: Some(worker),
        })
    }

    /// The bound address, with the real port if 0 was requested.
    pub fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for MetricsServer {
    fn drop(&mut self) {
        if let Some(server) = &self.server {
            server.unblock();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.server = None;
        // tiny_http releases the port from a detached thread, which it wakes by
        // connecting to its own address. Windows refuses that for 0.0.0.0, so
        // connect through loopback, and wait until the port is really free.
        let mut wake = self.address;
        if wake.ip().is_unspecified() {
            wake.set_ip(match wake {
                SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
            });
        }
        for _ in 0..20 {
            if TcpListener::bind(self.address).is_ok() {
                break;
            }
            let _ = TcpStream::connect_timeout(&wake, Duration::from_millis(50));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        time::Instant,
    };

    use perfmon_pdh::{Collector, CollectorConfig, CounterPath, MIN_INTERVAL, ProcessTracking};

    use super::*;

    fn get(address: SocketAddr, path: &str) -> String {
        let mut stream = TcpStream::connect(address).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn serves_live_counters_and_stops() {
        let config = CollectorConfig {
            interval: MIN_INTERVAL,
            processes: ProcessTracking::Off,
            ..Default::default()
        };
        let collector = Collector::spawn(config, |_| ()).unwrap();
        collector.add(CounterPath::new("Memory", None, "Available MBytes"));
        let start = Instant::now();
        while collector
            .snapshot()
            .series
            .first()
            .is_none_or(|s| s.stats.last.is_none())
        {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        let any_port = "127.0.0.1:0".parse().unwrap();
        let everywhere = MetricsServer::start("0.0.0.0:0".parse().unwrap(), collector.reader());
        let everywhere = everywhere.unwrap();
        let port = everywhere.address();
        drop(everywhere);
        assert!(TcpListener::bind(port).is_ok(), "the port is released");

        let server = MetricsServer::start(any_port, collector.reader()).unwrap();
        let address = server.address();
        let body = get(address, "/metrics");
        assert!(body.starts_with("HTTP/1.1 200"));
        assert!(body.contains(
            r#"perfmon_counter_value{object="Memory",instance_name="",counter="Available MBytes"} "#
        ));
        assert!(get(address, "/nope").starts_with("HTTP/1.1 404"));
        // A second server on a busy port reports an error instead of hanging.
        assert!(MetricsServer::start(address, collector.reader()).is_err());
        drop(server);
        assert!(MetricsServer::start(address, collector.reader()).is_ok());
    }

    #[test]
    fn escapes_label_values() {
        assert_eq!(escape("a\\b \"c\"\n"), r#"a\\b \"c\"\n"#);
    }
}
