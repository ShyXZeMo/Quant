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


def check(binary, web, follow=False, timeline=False):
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
            if timeline:
                # UT-A1 has deterministic entries and exits on the offline sample tape.
                criteria.update(strategy_id="UT-A1", research_settings={"initial_usdt": 3000})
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
            stream = None
            cursor = updates = 0
            candles, fills = [], []
            while job["status"] in ("queued", "running"):
                if time.monotonic() - before > 900:
                    raise TimeoutError(job["progress"])
                time.sleep(0.5)
                job = api("job/status?id=" + ident)
                progress = (job.get("market") or {}).get("preview") or {}
                assert not any(progress.get(key) for key in ("latest", "running", "loading_from"))
                current = progress.get("replay")
                if not timeline or not current or current["bytes"] == cursor:
                    continue
                if stream is None:
                    stream = current["id"]
                assert stream == current["id"] and job["status"] == "running"
                assert not job.get("result") and not job["market"]["phase"]
                params = urlencode({"id": ident, "stream": stream, "after": cursor})
                delta = api("job/timeline?" + params)
                if not delta:
                    continue  # Completion can race the final read.
                head = delta["head"]
                assert head["id"] == stream and delta["after"] == cursor <= head["bytes"]
                assert start.timestamp() == head["start"] < head["end"] <= end.timestamp()
                for row in delta["events"]:
                    if isinstance(row, list):
                        assert row[0] == head["start"] + len(candles) * head["step"]
                        assert row[0] + head["step"] <= head["end"]
                        assert row[3] <= min(row[1], row[4]) <= max(row[1], row[4]) <= row[2]
                        candles.append(row)
                    else:
                        assert row["ts"] < head["end"] and row["visible_at"] <= head["end"]
                        fills.append(row)
                assert len(candles) == head["bars"] and len(fills) == head["fills"]
                cursor = head["bytes"]
                updates += 1
            assert job["status"] == "done", job.get("error")
            finished = time.monotonic()
            result = api("job?id=" + ident)["result"]
            if timeline:
                assert updates >= 2 and candles and fills, (updates, len(candles), len(fills))
                assert fills == result["order_fills"][:len(fills)]
                params = urlencode({"id": ident, "stream": stream, "after": 0})
                assert api("job/timeline?" + params) is None
                assert not list(Path(root).glob("workspaces/*/cache/replay-*"))
                print(f"PASS {updates} updates, {len(candles)} candles, {len(fills)} receipts "
                      "identical to the final report. Temporary data removed.", flush=True)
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
                        help="Continue the same report up to the latest closed minute")
    parser.add_argument("--timeline", action="store_true",
                        help="Compare the active chart and fills with the final report")
    opts = parser.parse_args()
    check(opts.binary.resolve(), opts.web.resolve(), opts.follow, opts.timeline)
