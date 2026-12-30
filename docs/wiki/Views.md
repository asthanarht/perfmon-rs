# Views

**Line**, **Histogram** and **Report** in the toolbar show the same counters in different ways. **Performance** in the tree opens the system summary.

## Line

A graph that scrolls as samples arrive.

![The line view](../images/spike.png)

- **Scale.** Each counter is multiplied by its own scale so that different units fit on one graph. It is chosen automatically. Click the scale in the table to change it. For example, 250 MB/s (250,000,000) at a scale of 0.0000001 is drawn at 25.
- **Highlight.** Click a counter in the table. Its line gets thicker, the others fade, and an axis on the right shows its real units.
- **Table.** Hide a counter with its checkbox, change its color with the swatch, or remove it with **×**.
- **Vertical axis.** **View ▼** offers **Fit to data**, or **Fixed range** with limits you choose. The default is 0 to 100.
- **History.** **View ▼** also sets how many samples are kept for each counter. At 1 second and 300 samples you see the last 5 minutes.
- **Zoom.** Pause first, then use the wheel to zoom and drag to pan. Double-click to reset.

## Histogram

One bar for each counter at its latest value, with marks for the lowest and highest. Use it to compare many instances, such as every processor:

```powershell
perfmon-rs -c "\Processor(*)\% Processor Time"
```

Then choose **Histogram**.

![The histogram view](../images/histogram.png)

## Report

Numbers only, grouped by object and instance: last, average, minimum, maximum and z-score. Use it when the exact value matters.

![The report view](../images/report.png)

## System summary

Memory, network, disk and processor on one page, updated every second. These counters are separate from those on your graph.

![The system summary](../images/summary.png)
