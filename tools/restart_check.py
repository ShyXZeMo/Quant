"""Interrupt a real local worker and wait for normal lease expiry in a throwaway workspace."""

import argparse
import json
import os
import subprocess
import tempfile
import time
from http.client import HTTPConnection
from pathlib import Path

from benchmark import generate
from web_session import Account


def check(release):
    exe = release / ("QuantXZeMo.exe" if os.name == "nt" else "quantxzemo")
    with tempfile.TemporaryDirectory(prefix="qx-lease-") as d:
        root = Path(d)
        cmd = [str(exe), "--data", str(root / "store")]
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

        def cli(*args):
            return subprocess.check_output(
                cmd + list(args), cwd=root, encoding="utf8", creationflags=flags
            ).strip()

        def start(*args):
            return subprocess.Popen(
                cmd + list(args),
                cwd=root,
                stdout=subprocess.PIPE,
                encoding="utf8",
                creationflags=flags,
            )

        active = []

        def worker():
            proc = start("worker")
            active.append(proc)
            return proc

        def web():
            proc = start("web", "--no-worker", "--no-open", "--listen", "127.0.0.1:0")
            active.append(proc)
            addr = proc.stdout.readline().split("http://")[1].split()[0]
            return proc, HTTPConnection(addr, timeout=10)

        def api(path, body=None):
            http.request(
                "GET" if body is None else "POST",
                "/api/" + path,
                body=None if body is None else json.dumps(body).encode(),
                headers=headers,
            )
            res = http.getresponse()
            value = json.loads(res.read())
            if res.status >= 300:
                raise RuntimeError(value)
            return value

        def stop(p):
            if p.poll() is None:
                p.kill()
                p.wait(timeout=10)

        def wait_status(status, seconds):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                row = api("jobs/" + job_id)
                if row["status"] == status:
                    return row
                if row["status"] == "failed":
                    raise RuntimeError(row["error"])
                time.sleep(0.03 if status == "running" else 0.25)
            raise TimeoutError(status)

        try:
            generate(root / "prices.csv", 500000)
            cli(
                "archive",
                "--spec",
                str(release / "examples/trend.json"),
                "--csv",
                "prices.csv",
                "--output",
                "spec.json",
            )
            account = Account("recovery")
            host, http = web()
            headers = account.authenticate(http)
            job = json.loads((root / "spec.json").read_bytes())
            job_id = api("jobs", {"job": job})["id"]
            first = worker()
            running = wait_status("running", 10)
            stop(first)
            http.close()
            stop(host)
            begin = time.monotonic()
            host, http = web()
            worker()
            completed = wait_status("completed", 90)
            elapsed = time.monotonic() - begin
            assert completed["started"] > running["started"]
            assert completed["done"] == completed["total"] == 500000
            expected = json.loads(
                cli("backtest", "--offline", "--spec", "spec.json", "--output", "full")
            )
            assert completed["summary"] == expected
            assert api("jobs/" + job_id + "/files/summary.json") == expected
            http.close()
            print("Worker restarted, reclaimed after lease expiry, and matched independent replay")
            print(f"Rows 500000, elapsed since restart {elapsed:.2f}s")
        finally:
            for proc in reversed(active):
                stop(proc)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    check(parser.parse_args().folder.resolve())
