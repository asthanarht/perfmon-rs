# Getting started

This example finds out why a PC has become slow. It is the story in the [demo video](https://github.com/asthanarht/perfmon-rs/releases/latest/download/perfmon-rs-demo.mp4), where a video encode takes over the processor.

## 1. Watch the basics

Open `perfmon-rs.exe`, or start it with a preset:

```powershell
perfmon-rs --profile general
```

The *General System* preset graphs processor time, committed memory, disk and network throughput, the processor queue and context switches. Other presets are under **Profile ▼**.

## 2. Set an alert

Choose **Alerts…**, select `\Processor(_Total)\% Processor Time`, set it to above `90` for `3` samples in a row, and choose **Add alert**.

![The alert dialog](../images/alerts.png)

## 3. See who did it

When the processor spikes, the graph shades the unusual readings and marks the alert. The panel on the right names the busiest processes. Here `ffmpeg.exe` uses 65% of the processor.

![A processor spike, with ffmpeg.exe at the top of the process list](../images/spike.png)

Click the spike to pin that moment. The process list then stays on it until you choose **Show latest**.

![The pinned moment and its values](../images/pinned.png)

## 4. Rule out the disk

Press `Ctrl+K` and type `dsk queu lenght`. The search finds *Avg. Disk Queue Length* despite the typos. `Enter` adds it. If it stays low during the spike, the disk is not what programs are waiting for.

![Searching with typos](../images/search.png)

## 5. Record it while you work

Choose **New collector set…** in the tree, name it, choose **JSON** so that processes are recorded too, and choose **Create**. Then choose **Start**. It keeps recording when you close the window.

![A collector set recording](../images/collector.png)

## 6. Look at it later

Choose **Stop**, then open the recording under **Reports**. You can play it back, zoom in, and see the processes at any moment.

![Replaying the recording](../images/replay.png)

## Shortcuts

| Input | Action |
|---|---|
| `Ctrl+K` | Search counters |
| `Enter` / `Shift+Enter` in search | Add the counter / add every instance |
| `Space` | Pause or resume, or play a log |
| `Delete` | Remove the selected counter |
| Click the graph | Pin a moment in the side panel |
| Wheel, drag, double-click the graph | Zoom, pan, reset (while paused or replaying) |
