"""Prove that an independent runner outlives HTTP and resumes paper accounts.

Only a new temporary store, the bundled sample tape and loopback HTTP are used.
"""

import argparse
import json
import os
import sqlite3
import subprocess
import tempfile
import time
from http.client import HTTPConnection
from pathlib import Path

from web_session import Account


def check(exe, web):
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    env = {k: v for k, v in os.environ.items() if not k.startswith("QUANTXZEMO_")}
    login = Account("runner_check")
    children = []

    def start(*args):
        child = subprocess.Popen(
            cmd + list(args), cwd=directory, stdout=subprocess.PIPE,
            env=env, creationflags=flags, encoding="utf8",
        )
        children.append(child)
        return child

    def stop(proc):
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=15)
        proc.stdout.close()

    def server():
        proc = start("web", "--no-open", "--no-runner", "--web-dir", str(web),
                     "--listen", "127.0.0.1:0")
        addr = proc.stdout.readline().split("http://")[1].split()[0]
        conn = HTTPConnection(addr, timeout=20)
        headers = login.authenticate(conn)
        headers.update({"X-Quant-Tape": "sample", "X-Quant-Page": "terminal"})

        def api(path, body=None):
            conn.request("GET" if body is None else "POST", "/api/desk/" + path,
                         body=None if body is None else json.dumps(body).encode(), headers=headers)
            res = conn.getresponse()
            data = json.loads(res.read())
            if res.status != 200:
                raise RuntimeError((path, res.status, data))
            return data

        return proc, conn, api

    def until(fetch, valid, timeout=50):
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            item = fetch()
            if valid(item):
                return item
            time.sleep(0.3)
        raise TimeoutError(str(item)[:650])

    def runner():
        proc = start("runner")
        assert "QuantXZeMo" in proc.stdout.readline(), "runner failed to start"
        return proc

    with tempfile.TemporaryDirectory(prefix="qx-runner-") as directory:
        cmd = [str(exe), "--data", str(Path(directory) / "store")]
        try:
            owner = runner()
            duplicate = subprocess.run(cmd + ["runner"], check=False, cwd=directory, capture_output=True,
                                       env=env, timeout=10, creationflags=flags)
            assert duplicate.returncode != 0 and b"--no-runner" in duplicate.stderr
            http, conn, api = server()
            view = api("runners")
            assert view["runner_online"] and not view["live_enabled"]
            end = int(time.time() // 60 - 3) * 60
            start_at = end - 86400
            def minute(n):
                return time.strftime("%Y-%m-%dT%H:%M", time.gmtime(n))
            job = api("backtest", {"strategy_id": "A3-1", "revision": api("profiles")["revision"],
                      "symbol": "ETH_USDT", "sample_seconds": 10, "start": minute(start_at),
                      "end": minute(end)})
            until(lambda: api("job/status?id="+job["id"]), lambda x: x["status"]=="done")
            targets = []
            for label in ["one", "two"]:
                a = api("accounts/save", {"label": label, "exchange":"gate","environment":"paper"})
                targets.append({"job_id":job["id"],"account_id":a["id"],"revision":a["revision"],"follow":True})
            first, second = api("runner/batch", {"targets":targets})
            def details(task):
                r=api("runners?task_id="+task["id"])
                current=next(t for t in r["tasks"] if t["id"]==task["id"])
                assert current["state"] not in ("failed", "reconcile"), current
                return current["state"], (r["activity"] or {}).get("view",{}).get("last_ts") or 0
            until(lambda: details(first),lambda v: v[0]=="running" and v[1]>end)
            prior = until(lambda: details(second),lambda v: v[0]=="running" and v[1]>end)[1]
            api("runner/stop",{"task_id":first["id"],"generation":first["generation"]})
            stopped = details(first)[1]
            conn.close()
            stop(http)
            # Observe actual commits during the outage. The runner waits for
            # settled samples and polls independently of the test's wall clock.
            ledger = (Path(directory) / "store" / "execution" / "gate" / "paper"
                      / ("desk-" + second["id"]) / "ledger.sqlite3")
            def committed():
                assert owner.poll() is None, "runner exited during HTTP outage"
                reader = sqlite3.connect(ledger.as_uri() + "?mode=ro", uri=True, timeout=3)
                try:
                    row = reader.execute("SELECT view FROM machine WHERE singleton=1").fetchone()
                    return json.loads(row[0])["last_ts"]
                finally:
                    reader.close()
            baseline = committed()
            assert baseline >= prior
            observed = until(committed, lambda ts: ts > baseline)
            stop(owner)
            http, conn, api=server()
            offline=details(second)[1]
            assert offline >= observed > prior, (offline, observed, prior)
            assert details(first)==("stopped",stopped)
            owner=runner()
            after=until(lambda:details(second),lambda v: v[0]=="running" and v[1]>offline)[1]
            assert details(first)==("stopped",stopped)
            api("runner/stop",{"task_id":second["id"],"generation":second["generation"]})
            conn.close()
            print(f"PASS runner HTTP restart {prior} -> {offline}, runner restart -> {after}, stopped {stopped}")
        finally:
            for child in children:
                stop(child)


if __name__ == "__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--web",type=Path)
    args=parser.parse_args()
    check(args.binary.resolve(), (args.web or args.binary.parent/"web").resolve())
