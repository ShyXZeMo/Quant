"""Repeatable end-to-end benchmark. Uses a fresh local directory and synthetic prices."""

import argparse
import ctypes
import http.client
import json
import math
import os
import platform
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

from web_session import Account

ROOT = Path(__file__).resolve().parents[1]
TEMPLATE = ROOT / "examples" / "trend.json"


def generate(path, rows):
    # 5 minute UTC bars. Repeated cycles are solely for measuring resource use.
    cycle = [
        round(2300 + 25 * math.sin(i * math.pi / 72) + 5 * math.sin(i * math.pi / 8), 2)
        for i in range(144)
    ]
    with path.open("x", encoding="ascii", newline="") as file:
        file.write("ts,open,high,low,close,volume\n")
        for i in range(rows):
            op, close = cycle[i % 144], cycle[(i + 1) % 144]
            file.write(
                f"{1735689900 + i * 300},{op},{max(op, close) + 1:.2f},{min(op, close) - 1:.2f},{close},100\n"
            )


def peak_kib(pid):
    if platform.system() == "Windows":
        # The kernel supplies the high water mark for our child process.
        from ctypes import wintypes as w

        class Counters(ctypes.Structure):
            _fields_ = [("cb", w.DWORD), ("faults", w.DWORD)] + [
                (name, ctypes.c_size_t)
                for name in ("peak", "current", "pp", "p", "np", "n", "page", "peakpage")
            ]

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = w.HANDLE
        kernel.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
        kernel.CloseHandle.argtypes = [w.HANDLE]
        get_memory = ctypes.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
        get_memory.argtypes = [w.HANDLE, ctypes.POINTER(Counters), w.DWORD]
        handle = kernel.OpenProcess(0x410, False, pid)
        if not handle:
            return 0
        try:
            state = Counters()
            state.cb = ctypes.sizeof(state)
            if get_memory(handle, ctypes.byref(state), state.cb):
                return state.peak // 1024
        finally:
            kernel.CloseHandle(handle)
        return 0
    try:
        fields = Path(f"/proc/{pid}/status").read_text().splitlines()
        return next(int(line.split()[1]) for line in fields if line.startswith("VmHWM:"))
    except (FileNotFoundError, ProcessLookupError, StopIteration):
        return 0


def latency(values):
    return {
        "calls": len(values),
        "median_ms": round(statistics.median(values), 3),
        "p95_ms": round(sorted(values)[math.ceil(0.95 * len(values)) - 1], 3),
        "max_ms": round(max(values), 3),
    }


def bench(binary, rows, root):
    csv = root / "prices.csv"
    spec = root / "job.json"
    generate(csv, rows)
    cmd = [str(binary), "--data", str(root / "data")]
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

    def cli(*args):
        return subprocess.check_output(cmd + list(args), encoding="utf8", creationflags=flags)

    begin = time.monotonic()
    meta = json.loads(
        cli("archive", "--csv", str(csv), "--spec", str(TEMPLATE), "--output", str(spec))
    )
    assert meta["rows"] == rows
    archive_secs = time.monotonic() - begin
    server = subprocess.Popen(
        cmd
        + [
            "web",
            "--listen",
            "127.0.0.1:0",
            "--web-dir",
            str(ROOT / "web/dist"),
            "--no-open",
            "--no-worker",
        ],
        stdout=subprocess.PIPE,
        encoding="utf8",
        creationflags=flags,
    )
    worker = None
    try:
        line = server.stdout.readline()
        host = line.split("http://")[1].split()[0]
        connection = http.client.HTTPConnection(host, timeout=30)
        headers = Account("benchmark").authenticate(connection)

        def api(path, body=None):
            before = time.monotonic()
            connection.request(
                "GET" if body is None else "POST",
                "/api/" + path,
                body,
                headers=headers,
            )
            response = connection.getresponse()
            value = json.loads(response.read())
            if response.status >= 300:
                raise RuntimeError(value)
            return (time.monotonic() - before) * 1000, value

        idle = [api("me")[0] for _ in range(40)]
        job = json.loads(spec.read_bytes())
        payload = json.dumps({"job": job}, ensure_ascii=False).encode()
        t1, first = api("jobs", payload)
        t2, second = api("jobs", payload)
        start = time.monotonic()
        worker = subprocess.Popen(cmd + ["worker"], creationflags=flags)
        peak = 0
        active = []
        completed = {}
        deadline = start + 600
        while len(completed) < 2:
            assert time.monotonic() < deadline and worker.poll() is None, (
                "Worker stopped or timed out"
            )
            active.append(api("me")[0])
            peak = max(peak, peak_kib(worker.pid))
            for row in api("jobs")[1]:
                if row["status"] == "failed":
                    raise RuntimeError(row["error"])
                if row["status"] == "completed" and row["id"] not in completed:
                    assert row["summary"]["samples"] == rows
                    completed[row["id"]] = time.monotonic() - start
            time.sleep(0.02)
        connection.close()
        first_s = completed[first["id"]]
        total = completed[second["id"]]
        result = {
            "platform": platform.system(),
            "engine": cli("--version").strip(),
            "rows_per_job": rows,
            "jobs": 2,
            "ingest_seconds": round(archive_secs, 3),
            "compressed_bytes": sum(
                f.stat().st_size for f in (root / "data/market").rglob("*.parquet")
            ),
            "submit_ms": [round(t1, 3), round(t2, 3)],
            "first_complete_seconds": round(first_s, 3),
            "both_complete_seconds": round(total, 3),
            "rows_per_second": round(2 * rows / total),
            "peak_worker_kib": peak,
            "peak_web_kib": peak_kib(server.pid),
            "idle_me": latency(idle),
            "loaded_me": latency(active),
        }
        print(json.dumps(result, ensure_ascii=False, indent=2))
    finally:
        for child in (worker, server):
            if child and child.poll() is None:
                child.terminate()
                child.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rows", type=int, default=100000)
    parser.add_argument(
        "--binary",
        type=Path,
        default=ROOT / "target/release" / ("quantxzemo.exe" if os.name == "nt" else "quantxzemo"),
    )
    parser.add_argument("--csv-only", type=Path)
    args = parser.parse_args()
    if not 1000 <= args.rows <= 10_000_000:
        parser.error("Choose 1,000 to 10,000,000 bars.")
    if args.csv_only:
        generate(args.csv_only, args.rows)
    else:
        with tempfile.TemporaryDirectory(prefix="qx-load-") as folder:
            bench(args.binary.resolve(), args.rows, Path(folder))
