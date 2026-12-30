# Command line

Without options, `perfmon-rs` opens the window. With `--headless` it samples without one. `Ctrl+C` stops it and finishes the file.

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

## Options

| Option | Meaning |
|---|---|
| `LOG`, `--replay FILE` | Replay a `.csv`, `.json` or `.blg` file in the window |
| `-p`, `--profile FILE` or `PRESET` | A [profile](Profiles.md), or part of a preset's name |
| `-c`, `--counter PATH` | Add a counter. Repeat for more |
| `-i`, `--interval MS` | Time between samples, 100 to 10,000 |
| `--headless` | No window. Writes CSV to the console unless there is another output |
| `-o`, `--output FILE` | Record to a `.csv` or `.json` file |
| `-d`, `--duration SECONDS` | Stop after this time |
| `--max-size-mb MB` | Stop before the file grows beyond this |
| `--collector-set NAME` | Record a [data collector set](Data-collector-sets.md) |
| `--list WORDS` | Print the counter paths that contain these words |
| `--serve-metrics PORT`, `--bind ADDRESS` | [Prometheus](Prometheus.md) |
| `--push-url URL` and other `--push-…` options | [Stream to URL](Stream-to-URL.md) |
| `--allow-insecure-http` | Allow credentials over `http` to other computers |
| `--renderer software` or `hardware` | How the window is drawn |

## Example: record a build

```powershell
$record = Start-Process perfmon-rs -PassThru -WindowStyle Hidden -ArgumentList `
  '--headless -p general -i 500 -d 600 -o build.json'
cargo build --release
```

The recording ends after 10 minutes. Then look for what limited the build with `perfmon-rs build.json`.
