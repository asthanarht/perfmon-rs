# Data collector sets

A data collector set records counters in the background. It is a separate process, so it continues when you close the window.

![A set called Slow PC, recording](../images/collector.png)

## Create one

Choose **New collector set…** in the tree.

| Field | Meaning |
|---|---|
| **Name** | Also the name of its folder of reports |
| **Counters** | Those on the graph now, or a preset |
| **Sample every** | 100 to 10,000 milliseconds |
| **File format** | **CSV** opens in Excel. **JSON** also records processes |
| **Stop after** | A number of seconds |
| **Stop at** | A file size in MB. 100 unless you change it |
| **Also stream to** | The [stream](Stream-to-URL.md) of these counters, if there is one |

Alerts on these counters are included. Without limits, it runs until you stop it.

## Start, stop and view

Select the set for its buttons: **Start** or **Stop**, **Schedule…**, **Graph** to see its counters live, **Folder** to open its files, and **Delete**. Each finished run appears under **Reports**. Click it to [replay](Logs-and-replay.md) it. Deleting a set keeps its reports.

## Example: record every night

1. Create a set called *Nightly disk check* from the *Disk & Network I/O* preset, sampling every 5000 ms, stopping after 3600 seconds.
2. Select it and choose **Schedule…**.
3. Set **Start** to `2027-01-04 02:00` and **Repeat** to daily, then choose **Save**.

This registers the task `\perfmon-rs\Nightly disk check` with Windows Task Scheduler. It runs only while you are signed in, and the computer must be awake.

## Run one from a script

```powershell
perfmon-rs --headless --collector-set "Nightly disk check"
```

## Where it is kept

Everything is in `%LOCALAPPDATA%\perfmon-rs`. A copy installed as an MSIX package uses `%LOCALAPPDATA%\Packages\Asthanarht.perfmon-rs_dvnea5hnjxayp\LocalCache\Local\perfmon-rs` instead, which Windows deletes when you uninstall it. The folder contains:

| Path | Contents |
|---|---|
| `collector-sets\<name>.toml` | The set, in the format of a [profile](Profiles.md) |
| `reports\<name>\` | One CSV or JSON file per run |

**Schedule** registers a task named `\perfmon-rs\<name>` with Windows Task Scheduler, to run once, hourly, daily or weekly. It runs only while you are signed in. A scheduled set that streams needs its secret in a user environment variable, not one set in a console.
