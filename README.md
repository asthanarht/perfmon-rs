<img src="docs/images/icon.png" alt="" width="96">

# perfmon-rs

A native Windows performance monitor in Rust. It is a modern alternative to Performance Monitor for watching, recording and replaying counters, not an exact clone. It reads the same counters as `perfmon.exe` and adds typo-tolerant search, process attribution for spikes, shareable profiles, a Prometheus endpoint and streaming to a URL.

![Finding what is slowing down a PC with perfmon-rs](docs/images/demo.gif)

<a href="https://apps.microsoft.com/detail/9N4567CW19SB"><img src="https://get.microsoft.com/images/en-us%20dark.svg" alt="Get perfmon-rs from the Microsoft Store" width="200"></a>

[Download the zip](https://github.com/asthanarht/perfmon-rs/releases/latest) · [Watch the demo with captions (MP4)](https://github.com/asthanarht/perfmon-rs/releases/latest/download/perfmon-rs-demo.mp4) · [Watch streaming to a dashboard (MP4)](https://github.com/asthanarht/perfmon-rs/releases/latest/download/perfmon-rs-stream-to-url.mp4) · [Read the wiki](https://github.com/asthanarht/perfmon-rs/wiki)

## Features

- **Every PDH counter.** Browse objects, counters and instances, or press `Ctrl+K` and type roughly what you want: `procesor tme` finds `\Processor(_Total)\% Processor Time`. Wildcards such as `\Processor(*)\% Processor Time` follow instances as they come and go.
- **Live graph.** Each counter has its own scale. Selecting one thickens its line, dims the rest and shows its real units on a right-hand axis.
- **Spike attribution.** The top CPU, memory and I/O processes are listed when a reading is anomalous, about once a second while the pointer is over the window, and every 30 seconds otherwise. Hover over the graph to see the values and the nearest process reading, or click to pin it.
- **Line, histogram and report views.** The same counters as a scrolling graph, as bars with marks for the minimum and maximum, or as a table of numbers grouped by object and instance.
- **System summary.** Click **Performance** in the tree for memory, network, disk and processor at a glance.
- **Data collector sets.** Record in the background, even after the window closes, with limits on time and size and an optional schedule. Finished recordings appear under **Reports**.
- **Alerts.** Act when a counter stays above or below a limit: mark the graph, show a notification, run a command or push to a URL.
- **Anomaly bands.** Readings more than 3 standard deviations from the recent average are highlighted and listed.
- **Profiles.** Save counters and graph settings as TOML. *General System*, *Disk & Network I/O* and *.NET / Memory Diagnostics* are built in.
- **Logs.** Export to CSV or JSON. Replay either, or a `.blg` file from Performance Monitor, at up to 300× speed.
- **Streaming.** POST samples, anomalies and the processes behind them to any URL as JSON, with a bearer token, an API key, an Azure managed identity or OAuth2.
- **Headless mode.** Record to a file, serve metrics or stream without a window. JSON recordings include processes with every sample.
- **Small.** The window is plain Win32, Direct2D and DirectWrite, and redraws only when a sample arrives or you use it.

## Compared with Performance Monitor

| Feature | perfmon.exe | perfmon-rs |
|---|:---:|:---:|
| All PDH counters, with wildcards | Yes | Yes |
| Line, histogram and report views | Yes | Yes |
| System summary | Yes | Yes, as four cards |
| User defined data collector sets for counters | Yes | Yes |
| Stop after a time or at a size | Yes | Yes |
| Scheduled recording | Yes | Yes, while you are signed in |
| Reports by collector set | Yes | Yes, as recordings to replay |
| Threshold alerts | Yes | Yes |
| Read `.blg` logs | Yes | Yes |
| Write `.blg` logs | Yes | No: CSV or JSON |
| Event traces and configuration data in sets | Yes | No |
| Built-in system sets and diagnostic reports | Yes | No |
| Counters from other computers | Yes | No |
| Log to a SQL database | Yes | No |
| Fuzzy counter search | No | Yes |
| Processes behind a spike | No | Yes |
| Anomaly detection | No | Yes |
| Settings as readable TOML | No | Yes |
| Prometheus endpoint, streaming to a URL | No | Yes |
| Private memory | Lower | Higher: see [Benchmarks](#benchmarks) |

## Install

Get it free from the [Microsoft Store](https://apps.microsoft.com/detail/9N4567CW19SB). The Store picks the right version for your processor and keeps it up to date.

Or use the zip, with nothing to install: download the one for your processor from the [latest release](https://github.com/asthanarht/perfmon-rs/releases/latest), unpack it and run `perfmon-rs.exe`.

Neither needs administrator rights. Collector sets made in one version do not appear in the other.

- `windows-x64` is for Intel and AMD processors, `windows-arm64` for ARM.
- The executables in the zip are not signed, so Windows may warn you the first time. `SHA256SUMS.txt` in the release has the checksums.

## Build

You need Windows 10 or later, Rust 1.92 or later, and a linker: either the Visual Studio C++ Build Tools (for the default `msvc` toolchain), or [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) on `PATH` (for the `gnullvm` toolchains).

```powershell
cargo build --release
.\target\release\perfmon-rs.exe
```

The result is one executable with no extra DLLs to ship. It is developed and tested on ARM64 with the `gnullvm` toolchain. The x64 build has had only a brief check, under emulation on an ARM64 computer.

## Shortcuts

| Input | Action |
|---|---|
| `Ctrl+K` | Search counters |
| `Enter` / `Shift+Enter` in search | Add the counter / add every instance |
| `Space` | Pause or resume, or play a log |
| `Delete` | Remove the selected counter |
| Click the graph | Pin a moment in the side panel |
| Wheel, drag, double-click the graph | Zoom, pan, reset (while paused or replaying) |

## Command line

```powershell
# Open the window with a preset and replay a log
perfmon-rs --profile disk
perfmon-rs capture.json
perfmon-rs --replay old.blg

# Find counter paths
perfmon-rs --list "disk queue"

# Record for a minute
perfmon-rs --headless -p general -d 60 -o capture.csv

# Record until the file reaches 50 MB
perfmon-rs --headless -p general --max-size-mb 50 -o capture.json

# Run a data collector set
perfmon-rs --headless --collector-set "Web server"

# Chosen counters, sampled every 250 ms, as CSV on stdout
perfmon-rs --headless -c "\Processor(*)\% Processor Time" -i 250

# Serve Prometheus metrics
perfmon-rs --headless -p general --serve-metrics 9182

# Stream to a URL every 5 seconds
$env:PERFMON_WEBHOOK_TOKEN = "..."
perfmon-rs --headless -p general --push-url https://example.com/ingest --push-interval-ms 5000 `
  --push-auth bearer --push-token-env PERFMON_WEBHOOK_TOKEN
```

`--serve-metrics` and `--push-url` also work with the window open, and the **Metrics** menu does the same. Intervals range from 100 ms to 10 s. Run `perfmon-rs --help` for all options.

The window is drawn by Direct2D's software renderer. `--renderer hardware` uses the graphics card instead, but the driver raised memory from about 21 MB to 115 MB on the test computer.

## Data collector sets

Choose **New collector set…** in the tree to save the counters you are looking at. Select a set to start, stop, schedule or delete it.

A set runs as a separate `perfmon-rs --headless` process, so it carries on when the window closes. It stops when you say so, or at its time or size limit. New sets stop at 100 MB unless you change that.

Everything is in `%LOCALAPPDATA%\perfmon-rs`. A copy installed as an MSIX package uses `%LOCALAPPDATA%\Packages\Asthanarht.perfmon-rs_dvnea5hnjxayp\LocalCache\Local\perfmon-rs` instead, which Windows deletes when you uninstall it. The folder contains:

| Path | Contents |
|---|---|
| `collector-sets\<name>.toml` | The set, in the format of a [profile](#profiles) |
| `reports\<name>\` | One CSV or JSON file per run |

**Schedule** registers a task named `\perfmon-rs\<name>` with Windows Task Scheduler, to run once, hourly, daily or weekly. It runs only while you are signed in. A scheduled set that streams needs its secret in a user environment variable, not one set in a console.

## Alerts

**Alerts…** in the toolbar sets limits for counters. An alert goes off after the chosen number of readings in a row, and again only after a reading back within the limit. It always marks the counter and the timeline. It can also:

- **Show a Windows notification** with the value and the process using the most of that resource.
- **Push** at once to the URL being streamed to.
- **Run a command.** It gets `PERFMON_COUNTER`, `PERFMON_VALUE`, `PERFMON_CONDITION`, `PERFMON_THRESHOLD`, `PERFMON_TIME`, `PERFMON_PID` and `PERFMON_PROCESS` as environment variables. It is started directly, not through a shell, and not again while it is still running.

Alerts are saved in profiles and collector sets. When you open a profile in the window, its commands stay off until you allow them. In headless mode they run, because you named the file.

## Prometheus

```yaml
scrape_configs:
  - job_name: perfmon
    static_configs:
      - targets: ["localhost:9182"]
```

The server listens on `127.0.0.1` only. `--bind 0.0.0.0` allows remote scraping, but there is no authentication or encryption, so restrict access with a firewall.

## Stream to URL

See it with a live dashboard, step by step, in [the wiki](https://github.com/asthanarht/perfmon-rs/wiki/Stream-to-URL).

Choose **Metrics > Stream to URL…**, or use `--push-url`. **Test URL** gets a token if one is needed, sends one marked sample and shows the reply. While streaming, the toolbar shows the last HTTP status.

Each batch is one POST:

```json
{
  "host": "WEB01",
  "timestamp_utc": "2026-01-15T09:30:02.000Z",
  "sequence": 1,
  "interval_ms": 1000,
  "samples": [
    {
      "timestamp_utc": "2026-01-15T09:30:01.000Z",
      "counters": { "\\Processor(_Total)\\% Processor Time": 97.5 },
      "anomalies": [
        { "counter": "\\Processor(_Total)\\% Processor Time", "value": 97.5, "z_score": 5.2 }
      ],
      "top_processes": {
        "timestamp_utc": "2026-01-15T09:30:01.000Z",
        "cpu": [{ "pid": 4242, "name": "build.exe", "cpu_percent": 81.0, "working_set_bytes": 104857600, "io_bytes_per_sec": 0.0 }],
        "memory": [],
        "io": []
      }
    }
  ]
}
```

`anomalies` and `top_processes` appear only when a reading is anomalous. `--push-anomalies-only` sends nothing else. Test batches have `"test": true`.

- **Delivery.** Up to 512 samples wait for a slow endpoint, then the oldest are dropped. Network errors and HTTP 408, 429 and 5xx are tried up to 5 times, waiting 1 s at first and up to 30 s. Any other error drops the batch. A retry can deliver a batch twice; it keeps its `sequence`.
- **Privacy.** Batches contain the computer name, and process names with anomalies. With `http` they are sent unencrypted.

### Authentication

| `--push-auth` | Sends | Options |
|---|---|---|
| `none` | Nothing | |
| `bearer` | `Authorization: Bearer <token>` | `--push-token-env` |
| `header` | A header of your choice | `--push-header-name`, `--push-token-env` |
| `managed-identity` | A token for the Azure VM's identity | `--push-mi-resource`, `--push-mi-client-id` |
| `oauth2` | A token from the client credentials flow | `--push-oauth-token-url`, `--push-oauth-client-id`, `--push-oauth-scope`, `--push-token-env` for the client secret |

`--push-token-env` takes the name of an environment variable, never the secret itself. `--push-auth` can be left out when the other options make it clear.

```powershell
# An API key
perfmon-rs --headless -p general --push-url https://example.com/ingest `
  --push-header-name X-API-Key --push-token-env PERFMON_API_KEY

# The identity of an Azure virtual machine
perfmon-rs --headless -p general --push-url https://example.com/ingest `
  --push-auth managed-identity --push-mi-resource https://example.com
```

- **Tokens** from Azure and OAuth2 are kept in memory only and renewed 60 seconds before they expire, or when the server answers 401.
- **Managed identity** uses the metadata service of Azure virtual machines. App Service and Azure Arc work differently and are not supported.
- **Plain `http`.** Credentials are refused unless the server is on this computer, or you pass `--allow-insecure-http` or tick the box in the window. That choice is never saved.
- **Secrets on disk.** Typed secrets are never saved; profiles and collector sets hold only the names of variables. The URL is saved as typed, so keep keys out of it, or write `${PERFMON_KEY}` in their place.
- **Variables.** Profiles, and what you type in the window, can use only variables starting with `PERFMON_`, so that a profile from someone else cannot send your other secrets away. `--push-token-env` accepts any.

## Profiles

```toml
name = "Web server"
interval_ms = 1000
history = 300            # samples kept per counter

[graph]
y_axis = "fixed"         # or "auto"
y_min = 0.0
y_max = 100.0
anomaly_bands = true

[[counters]]
path = '\Processor(_Total)\% Processor Time'
scale = 1.0              # chosen automatically when left out

[[counters]]
path = '\Network Interface(*)\Bytes Total/sec'
visible = false

[[counters]]
path = '\Memory\Available MBytes'

[stream]                 # optional
url = "https://example.com/ingest"
interval_ms = 2000
anomalies_only = false
auth_mode = "bearer"     # none, bearer, header, managed-identity or oauth2
token_env_var = "PERFMON_WEBHOOK_TOKEN"
headers = { X-Team = "${PERFMON_TEAM}" }

[[alerts]]               # optional, for a counter listed above
counter = '\Memory\Available MBytes'
condition = "below"      # or "above"
threshold = 500.0
samples = 3              # readings in a row
notify = true
push = true
command = 'C:\scripts\low-memory.cmd'

[collect]                # used by collector sets
format = "csv"           # or "json"
duration_sec = 3600
max_size_mb = 100
```

Other `[stream]` settings are `header_name`, `managed_identity_resource`, `managed_identity_client_id`, `oauth_token_url`, `oauth_client_id` and `oauth_scope`.

Opening a profile fills in the stream settings but never starts streaming. On the command line, `--push-url` without a URL uses the profile's.

Counter names are in English on every Windows language.

## Limitations

- After an idle spell, the processes shown for an anomaly are averaged over up to the last 30 seconds, so a brief culprit can be diluted.
- Opening the counter list or search raises memory to about 32 MB, where it stays.
- Memory grows with the window, because it is drawn in memory: about 26 to 29 MB at 1500×950 with 50 counters every 100 ms.
- Process I/O covers all reads and writes, including network and pipes, not only disk. Attribution covers every process, without running as administrator. It shows which were busy at the time; it does not prove a cause.
- `.blg` logs can be read but not written.
- CSV and `.blg` logs hold counter values only. Use JSON to keep process data.
- A wildcard adds at most 64 series.
- Anomaly detection needs 20 samples before it starts.
- The .NET CLR counters exist only for .NET Framework, not for .NET 5 and later.

## Benchmarks

`perfmon-bench` compares `perfmon-rs` with Windows Performance Monitor from a separate process:

```powershell
cargo run --release --package perfmon-bench              # 3 runs, about 36 minutes
cargo run --release --package perfmon-bench -- --runs 1 --scenarios a --duration 10
```

It builds `perfmon-rs`, runs the two programs in turn, and prints a Markdown report. It also writes `benchmark_results.csv` (process telemetry every 250 ms), `benchmark_results_polls.csv` (every counter collection) and `benchmark_results.md`. Leave the computer idle and unlocked: windows open and close throughout.

### Results

`perfmon-rs` starts faster than Performance Monitor and takes less disk space. It uses about four times the private memory and between 1.2 and 2.1 times the CPU cycles.

Median of 3 runs of 60 s on Windows 10.0.26300.10251, aarch64, 12 logical processors.

**Scenario A: idle baseline (1 counter, 1000 ms)**

| Metric | perfmon.exe | perfmon-rs | % Improvement |
|---|---:|---:|---:|
| Startup to responsive window (ms) | 1048 | 158 | +84.9% |
| Startup to first sample (ms) ¹ | 745 | 382 | +48.7% |
| Private working set (MB) | 4.6 | 19.0 | -309.9% |
| Commit size (MB) | 26.6 | 22.5 | +15.3% |
| CPU, average (%) | 0.048 | 0.063 | -31.8% |
| CPU, peak (%) | 0.53 | 1.56 | -196.4% |
| CPU cycles (millions/s) | 20.3 | 24.3 | -19.7% |
| Polling jitter, mean (ms) ¹ | 7.05 | 5.06 | +28.3% |
| Polling jitter, worst (ms) ¹ | 15.54 | 15.74 | -1.3% |
| Polling drift per minute (ms) ¹ | 11.8 | 3.8 | +68.2% |

**Scenario B: standard workload (15 counters, 500 ms)**

| Metric | perfmon.exe | perfmon-rs | % Improvement |
|---|---:|---:|---:|
| Startup to responsive window (ms) | 1072 | 128 | +88.0% |
| Startup to first sample (ms) ¹ | 901 | 357 | +60.3% |
| Private working set (MB) | 5.5 | 22.2 | -307.5% |
| Commit size (MB) | 27.4 | 28.6 | -4.1% |
| CPU, average (%) | 0.139 | 0.312 | -125.0% |
| CPU, peak (%) | 1.04 | 3.11 | -197.7% |
| CPU cycles (millions/s) | 47.8 | 98.9 | -107.1% |
| Polling jitter, mean (ms) ¹ | 7.10 | 7.25 | -2.2% |
| Polling jitter, worst (ms) ¹ | 24.73 | 37.23 | -50.5% |
| Polling drift per minute (ms) ¹ | 15.6 | 6.4 | +58.7% |

**Scenario C: high-frequency stress (50 counters, 100 ms)**

| Metric | perfmon.exe | perfmon-rs | % Improvement |
|---|---:|---:|---:|
| Startup to responsive window (ms) | 1103 | 146 | +86.8% |
| Startup to first sample (ms) ¹ | 951 | 401 | +57.8% |
| Private working set (MB) | 6.6 | 23.8 | -263.0% |
| Commit size (MB) | 28.4 | 29.9 | -5.4% |
| CPU, average (%) | 0.612 | 0.840 | -37.2% |
| CPU, peak (%) | 2.09 | 3.16 | -51.7% |
| CPU cycles (millions/s) | 223.5 | 300.9 | -34.6% |
| Polling jitter, mean (ms) ¹ | 7.45 | 7.14 | +4.2% |
| Polling jitter, worst (ms) ¹ | 24.28 | 28.04 | -15.5% |
| Polling drift per minute (ms) ¹ | 22.7 | 20.4 | +9.7% |

**Disk footprint**

| Metric | perfmon.exe | perfmon-rs | % Improvement |
|---|---:|---:|---:|
| Executables (MB) ² | 4.18 | 2.58 | +38.2% |

¹ Measured in a separate launch with a debugger attached, which slows startup.  
² `perfmon.exe` + `mmc.exe` + `pdh.dll`, against `perfmon-rs.exe`, which also uses the system's `pdh.dll`. Measured before the application icon was added; the released ARM64 executable is 2.60 MB.

A minus sign means `perfmon-rs` did worse.

Individual runs varied, most of all in CPU. In scenario A, `perfmon-rs` ranged from 0.056% to 0.076% and `perfmon.exe` from 0.037% to 0.059%. In scenario C, `perfmon-rs` ranged from 0.807% to 1.094% and `perfmon.exe` from 0.495% to 0.736%. The memory figures are medians: in scenario C, `perfmon-rs` used 23.8 to 24.2 MB per run, with brief peaks of 25.6 to 26.8 MB.

Drift below about 30 ms per minute is within the noise of a 30 s trace. Worst jitter is a single late collection and varies as much.

### Method

- **Same work.** Both get the same counters, sample interval, 300-point history and window size. Native settings go into a temporary copy of `perfmon.msc`; `perfmon-rs` gets a `--profile`. Neither runs elevated.
- **Sub-second intervals.** Performance Monitor's settings do not accept less than a second, so the harness writes the interval into the saved state directly. The collection times confirm that it is honoured.
- **CPU and memory** come from `GetProcessTimes` and `GetProcessMemoryInfo`, over 60 s after a 5 s warm-up. CPU is a share of all logical processors. Its clock is coarse, so cycles are the better guide at low load.
- **Collection times** come from a separate launch, with breakpoints on PDH's collection functions. This treats both programs alike, but the debugger slows startup and adds a little jitter.
- **Startup** ends when the main window answers a message. Files are normally already in the Windows cache, so this is not a start from a cold disk.
- **Not equal in features.** `perfmon-rs` also lists processes from time to time and looks for anomalies. GPU memory and work done by other processes, such as the desktop compositor, are not counted for either.
- **Limits.** The native settings need Windows in English. Scenario B needs a network adapter, and C needs enough processors and disks for 50 counters.

## Layout

| Crate | Contents |
|---|---|
| `crates/perfmon-bench` | The benchmark against Windows Performance Monitor |
| `crates/perfmon-pdh` | PDH and process sampling, `.blg` logs, alerts, the collector thread and statistics |
| `crates/perfmon-export` | CSV, JSON, the `/metrics` server, the URL streamer and its authentication |
| `crates/perfmon-ui` | The `perfmon-rs` executable: window, profiles, collector sets, search and command line |

Run `cargo test --workspace` to test. The PDH tests read real counters, so they need Windows.

## Privacy

The app sends nothing to its developer. See the [privacy policy](PRIVACY.md).

## License

MIT or Apache-2.0, at your option. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
