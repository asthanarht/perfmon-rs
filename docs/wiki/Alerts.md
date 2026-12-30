# Alerts

An alert goes off when a counter stays above or below a limit.

![The alert dialog](../images/alerts.png)

## Set one in the window

1. Add the counter to the graph, then choose **Alerts…**.
2. Select the counter, choose **above** or **below**, and type the limit.
3. Set how many samples in a row it takes. At 1 second, `3` means three seconds, which ignores short bumps.
4. Choose what happens: **Show a Windows notification**, **Send to the stream at once**, or **Run** a command.
5. Choose **Add alert**.

It always marks the counter and the timeline. It goes off again only after a reading back within the limit, so you get one notification for each incident.

## Example: log low memory with the processes behind it

Save this as `C:\scripts\alert.ps1`:

```powershell
"$env:PERFMON_TIME $env:PERFMON_COUNTER is $env:PERFMON_CONDITION $env:PERFMON_THRESHOLD ($env:PERFMON_VALUE), top process $env:PERFMON_PROCESS" |
  Add-Content C:\scripts\alerts.log
```

Save this as `low-memory.toml`:

```toml
name = "Low memory"
interval_ms = 1000

[[counters]]
path = '\Memory\Available MBytes'

[[alerts]]
counter = '\Memory\Available MBytes'
condition = "below"
threshold = 500.0
samples = 3
notify = true
command = 'powershell -NoProfile -File C:\scripts\alert.ps1'
```

Run it without a window:

```powershell
perfmon-rs --headless --profile low-memory.toml -o memory.csv
```

A line in `alerts.log` then looks like this, for example:

```text
2026-12-29 20:18:19 \Memory\Available MBytes is below 500 (412), top process chrome.exe
```

## What a command receives

| Variable | Example |
|---|---|
| `PERFMON_COUNTER` | `\Memory\Available MBytes` |
| `PERFMON_VALUE` | `412` |
| `PERFMON_CONDITION` | `below` |
| `PERFMON_THRESHOLD` | `500` |
| `PERFMON_TIME` | `2026-12-29 20:18:19` |
| `PERFMON_PID` | `4242` |
| `PERFMON_PROCESS` | `chrome.exe` |

The command is started directly, not through a shell, so start `powershell` or `cmd /c` yourself for scripts. It is not started again while it is still running.

## Safety

When you open a profile in the window, its commands stay off until you allow them in **Alerts…**, because the profile may come from someone else. In headless mode they run, because you named the file. Read a profile before you run it that way.
