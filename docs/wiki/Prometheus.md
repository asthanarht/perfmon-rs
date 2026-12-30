# Prometheus

`perfmon-rs` can serve its counters at `/metrics`, for Prometheus and anything else that reads its text format.

- **In the window:** **Metrics ▼**, set **Port**, and choose **Start**. **Copy URL** and **Open** help you check it.
- **Without a window:**

```powershell
perfmon-rs --headless -p general --serve-metrics 9182
```

## What it looks like

```powershell
(Invoke-WebRequest http://localhost:9182/metrics -UseBasicParsing).Content
```

```text
# TYPE perfmon_counter_value gauge
perfmon_counter_value{object="Processor",instance_name="_Total",counter="% Processor Time"} 19.267205097508878
perfmon_counter_value{object="Memory",instance_name="",counter="% Committed Bytes In Use"} 62.426498663245354
perfmon_counter_value{object="PhysicalDisk",instance_name="_Total",counter="Disk Bytes/sec"} 1418525.8329553404
```

| Metric | Meaning |
|---|---|
| `perfmon_counter_value` | The latest value of a counter |
| `perfmon_counter_z_score` | How unusual it is. See [anomalies](Spikes-and-anomalies.md) |
| `perfmon_collections_total` | Collections since the start |
| `perfmon_sample_interval_seconds` | The sample interval |
| `perfmon_paused` | 1 while sampling is paused, so values are old |

## Scrape it

```yaml
scrape_configs:
  - job_name: perfmon
    static_configs:
      - targets: ["localhost:9182"]
```

The server listens on `127.0.0.1` only. `--bind 0.0.0.0` allows remote scraping, but there is no authentication or encryption, so restrict access with a firewall.

## Example queries

```promql
# Processor time, averaged over 5 minutes
avg_over_time(perfmon_counter_value{counter="% Processor Time",instance_name="_Total"}[5m])

# Unusual readings now, high or low
abs(perfmon_counter_z_score) > 3
```

## Example alert rule

```yaml
groups:
  - name: perfmon
    rules:
      - alert: ProcessorBusy
        expr: perfmon_counter_value{counter="% Processor Time",instance_name="_Total"} > 90
        for: 5m
        annotations:
          summary: "{{ $labels.instance }} has been above 90% for 5 minutes"
```
