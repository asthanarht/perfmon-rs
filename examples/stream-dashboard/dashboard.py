"""A small dashboard for perfmon-rs "Stream to URL". Needs only Python 3.9 or later.

    $env:PERFMON_WEBHOOK_TOKEN = "choose-a-secret"
    python dashboard.py

perfmon-rs sends to http://127.0.0.1:8080/ingest, and http://127.0.0.1:8080/ shows the result.
"""

import hmac
import json
import os
import sqlite3
import sys
from contextlib import closing
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ADDRESS = ("127.0.0.1", 8080)
TOKEN = os.environ.get("PERFMON_WEBHOOK_TOKEN", "")
DATABASE = "samples.db"
MINUTES = 2
MAX_BODY = 8 * 1024 * 1024
PAGE = Path(__file__).with_name("dashboard.html")


def database():
    db = sqlite3.connect(DATABASE, timeout=10)
    db.execute(
        "CREATE TABLE IF NOT EXISTS samples ("
        "computer TEXT, time TEXT, sample TEXT, PRIMARY KEY (computer, time))"
    )
    return db


class Dashboard(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/ingest":
            return self.reply(404, "Send to /ingest.")
        expected = f"Bearer {TOKEN}".encode()
        if not hmac.compare_digest(self.headers.get("Authorization", "").encode(), expected):
            return self.reply(401, "Wrong or missing token.")
        try:
            length = int(self.headers.get("Content-Length", 0))
            if not 0 < length <= MAX_BODY:
                return self.reply(413, "The batch is empty or too large.")
            batch = json.loads(self.rfile.read(length))
            computer = batch["host"]
            rows = [(computer, s["timestamp_utc"], json.dumps(s)) for s in batch["samples"]]
        except (ValueError, KeyError, TypeError):
            return self.reply(400, "This is not a perfmon-rs batch.")
        if batch.get("test"):
            return self.reply(200, f"Hello {computer}, the dashboard is ready.")
        # A retry can deliver a batch twice, so the same sample replaces itself.
        with closing(database()) as db, db:
            db.executemany("INSERT OR REPLACE INTO samples VALUES (?, ?, ?)", rows)
        self.reply(200, f"Stored {len(rows)} samples.")

    def do_GET(self):
        if self.path == "/":
            self.reply(200, PAGE.read_text(encoding="utf-8"), "text/html")
        elif self.path == "/data":
            since = datetime.now(timezone.utc) - timedelta(minutes=MINUTES)
            with closing(database()) as db:
                rows = db.execute(
                    "SELECT computer, sample FROM samples WHERE time > ? ORDER BY time",
                    (since.strftime("%Y-%m-%dT%H:%M:%S"),),
                ).fetchall()
            computers = {}
            for computer, sample in rows:
                computers.setdefault(computer, []).append(json.loads(sample))
            self.reply(200, json.dumps(computers), "application/json")
        else:
            self.reply(404, "Not found.")

    def reply(self, status, text, kind="text/plain"):
        body = text.encode()
        self.send_response(status)
        self.send_header("Content-Type", f"{kind}; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        if self.command == "POST":
            super().log_message(format, *args)


if __name__ == "__main__":
    if not TOKEN:
        sys.exit("Set PERFMON_WEBHOOK_TOKEN to a secret first.")
    print(f"Dashboard: http://{ADDRESS[0]}:{ADDRESS[1]}/", flush=True)
    try:
        ThreadingHTTPServer(ADDRESS, Dashboard).serve_forever()
    except KeyboardInterrupt:
        pass
