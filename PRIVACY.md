# Privacy policy for perfmon-rs

Last updated: December 30, 2026

perfmon-rs is a free, open source performance monitor for Windows. It has no accounts, ads, telemetry or analytics, and sends nothing to its developer.

## What it reads

It reads Windows performance counters, and the names, process IDs, and processor, memory and disk use of running programs, to show what is using your computer.

## What it keeps

Profiles, data collector sets, recordings, and logs you export are files on your computer. Recordings and exports in JSON can include the names of running programs. They stay until you delete them. If you installed the app from the Microsoft Store, uninstalling it also deletes the collector sets and recordings in its own data folder.

Passwords, tokens and keys that you type into the app are held in memory only and are never saved.

## What it sends, only if you turn it on

- **Stream to URL** sends your computer name, counter readings, and the names of programs behind unusual readings to the address you choose. If you choose a sign-in method that needs a token, the app also contacts the token service for it.
- **Alerts** can send an alert to that same address, or run a command you choose.
- **The Prometheus endpoint** lets other programs read the counters. It accepts connections from your own computer only, unless you set another address.

Whoever runs the address you choose is responsible for what they do with the data.

## Contact

Open an issue at https://github.com/asthanarht/perfmon-rs/issues.
