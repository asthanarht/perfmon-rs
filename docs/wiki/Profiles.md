# Profiles

A profile is a text file with counters, graph settings, alerts and stream settings. Use one to look at the same things on every computer, or to share a setup with your team.

- **Save:** **Profile ▼ > Save as…**
- **Open:** **Profile ▼ > Open…**, or `perfmon-rs --profile web-server.toml`

## Presets

| Preset | On the command line | Counters |
|---|---|---|
| General System | `--profile general` | Processor time, committed memory, disk and network throughput, processor queue, context switches |
| Disk & Network I/O | `--profile disk` | Disk throughput, latency and queue, network sent and received, TCP retransmits |
| .NET / Memory Diagnostics | `--profile .net` | Garbage collection, heap size, allocations and exceptions (.NET Framework only), with system memory |

## Smallest profile

```toml
name = "Processor"

[[counters]]
path = '\Processor(_Total)\% Processor Time'
```

Use single quotes for paths, so that backslashes need no escaping.

## Everything a profile can hold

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
