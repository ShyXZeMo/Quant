"""Run a multi-year D2 replay against the deterministic sample market.

Uses only a new disposable workspace and loopback HTTP. Does not start account
tasks or contact external services. Run against a release build for timing.
"""

import argparse
import json
import os
import subprocess
import tempfile
import time
from datetime import UTC, datetime
from http.client import HTTPConnection
from pathlib import Path
from urllib.parse import urlencode

from web_session import Account


def check_follow(api, criteria, seed, count):
    """Resume a large completed tape and check progress without an open page."""
    schedule = api("follow", {**criteria, "all_history": True})
    assert schedule["id"] == seed and schedule["ready"] and schedule["enabled"]
    start = time.monotonic()
    cutoff = (int(time.time()) - 5) // 60 * 60
    while schedule["cursor"] < cutoff or not schedule["added"]:
        if time.monotonic() - start > 180 or schedule["error"]:
            raise RuntimeError(schedule)
        time.sleep(0.3)
        schedule = api("follows")["follows"][0]
    paused = api("follow/control", {"id": seed, "action": "pause"})
    elapsed = time.monotonic() - start
    assert paused["phase"] == "paused"
    job = api("follow?id=" + seed)["job"]
    expected = (paused["cursor"] - int(datetime.fromisoformat(
        criteria["end"]).replace(tzinfo=UTC).timestamp())) // 60
    assert expected == paused["added"] and 0 < paused["last_count"] <= 2048
    assert job["result"]["samples"] == count + expected
    assert job["result"]["end_ts"] == paused["cursor"]
    assert job["start"] == schedule["start"]
    assert job["result"]["archive"] is None
    assert len(api("jobs")["research_jobs"]) == 1
    print(f"PASS {expected} additional closes in {elapsed:.2f}s on the existing "
          f"{count}-bar report, no duplicate jobs", flush=True)


def check(binary, web, follow=False):
    start = datetime(2019, 1, 1, tzinfo=UTC)
    end = datetime(2026, 12, 1, tzinfo=UTC)
    sample_count = int((end - start).total_seconds()) // 60
    with tempfile.TemporaryDirectory(prefix="qx-history-") as root:
        server = subprocess.Popen(
            [
                str(binary), "--data", root, "web", "--web-dir", str(web),
                "--no-open", "--no-runner", "--listen", "127.0.0.1:0",
            ],
            cwd=root, env={k: v for k, v in os.environ.items() if not k.startswith("QUANTXZEMO_")},
            stdout=subprocess.PIPE, encoding="utf8",
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        try:
            address = server.stdout.readline().split("http://")[1].split()[0]
            conn = HTTPConnection(address, timeout=400)
            headers = Account("all_history").authenticate(conn)

            def api(path, body=None, tape="sample"):
                payload = None if body is None else json.dumps(body)
                conn.request(
                    "GET" if body is None else "POST", "/api/desk/" + path, payload,
                    {**headers, "X-Quant-Tape": tape},
                )
                r = conn.getresponse()
                value = json.loads(r.read())
                if r.status >= 300:
                    raise RuntimeError(f"{path}: HTTP {r.status}, {str(value)[:300]}")
                return value

            revision = api("profiles")["revision"]
            criteria = {
                "strategy_id": "D2-1", "symbol": "ETH_USDT", "exchange": "gate",
                "end": end.date().isoformat(), "sample_seconds": 60, "revision": revision,
            }
            bounds = api("range", criteria)
            assert bounds["start"] == "2019-01-01T00:00"
            assert bounds["end"] == "2026-12-01T00:00"
            assert sample_count > 3_000_000
            before = time.monotonic()
            job = api("backtest", {**criteria, "all_history": True})
            assert job["start"] == bounds["start"] and job["end"] == bounds["end"]
            ident = job["id"]
            queued = time.monotonic()
            print(f"Queued {sample_count} trading minutes in {queued - before:.2f}s", flush=True)
            while job["status"] in ("queued", "running"):
                if time.monotonic() - before > 900:
                    raise TimeoutError(job["progress"])
                time.sleep(0.5)
                job = api("job/status?id=" + ident)
            assert job["status"] == "done", job.get("error")
            finished = time.monotonic()
            result = api("job?id=" + ident)["result"]
            archive = result["archive"]
            assert result["samples"] == sample_count and len(archive) == 64
            assert result["exchange"] == "gate" and result["sample_seconds"] == 60
            print(f"Completed in {finished - before:.2f}s incl. preparation, "
                  f"{result['samples']} samples incl. warm-up, {result['raw_candidates']} candidates, "
                  f"{result['fills']} fills", flush=True)
            query = urlencode({
                "symbol": "ETH_USDT", "interval": "1m", "exchange": "gate", "step": 86400,
                "start": int(start.timestamp()), "end": int(end.timestamp()),
            })
            chart = api("terminal/overview?" + query, tape=archive)
            assert chart["source"] == archive and len(chart["bars"]) == sample_count // 1440
            assert chart["bars"][0]["ts"] == start.timestamp()
            assert chart["bars"][-1]["ts"] == end.timestamp() - 86400
            assert not api("runners")["tasks"]
            print(f"PASS {len(chart['bars'])} daily candles from the frozen archive, "
                  f"report and chart read in {time.monotonic() - finished:.2f}s")
            if follow:
                check_follow(api, criteria, ident, sample_count)
            conn.close()
        finally:
            server.terminate()
            server.wait(timeout=15)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--web", type=Path, default=Path("web/dist"))
    parser.add_argument("--follow", action="store_true",
                        help="Continue the same D2 report up to the latest closed minute")
    opts = parser.parse_args()
    check(opts.binary.resolve(), opts.web.resolve(), opts.follow)
