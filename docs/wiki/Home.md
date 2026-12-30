# perfmon-rs

A native Windows performance monitor in Rust. It reads the same counters as Windows Performance Monitor (`perfmon.exe`), and adds typo-tolerant search, the processes behind a spike, readable profiles, a Prometheus endpoint and streaming to a URL. It is a modern alternative, not an exact clone: see [what is different](Limitations-and-troubleshooting.md#compared-with-performance-monitor).

![Finding what is slowing down a PC](../images/demo.gif)

[Watch the demo with captions (MP4)](https://github.com/asthanarht/perfmon-rs/releases/latest/download/perfmon-rs-demo.mp4) · [Download the latest release](https://github.com/asthanarht/perfmon-rs/releases/latest)

## Start here

- [Installation](Installation.md)
- [Getting started](Getting-started.md): find what is slowing down a PC, step by step

## In the window

- [Views](Views.md): line, histogram, report and system summary
- [Finding counters](Finding-counters.md): search with typos, or browse everything
- [Spikes and anomalies](Spikes-and-anomalies.md): which process was behind it
- [Alerts](Alerts.md): be told when a counter is too high or too low
- [Data collector sets](Data-collector-sets.md): record in the background or on a schedule
- [Logs and replay](Logs-and-replay.md): CSV, JSON and `.blg`
- [Profiles](Profiles.md): save and share a set of counters

## Automation

- [Command line](Command-line.md)
- [Prometheus](Prometheus.md)
- [Stream to URL](Stream-to-URL.md), with bearer token, API key, Azure managed identity or OAuth2

## Reference

- [Benchmarks](Benchmarks.md) against `perfmon.exe`
- [Limitations and troubleshooting](Limitations-and-troubleshooting.md)
