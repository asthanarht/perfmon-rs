# Logs and replay

## Save what is on the graph

Choose **Export…** and a `.csv` or `.json` name.

| | CSV | JSON |
|---|---|---|
| Counter values | Yes | Yes |
| Statistics | No | Yes |
| Processes | No | Yes |
| Opens in Excel | Yes | No |

To record for longer than the graph keeps, use a [data collector set](Data-collector-sets.md) or the command line:

```powershell
perfmon-rs --headless -p general -d 60 -o capture.csv
```

CSV files contain the name of the computer in the column titles. Remove it before sharing one publicly.

## Replay

Choose **Load log…**, click a report in the tree, or use the command line:

```powershell
perfmon-rs capture.json
perfmon-rs --replay old.blg
```

![Replaying a recording](../images/replay.png)

`Space` plays and pauses, at up to 300× speed. Drag the slider to jump, use the wheel over the graph to zoom, and drag to pan. Hover for values and, in a JSON file, processes. **Return to live** goes back.

## Files from Performance Monitor

Binary `.blg` logs from Performance Monitor, `logman` or `typeperf` open directly:

```powershell
typeperf "\Processor(_Total)\% Processor Time" -si 1 -sc 30 -f BIN -o test.blg
perfmon-rs --replay test.blg
```

`.blg` files can be read but not written. They contain no processes.

## Example: average and peak from a CSV

```powershell
$rows = Import-Csv capture.csv
$cpu = $rows[0].PSObject.Properties.Name | Where-Object { $_ -like '*Processor(_Total)*' }
$rows | Measure-Object $cpu -Average -Maximum
```

For a recording of 6 seconds:

```text
Count   : 7
Average : 19.5989309071642
Maximum : 21.8017780597963
```

## Example: the busiest processes from a JSON recording

```powershell
perfmon-rs --headless -c "\Processor(_Total)\% Processor Time" -i 500 -d 60 -o capture.json

$log = Get-Content capture.json -Raw | ConvertFrom-Json
$log.processes | ForEach-Object { $_.top_cpu } | Group-Object name | ForEach-Object {
  [pscustomobject]@{
    Process = $_.Name
    PeakCpu = ($_.Group | Measure-Object cpu_percent -Maximum).Maximum
  }
} | Sort-Object PeakCpu -Descending | Select-Object -First 5
```

```text
Process            PeakCpu
-------            -------
MsMpEng.exe           7.19
SenseCE.exe           5.23
chrome.exe            4.78
msedgewebview2.exe    4.40
dwm.exe               2.90
```
