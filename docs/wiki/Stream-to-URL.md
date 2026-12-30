# Stream to URL

`perfmon-rs` can send readings to a web address as it collects them, with the processes behind any unusual reading. Use it to watch a computer from a browser, or to feed your own monitoring service.

[![perfmon-rs streaming to a live dashboard](../images/stream-demo.gif)](https://github.com/asthanarht/perfmon-rs/releases/latest/download/perfmon-rs-stream-to-url.mp4)

**[Watch the full video (MP4, 2 minutes, captions, no sound)](https://github.com/asthanarht/perfmon-rs/releases/latest/download/perfmon-rs-stream-to-url.mp4)**

On this page:

- [Example: why is the office PC slow?](#example-why-is-the-office-pc-slow)
- [Without a window](#without-a-window)
- [From other computers](#from-other-computers)
- [What is sent](#what-is-sent)
- [Authentication](#authentication)

## Example: why is the office PC slow?

A PC in the office slows down now and then, and by the time someone looks, it is fine again. Here `perfmon-rs` sends its readings to a small dashboard, which keeps them and names the likely cause.

The dashboard is in the repository, and you can follow every step on one computer. The screenshots and results below are from a real run on one PC, named `OFFICE-PC` for the example.

You need [perfmon-rs](Installation.md) and Python 3.9 or later.

### 1. Start the dashboard

In PowerShell, download the two files of the [example](https://github.com/asthanarht/perfmon-rs/tree/main/examples/stream-dashboard) into a new folder, choose a secret and start it:

```powershell
mkdir stream-dashboard
cd stream-dashboard
$from = "https://raw.githubusercontent.com/asthanarht/perfmon-rs/main/examples/stream-dashboard"
Invoke-WebRequest "$from/dashboard.py" -OutFile dashboard.py
Invoke-WebRequest "$from/dashboard.html" -OutFile dashboard.html

$env:PERFMON_WEBHOOK_TOKEN = "choose-a-secret"
python dashboard.py
```

**Result:** it prints its address. Leave it running, and open the address in a browser.

```text
Dashboard: http://127.0.0.1:8080/
```

The dashboard accepts readings only from senders that know the secret. It saves them in `samples.db`, in the same folder.

### 2. Choose what to watch

Start `perfmon-rs`, choose **Add counters**, and add:

- `\Processor(_Total)\% Processor Time`
- `\Memory\Available MBytes`
- `\PhysicalDisk(_Total)\Disk Bytes/sec`

### 3. Open Stream to URL

Choose **Metrics ▼ > Stream to URL…**.

![The Metrics menu, with Stream to URL at the bottom](../images/stream-menu.png)

### 4. Fill it in and test it

| Field | Value |
|---|---|
| **URL** | `http://127.0.0.1:8080/ingest` |
| **Authentication** | **Bearer Token** |
| **Token** | The secret from step 1 |
| **Flush interval** | `2000` ms, the time between requests |

Leave **All samples** selected, and choose **Test URL**.

**Result:** the dashboard's own reply appears. A wrong secret shows `HTTP 401` and `Wrong or missing token.` instead.

![Test URL showing HTTP 200 OK and the reply of the dashboard](../images/stream-test.png)

### 5. Start streaming

Choose **Start streaming**, then **Close**.

**Result:** the toolbar shows **Streaming: 200**, the last HTTP status, and the readings appear in the browser.

![perfmon-rs on the left, the dashboard with the same three counters on the right](../images/stream-live.png)

### 6. Slow the computer down

Wait about 20 seconds, so that `perfmon-rs` learns what is normal. Then start something heavy: export a video, build a project or compress a large folder. In this run it was a video conversion with `ffmpeg`.

**Result:** the dashboard marks the unusual readings and names the process using the most of each resource. Here the processor reached 81.7% at 21:35:11, and `ffmpeg.exe` was using 74%.

![A processor spike on both sides, with ffmpeg.exe named as the top process](../images/stream-spike.png)

The top process is a strong lead, not proof. When work is spread over many small processes, it names only the largest.

### 7. Stop the dashboard

Press `Ctrl+C` in the dashboard's console, to see what happens when a server goes down.

**Result:** the toolbar shows **Stream failing**, and **Stream to URL…** gives the reason. `perfmon-rs` keeps collecting and holds the readings.

![Stream failing in perfmon-rs, and no data on the dashboard](../images/stream-offline.png)

### 8. Start it again

Run `python dashboard.py` again in the same console.

**Result:** after the next retry, within 30 seconds, the held readings arrive and the charts have no gap. In this run, 36 batches were delivered and none dropped.

![Streaming again, with complete charts](../images/stream-recovered.png)

A short outage like this one, of about 15 seconds, loses nothing. In a longer one, a batch is dropped after five failed tries, while the rest wait: a 100-second outage lost 2 of 190 readings. Up to 512 readings are held, about 8 minutes at one per second.

## Without a window

On a server, or in a script, the same example is one command. Set the secret in this console too:

```powershell
$env:PERFMON_WEBHOOK_TOKEN = "choose-a-secret"
perfmon-rs --headless `
  -c "\Processor(_Total)\% Processor Time" `
  -c "\Memory\Available MBytes" `
  -c "\PhysicalDisk(_Total)\Disk Bytes/sec" `
  --push-url http://127.0.0.1:8080/ingest `
  --push-token-env PERFMON_WEBHOOK_TOKEN `
  -d 60
```

**Result**, from a run where the dashboard was stopped for 15 seconds:

```text
Streaming to http://127.0.0.1:8080/ingest
Push failed: Could not connect: No connection could be made because the target machine actively refused it. (os error 10061)
Push works again
Batches delivered: 31, dropped: 0
```

All the readings were in `samples.db` afterwards, one per second, with no gap. `-d 60` stops after 60 seconds; leave it out to run until you press `Ctrl+C`.

To send only the unusual readings, add `--push-anomalies-only`.

## From other computers

The example dashboard answers only its own computer. To collect from others, put it behind a web server with HTTPS, such as Caddy or nginx, and use its `https://` address as the URL. Each computer then appears under its own name.

`perfmon-rs` refuses to send a secret to another computer over plain `http`, because anyone on the network could read it. The dashboard page itself has no sign-in, so let only people you trust reach it.

To use your own service instead, accept the JSON below and answer with any 2xx status.

## What is sent

Choose **Metrics > Stream to URL…**, or use `--push-url`. **Test URL** gets a token if one is needed, sends one marked sample and shows the reply. While streaming, the toolbar shows the last HTTP status.

Each batch is one POST:

```json
{
  "host": "WEB01",
  "timestamp_utc": "2026-01-15T09:30:02.000Z",
  "sequence": 1,
  "interval_ms": 1000,
  "samples": [
    {
      "timestamp_utc": "2026-01-15T09:30:01.000Z",
      "counters": { "\\Processor(_Total)\\% Processor Time": 97.5 },
      "anomalies": [
        { "counter": "\\Processor(_Total)\\% Processor Time", "value": 97.5, "z_score": 5.2 }
      ],
      "top_processes": {
        "timestamp_utc": "2026-01-15T09:30:01.000Z",
        "cpu": [{ "pid": 4242, "name": "build.exe", "cpu_percent": 81.0, "working_set_bytes": 104857600, "io_bytes_per_sec": 0.0 }],
        "memory": [],
        "io": []
      }
    }
  ]
}
```

`anomalies` and `top_processes` appear only when a reading is anomalous. `--push-anomalies-only` sends nothing else. Test batches have `"test": true`.

- **Delivery.** Up to 512 samples wait for a slow endpoint, then the oldest are dropped. Network errors and HTTP 408, 429 and 5xx are tried up to 5 times, waiting 1 s at first and up to 30 s. Any other error drops the batch. A retry can deliver a batch twice; it keeps its `sequence`.
- **Privacy.** Batches contain the computer name, and process names with anomalies. With `http` they are sent unencrypted.

## Authentication

| `--push-auth` | Sends | Options |
|---|---|---|
| `none` | Nothing | |
| `bearer` | `Authorization: Bearer <token>` | `--push-token-env` |
| `header` | A header of your choice | `--push-header-name`, `--push-token-env` |
| `managed-identity` | A token for the Azure VM's identity | `--push-mi-resource`, `--push-mi-client-id` |
| `oauth2` | A token from the client credentials flow | `--push-oauth-token-url`, `--push-oauth-client-id`, `--push-oauth-scope`, `--push-token-env` for the client secret |

`--push-token-env` takes the name of an environment variable, never the secret itself. `--push-auth` can be left out when the other options make it clear.

```powershell
# An API key
perfmon-rs --headless -p general --push-url https://example.com/ingest `
  --push-header-name X-API-Key --push-token-env PERFMON_API_KEY

# The identity of an Azure virtual machine
perfmon-rs --headless -p general --push-url https://example.com/ingest `
  --push-auth managed-identity --push-mi-resource https://example.com
```

- **Tokens** from Azure and OAuth2 are kept in memory only and renewed 60 seconds before they expire, or when the server answers 401.
- **Managed identity** uses the metadata service of Azure virtual machines. App Service and Azure Arc work differently and are not supported.
- **Plain `http`.** Credentials are refused unless the server is on this computer, or you pass `--allow-insecure-http` or tick the box in the window. That choice is never saved.
- **Secrets on disk.** Typed secrets are never saved; profiles and collector sets hold only the names of variables. The URL is saved as typed, so keep keys out of it, or write `${PERFMON_KEY}` in their place.
- **Variables.** Profiles, and what you type in the window, can use only variables starting with `PERFMON_`, so that a profile from someone else cannot send your other secrets away. `--push-token-env` accepts any.

### OAuth2 example

```powershell
$env:PERFMON_CLIENT_SECRET = "..."
perfmon-rs --headless -p general --push-url https://example.com/ingest `
  --push-auth oauth2 `
  --push-oauth-token-url https://login.example.com/oauth2/token `
  --push-oauth-client-id my-client --push-oauth-scope metrics.write `
  --push-token-env PERFMON_CLIENT_SECRET
```

Authentication is tested against mock servers. Managed identity has not yet been tried on a real Azure virtual machine.
