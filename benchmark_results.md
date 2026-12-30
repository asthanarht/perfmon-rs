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
² `perfmon.exe` + `mmc.exe` + `pdh.dll`, against `perfmon-rs.exe`, which also uses the system's `pdh.dll`.
