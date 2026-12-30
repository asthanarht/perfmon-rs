# Limitations and troubleshooting

## Troubleshooting

| Problem | What to do |
|---|---|
| Windows warns about an unknown publisher | The executables are not signed. Check the [checksum](Installation.md#check-the-download), then choose **More info > Run anyway**, or [build it yourself](Installation.md#build-from-source) |
| A new counter shows no value at first | Rates such as `Bytes/sec` need two samples. Wait one interval |
| A counter is a flat line at the top or bottom | Its scale does not fit. Click the scale in the table, or choose **View ▼ > Fit to data** |
| A counter cannot be found | Use its English name. Check with `perfmon-rs --list "words"` |
| All counters are missing or wrong, in Performance Monitor too | The Windows counter registry may be damaged. `lodctr /R`, run as administrator, rebuilds it |
| No .NET values | Those counters exist only for .NET Framework programs |
| Streaming fails | **Test URL** shows the reply of the server |
| "Anyone on the network could read the credentials" | Use `https`, or `--allow-insecure-http` on a network you trust |
| A schedule did not run | You must be signed in and the computer awake. Look for the task under `\perfmon-rs` in Task Scheduler |
| No processes when replaying | CSV and `.blg` files do not hold them. Record JSON |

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
| Private memory | Lower | Higher: see [Benchmarks](Benchmarks.md) |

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
- The x64 build has had only a brief check, under emulation on an ARM64 computer. Please [report problems](https://github.com/asthanarht/perfmon-rs/issues).
