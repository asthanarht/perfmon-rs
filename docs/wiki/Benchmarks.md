# Benchmarks

`perfmon-rs` against Windows Performance Monitor (`mmc.exe perfmon.msc`), with the same counters, sample interval, history and window size.

## In short

| | perfmon.exe | perfmon-rs | Better |
|---|---:|---:|---|
| Startup to responsive window | 1048 to 1103 ms | 128 to 158 ms | perfmon-rs, 6.6 to 8.4 times faster |
| Disk space | 4.18 MB | 2.58 MB | perfmon-rs, 38% less |
| Private memory, 1 counter | 4.6 MB | 19.0 MB | perfmon.exe |
| Private memory, 50 counters | 6.6 MB | 23.8 MB | perfmon.exe |
| CPU, 1 counter every second | 0.048% | 0.063% | perfmon.exe |
| CPU, 50 counters every 100 ms | 0.612% | 0.840% | perfmon.exe |

Sampling is about equally punctual in both.

`perfmon-bench` compares `perfmon-rs` with Windows Performance Monitor from a separate process:

```powershell
cargo run --release --package perfmon-bench              # 3 runs, about 36 minutes
cargo run --release --package perfmon-bench -- --runs 1 --scenarios a --duration 10
```

It builds `perfmon-rs`, runs the two programs in turn, and prints a Markdown report. It also writes `benchmark_results.csv` (process telemetry every 250 ms), `benchmark_results_polls.csv` (every counter collection) and `benchmark_results.md`. Leave the computer idle and unlocked: windows open and close throughout.

## Results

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

## Method

- **Same work.** Both get the same counters, sample interval, 300-point history and window size. Native settings go into a temporary copy of `perfmon.msc`; `perfmon-rs` gets a `--profile`. Neither runs elevated.
- **Sub-second intervals.** Performance Monitor's settings do not accept less than a second, so the harness writes the interval into the saved state directly. The collection times confirm that it is honoured.
- **CPU and memory** come from `GetProcessTimes` and `GetProcessMemoryInfo`, over 60 s after a 5 s warm-up. CPU is a share of all logical processors. Its clock is coarse, so cycles are the better guide at low load.
- **Collection times** come from a separate launch, with breakpoints on PDH's collection functions. This treats both programs alike, but the debugger slows startup and adds a little jitter.
- **Startup** ends when the main window answers a message. Files are normally already in the Windows cache, so this is not a start from a cold disk.
- **Not equal in features.** `perfmon-rs` also lists processes from time to time and looks for anomalies. GPU memory and work done by other processes, such as the desktop compositor, are not counted for either.
- **Limits.** The native settings need Windows in English. Scenario B needs a network adapter, and C needs enough processors and disks for 50 counters.
