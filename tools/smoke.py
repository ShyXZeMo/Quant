"""Black-box checks of a native distribution. No exchange or user data access."""

import argparse
import hashlib
import http.client
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

from web_session import Account


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check(folder, previous=None):
    exe = folder / ("QuantXZeMo.exe" if os.name == "nt" else "quantxzemo")
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    for line in (folder / "SHA256SUMS").read_text(encoding="utf8").splitlines():
        expected, name = line.split("  ", 1)
        assert sha(folder / name) == expected, name
    with tempfile.TemporaryDirectory(prefix="qx-check-") as directory:
        root = Path(directory)
        data = root / "工作区 数据"

        def run(*args, binary=exe, ok=True):
            p = subprocess.run(
                [str(binary), "--data", str(data), *map(str, args)],
                cwd=root,
                check=False,
                capture_output=True,
                encoding="utf8",
                creationflags=flags,
                timeout=90,
            )
            if (p.returncode == 0) != ok:
                raise RuntimeError(p.stderr[-800:] or "unexpected return code")
            return p.stdout.strip()

        examples = folder / "examples"
        book = examples / "rising.json"
        job = json.loads(book.read_bytes())
        account = Account("sample")

        def verify_web(binary, register=False):
            proc = subprocess.Popen(
                [
                    str(binary),
                    "--data",
                    str(data),
                    "web",
                    "--no-open",
                    "--no-worker",
                    "--listen",
                    "127.0.0.1:0",
                ],
                cwd=root,
                stdout=subprocess.PIPE,
                encoding="utf-8",
                creationflags=flags,
            )
            try:
                address = proc.stdout.readline().split("http://")[1].split()[0]
                conn = http.client.HTTPConnection(address, timeout=15)
                conn.request("GET", "/api/me")
                response = conn.getresponse()
                assert response.status == 401
                response.read()
                checks = [("/", b"QuantXZeMo"), ("/health", b'"ok":true')]
                headers = {}
                if binary == exe:
                    headers = account.authenticate(conn)
                    checks.append(("/api/me", b"sample"))
                    if not register:
                        checks.append(("/api/execution", b"1016.379"))
                for path, content in checks:
                    conn.request("GET", path, headers=headers)
                    response = conn.getresponse()
                    assert response.status == 200 and content in response.read(), path
                conn.close()
            finally:
                proc.terminate()
                proc.wait(timeout=10)

        if previous:
            verify_web(previous)
        verify_web(exe, register=True)
        assert account.workspace
        run("workspace", "--id", "sample", ok=False)
        results = {}
        for key in ["rising", "falling", "trend", "linked"]:
            path = root / key
            result = json.loads(
                run("backtest", "--offline", "--spec", examples / (key + ".json"), "--output", path)
            )
            run("verify", "--report", path)
            if key in ["rising", "falling"]:
                assert result["cash"] == {"rising": 1016.379, "falling": 1010.385}[key]
                assert result["fills"] == 4 and result["long_lots"] == result["short_lots"] == 0
            results[key] = sha(path / "summary.json")
            print("HASH", key, results[key])
        run("backtest", "--offline", "--spec", book, "--output", root / "rising", ok=False)
        assert sha(root / "rising/summary.json") == results["rising"]
        job["data"]["bars"] = job["data"]["bars"][:3]
        prefix = root / "prefix.json"
        prefix.write_text(json.dumps(job), encoding="utf8")
        run(
            "backtest",
            "--offline",
            "--spec",
            prefix,
            "--output",
            root / "begin",
            binary=previous or exe,
        )
        run(
            "backtest",
            "--offline",
            "--spec",
            book,
            "--output",
            root / "end",
            "--resume",
            root / "begin",
        )
        assert sha(root / "end/summary.json") == results["rising"]
        out = root / "archived.json"
        run("archive", "--spec", book, "--output", out)
        run("backtest", "--offline", "--spec", out, "--output", root / "archived")
        assert sha(root / "archived/summary.json") == results["rising"]
        run(
            "scan",
            "--spec",
            examples / "trend.json",
            "--grid",
            examples / "grid.json",
            "--output",
            root / "sweep",
        )
        assert len(json.loads((root / "sweep/ranking.json").read_bytes())) == 6
        run(
            "collect",
            "--instrument",
            examples / "public/gate.json",
            "--response",
            examples / "public/candles.json",
            "--interval-secs",
            "60",
            "--end",
            "1704067380",
            "--count",
            "3",
        )
        run("events", "--file", examples / "public/events.json")
        run("import", "--file", folder / "config/ut-hull.json", "--output", root / "config.json")
        # Compile from the files actually shipped, including the standalone factor library.
        sources = sorted((folder / "config/strategies").glob("*.qxs"))
        library = folder / "config/factors.json"
        assert len(sources) == 16 and library.is_file()
        for source in sources:
            profile = root / f"{source.stem}.json"
            inspection = json.loads(
                run("compile", "--file", source, "--factors", library, "--output", profile)
            )
            assert json.loads(profile.read_bytes())["profile"]["id"] == source.stem
            if source.stem.startswith("HS-OI-"):
                assert inspection["open_interest_delays"] == [0, 300]
            original = json.loads(run("import", "--file", source))
            imported = json.loads(run("import", "--file", profile))
            for field in ("strategy", "simulation"):
                assert original[field] == imported[field], (source.stem, field)
        print(f"QXS catalog and {len(sources)} strategy round trips passed")
        for source in [book, out, root / "config.json"]:
            assert json.loads(run("validate", "--strategy", source))["nodes"] > 0
        if previous:
            old = json.loads(
                run(
                    "trader",
                    "--workspace",
                    account.workspace,
                    "--account",
                    "qa",
                    "--spec",
                    prefix,
                    binary=previous,
                )
            )
            assert old["samples"] == 3
        for args in [[], ["--receipts", examples / "receipts.json"]]:
            row = json.loads(
                run(
                    "trader",
                    "--workspace",
                    account.workspace,
                    "--account",
                    "qa",
                    "--spec",
                    book,
                    *args,
                )
            )
            assert row["cash"] == 1016.379 and row["fills"] == 4
        backup = root / "snapshot"
        run("backup", "--output", backup)
        run("check-backup", "--from", backup)
        restored = root / "restored"
        run("restore", "--from", backup, "--output", restored)
        assert (restored / "TRADING_DISABLED").is_file()
        assert not (restored / "auth").exists()
        accounts_backup = root / "with-accounts"
        run("backup", "--include-accounts", "--output", accounts_backup)
        run("restore", "--from", accounts_backup, "--output", root / "with-users")
        assert (root / "with-users/auth/accounts.sqlite3").is_file()
        run("restore", "--from", backup, "--output", restored, ok=False)

        # The web process may stop and the upstream publisher may disappear.
        # The independent account must continue from the last committed sample.
        stream = root / "stream.log"
        errors = root / "stream.err"
        with stream.open("wb") as stdout, errors.open("wb") as stderr:
            command = [
                str(exe),
                "--data",
                str(data),
                "trader",
                "--workspace",
                account.workspace,
                "--account",
                "stream",
                "--spec",
                str(prefix),
                "--follow",
            ]
            proc = subprocess.Popen(
                command, cwd=root, stdout=stdout, stderr=stderr, creationflags=flags
            )
            try:

                def await_output(file, text):
                    limit = time.monotonic() + 20
                    while text not in file.read_text(encoding="utf8", errors="replace"):
                        if proc.poll() is not None or time.monotonic() > limit:
                            raise RuntimeError(
                                "Follow process lost: " + errors.read_text(encoding="utf8")[-500:]
                            )
                        time.sleep(0.1)

                await_output(stream, '"samples":3')
                verify_web(exe)
                prefix.unlink()
                await_output(errors, "未推进")
                prefix.write_text('{"bad":', encoding="utf8")
                await_output(errors, "JSON 字段检查失败")
                bookcopy = root / "new-input"
                bookcopy.write_bytes(book.read_bytes())
                bookcopy.replace(prefix)
                await_output(stream, '"samples":9')
                row = json.loads(stream.read_text(encoding="utf8").splitlines()[-1])
                assert row["cash"] == 1016.379 and row["fills"] == 4
                verify_web(exe)
                assert proc.poll() is None
            finally:
                proc.terminate()
                proc.wait(timeout=10)
        print("Independent trader resumed after input loss and web restart")
        if previous:
            # Use the prior compatible binary with the same disposable database,
            # including later execution ledger entries. Never restore over the database.
            again = json.loads(
                run(
                    "backtest",
                    "--spec",
                    book,
                    "--offline",
                    "--output",
                    root / "rollback",
                    binary=previous,
                )
            )
            assert again["cash"] == 1016.379
            for binary in [previous, exe]:
                ledger = json.loads(
                    run(
                        "trader",
                        "--workspace",
                        account.workspace,
                        "--account",
                        "qa",
                        "--spec",
                        book,
                        binary=binary,
                    )
                )
                assert ledger["cash"] == 1016.379 and ledger["fills"] == 4
            verify_web(previous)
            verify_web(exe)
            print("Compatible build rollback passed")
        print("Native release checks passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--previous", type=Path)
    args = parser.parse_args()
    check(args.folder.resolve(), args.previous.resolve() if args.previous else None)
