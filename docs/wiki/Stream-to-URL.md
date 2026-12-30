# Stream to URL

`perfmon-rs` can send samples to a web service as they are collected, as JSON in HTTP POST requests.

## Try it on your own computer

Save this as `receiver.py`. It needs only Python:

```python
from http.server import BaseHTTPRequestHandler, HTTPServer
import json

class Receiver(BaseHTTPRequestHandler):
    def do_POST(self):
        batch = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        for sample in batch["samples"]:
            print(sample["timestamp_utc"], sample["counters"], flush=True)
        self.send_response(204)
        self.end_headers()

HTTPServer(("127.0.0.1", 8080), Receiver).serve_forever()
```

Run `python receiver.py`, and in another console:

```powershell
perfmon-rs --headless -c "\Processor(_Total)\% Processor Time" --push-url http://127.0.0.1:8080/ -d 5
```

The receiver prints:

```text
2026-12-30T04:18:05.265Z {'\\Processor(_Total)\\% Processor Time': 24.86786012405323}
2026-12-30T04:18:06.265Z {'\\Processor(_Total)\\% Processor Time': 23.787086967623374}
```

## In the window

1. Choose **Metrics ▼ > Stream to URL…**.
2. Type the URL and choose how to authenticate.
3. Set **Flush interval**, the time between requests, and choose **All samples** or **Anomalies only**.
4. Choose **Test URL**, then **Start streaming**.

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
