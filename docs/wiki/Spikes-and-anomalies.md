# Spikes and anomalies

A counter tells you that something happened. `perfmon-rs` also shows which processes were busy at the time.

![A spike with its processes](../images/pinned.png)

## Top processes

The panel on the right lists the top processes by **CPU**, **Memory** or **I/O**. Hover over the graph to see the values and the nearest process reading. Click to pin a moment, and choose **Show latest** to go back.

To save power, processes are read only when they are needed:

- when a reading is anomalous
- about once a second while the pointer is over the window
- every 30 seconds otherwise

A JSON recording from the command line or a collector set includes processes with every sample.

## Anomalies

A reading is anomalous when it is more than 3 standard deviations from the recent average of that counter. This distance is the *z-score*.

For example, if processor time has averaged 22% with a standard deviation of 5, a reading of 95% has a z-score of (95 − 22) ÷ 5 = 14.6 and is anomalous. A reading of 30% has a z-score of 1.6 and is not.

Anomalous readings are shaded on the graph and listed under **Anomalies**, with the top process for that kind of counter. Turn the shading off with **View ▼ > Highlight anomalies**.

## What to keep in mind

- Detection starts after 20 samples.
- When high load continues, it becomes the new normal and is no longer an anomaly. To be told about a fixed limit, use an [alert](Alerts.md).
- After an idle spell, the first process reading can be averaged over up to 30 seconds, so a brief culprit looks smaller than it was. In the demo, the first anomaly names `MsMpEng.exe` at 3.8%, and the next one, a second later, names `ffmpeg.exe` at 58.2%.
- Process I/O covers all reads and writes, including network and pipes.
- A busy process at the same moment is a strong hint, not proof of a cause.
