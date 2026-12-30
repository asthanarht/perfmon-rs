# Microsoft Store listing

Store ID `9N4567CW19SB`. The app is free, with no purchases or ads.

## Update the app in the Store

1. Build the release binaries for `x86_64-pc-windows-gnullvm` and `aarch64-pc-windows-gnullvm`, linking the C runtime statically (`RUSTFLAGS=-C target-feature=+crt-static`).
2. Run `packaging\msix\build.ps1` with the names from **Product identity** in Partner Center and a version higher than the last one. It needs `makeappx.exe` and `makepri.exe` from the Windows SDK.
3. In Partner Center, start an update and upload the `.msixbundle` from `target\msix`. The Store signs it.

## Short description

Watch, record and replay Windows performance counters, and see which programs are behind a spike.

## Description

perfmon-rs is a fast, native performance monitor for Windows. It reads the same counters as Windows Performance Monitor and helps you find out what is slowing down your PC.

Watch any counter live on a graph, as a histogram or as a table of numbers. When a reading is unusual, perfmon-rs highlights it and lists the programs using the most processor, memory and disk at that moment.

Press Ctrl+K and type roughly what you want. "procesor tme" finds % Processor Time.

Record in the background, even after you close the window, with limits on time and size and an optional schedule. Then replay the recording to see what happened while you were away. You can also open .blg logs from Performance Monitor.

Set alerts to be told when a counter stays above or below a limit. Send live readings to your own dashboard as JSON, or let Prometheus collect them.

perfmon-rs is free and open source, with no ads, accounts or telemetry. It is a modern alternative to Performance Monitor, not an exact clone: it does not record event traces, write .blg files or read counters from other computers.

## Features

- Live graph, histogram, report and system summary views
- Every Windows performance counter, with typo-tolerant search
- The programs behind a spike, by processor, memory and disk use
- Unusual readings highlighted automatically
- Background and scheduled recordings, with replay
- Opens .blg, CSV and JSON logs
- Alerts that notify you, run a command or call a URL
- Streams to any URL, or to Prometheus
- Command line for recording without a window

## Search terms

performance monitor, perfmon, cpu monitor, system monitor, performance counters, resource monitor, memory monitor

## Screenshots

| Image in `docs\images` | Caption |
|---|---|
| `spike.png` | A processor spike, with the programs behind it |
| `summary.png` | Memory, network, disk and processor at a glance |
| `search.png` | Find a counter even with typos |
| `collector.png` | Record in the background |
| `replay.png` | Replay a recording |
| `histogram.png` | Compare counters as a histogram |
| `report.png` | Every number in one table |
| `alerts.png` | Get told when a counter crosses a limit |

## Why it needs runFullTrust

perfmon-rs is a Win32 desktop app written in Rust. It needs full trust to read system performance counters through the Performance Data Helper (PDH) API, to read the processor, memory and disk use of running processes, to keep recording in a background process, and to register a scheduled task when the user schedules a recording. It does not ask for administrator rights.

## Notes for certification

No account or sign-in is needed. The app opens to a live graph. To see its main features: press Ctrl+K and type "disk" to add a counter; click Performance in the tree for the system summary; click "New collector set..." to record in the background.

Some counters need rights the app does not ask for, and show no data. Streaming, alerts and the Prometheus endpoint are off until the user sets them up. The package adds the command "perfmon-rs", which can record without a window.
