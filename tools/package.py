"""Make self-contained x64 archives. Reads only the release allowlist."""

import argparse
import hashlib
import shutil
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
OUT = ROOT / "dist"

# Keep private workspaces and locally added configuration out of distributions.
SHARED = (
    "README.md",
    "THIRD_PARTY_NOTICES.txt",
    "config/ut-hull.json",
    "config/workbench.json",
    "config/factors.json",
    "config/strategies/A3-1.qxs",
    "config/strategies/D2-1.qxs",
    "config/strategies/D2-L.qxs",
    "config/strategies/D2-PB.qxs",
    "config/strategies/D2-SQ.qxs",
    "config/strategies/UT-A1.qxs",
    "config/strategies/UT-A2.qxs",
    "config/strategies/UT-B25.qxs",
    "config/strategies/UT-H16.qxs",
    "config/strategies/UT-P24.qxs",
    "config/strategies/UT-R1.qxs",
    "config/strategies/UT-R2.qxs",
    "config/strategies/UT-S1.qxs",
    "config/strategies/ETH-A1.qxs",
    "config/strategies/HS-OI-BTC-N.qxs",
    "config/strategies/HS-OI-ETH-N.qxs",
    "config/releases.json",
    "examples/rising.json",
    "examples/falling.json",
    "examples/linked.json",
    "examples/trend.json",
    "examples/receipts.json",
    "examples/grid.json",
    "examples/public/gate.json",
    "examples/public/candles.json",
    "examples/public/events.json",
    "docs/api.md",
    "docs/screenshots/interactive-backtest.png",
    "docs/calibrated.md",
    "docs/components.md",
    "docs/architecture.md",
    "docs/icon.md",
    "docs/deployment.md",
    "docs/market-sources.md",
    "docs/operations.md",
    "docs/runtime-reliability.md",
    "docs/strategy.md",
    "docs/qxs.md",
    "docs/verification.md",
    "docs/workbench.md",
    "docs/updates.md",
    "docs/mcp-setup.md",
)
SOURCE = SHARED + (
    "Cargo.lock",
    "Cargo.toml",
    "build.rs",
    "deploy/windows/icon.rc",
    "deploy/windows/quantxzemo.ico",
    ".editorconfig",
    ".gitattributes",
    ".gitignore",
    ".github/workflows/verify.yml",
    "src/**/*.rs",
    "src/storage/*.sql",
    "migrations/**/*.sql",
    "tests/**/*.rs",
    "tests/reference.py",
    "tests/fixtures/*.json",
    "tools/benchmark.py",
    "tools/binance_public_check.mjs",
    "tools/binance_public_check.test.mjs",
    "tools/binding_check.py",
    "tools/mcp_check.py",
    "tools/notices.py",
    "tools/package.py",
    "tools/research_check.py",
    "tools/restart_check.py",
    "tools/runner_check.py",
    "tools/smoke.py",
    "tools/web_session.py",
    "tools/updates.py",
    "tools/*.ps1",
    "tools/*.sh",
    "config/release-key.pub",
    "deploy/docker/Dockerfile",
    "deploy/docker/compose.yaml",
    "deploy/docker/.dockerignore",
    "deploy/linux/*.service",
    "deploy/linux/*.sh",
    "web/.prettierrc.json",
    "web/index.html",
    "web/lab/index.html",
    "web/research/index.html",
    "web/connect/index.html",
    "web/package.json",
    "web/package-lock.json",
    "web/tsconfig.json",
    "web/*.config.ts",
    "web/check-desk.mjs",
    "web/public/*.svg",
    "web/public/quantxzemo.png",
    "web/public/favicon.ico",
    "web/public/desk/**/*.js",
    "web/public/desk/**/*.css",
    "web/src/**/*.css",
    "web/src/**/*.ts",
    "web/src/**/*.vue",
    "web/e2e/*.ts",
    "web/e2e/daily_fixture.py",
)


def members(patterns):
    for pattern in patterns:
        matches = sorted(ROOT.glob(pattern))
        if not matches:
            raise SystemExit(f"Missing build input: {pattern}")
        for path in matches:
            if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(ROOT):
                raise SystemExit(f"Invalid build input: {path}")
            yield path, path.relative_to(ROOT)


def publish(target, archive):
    target.replace(archive)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    Path(str(archive) + ".sha256").write_text(digest + "  " + archive.name + "\n", encoding="ascii")
    print(f"{archive.name}  {digest}")


def package_source():
    OUT.mkdir(exist_ok=True)
    archive = OUT / f"QuantXZeMo-Source-v{VERSION}.zip"
    with tempfile.TemporaryDirectory(dir=OUT, prefix=".pack-") as temp:
        target = Path(temp) / archive.name
        with zipfile.ZipFile(target, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as z:
            for path, relative in members(SOURCE):
                z.write(path, Path("Quant") / relative)
        publish(target, archive)


def add_files(dst, platform, binary):
    linux = platform == "linux"
    exe = "quantxzemo" if linux else "QuantXZeMo.exe"
    source = binary or ROOT / (
        "target/x86_64-unknown-linux-musl/release/quantxzemo"
        if linux
        else "target/release/quantxzemo.exe"
    )
    if not (ROOT / "web/dist/index.html").is_file():
        raise SystemExit("Run the Vite build first")
    with source.open("rb") as f:
        if not f.read(4).startswith(b"\x7fELF" if linux else b"MZ"):
            raise SystemExit("Wrong binary format")
    shutil.copy2(source, dst / exe)
    for path, relative in members(SHARED):
        (dst / relative).parent.mkdir(exist_ok=True, parents=True)
        shutil.copy2(path, dst / relative)
    shutil.copytree(ROOT / "web/dist", dst / "web")
    # Published web assets are at web/ rather than the source tree's web/public/.
    readme = dst / "README.md"
    readme.write_text(readme.read_text(encoding="utf8").replace(
        'src="web/public/quantxzemo.png"', 'src="web/quantxzemo.png"'
    ), encoding="utf8", newline="\n")
    if linux:
        for name in ["Dockerfile", ".dockerignore", "compose.yaml"]:
            shutil.copy2(ROOT / "deploy/docker" / name, dst / name)
        shutil.copytree(ROOT / "deploy/linux", dst / "linux")
        shutil.copy2(ROOT / "tools/low-memory.sh", dst / "linux/low-memory.sh")
        (dst / "empty").mkdir()
        (dst / "empty/.keep").touch()
    for p in dst.rglob("*"):
        if p.is_file() and p.suffix in (".sh", ".service", ".yaml"):
            p.write_bytes(p.read_bytes().replace(b"\r\n", b"\n"))
    files = sorted(p for p in dst.rglob("*") if p.is_file())
    with (dst / "SHA256SUMS").open("w", encoding="utf8", newline="\n") as sums:
        for p in files:
            if p.is_symlink():
                raise SystemExit("Refusing to include symlink " + str(p))
            digest = hashlib.sha256(p.read_bytes()).hexdigest()
            sums.write(f"{digest}  {p.relative_to(dst).as_posix()}\n")


def package(platform, binary=None):
    OUT.mkdir(exist_ok=True)
    linux = platform == "linux"
    name = "QuantXZeMo-" + ("Linux" if linux else "Windows") + "-x64-v" + VERSION
    suffix = ".tar.gz" if linux else ".zip"
    final = OUT / name
    archive = OUT / (name + suffix)
    with tempfile.TemporaryDirectory(dir=OUT, prefix=".pack-") as tmp:
        work = Path(tmp)
        dst = work / name
        dst.mkdir()
        add_files(dst, platform, binary)
        target = work / archive.name
        if linux:

            def portable(info):
                info.uid = info.gid = 0
                info.uname = info.gname = "root"
                info.mode = (
                    0o755 if info.isdir() or info.name.endswith(("/quantxzemo", ".sh")) else 0o644
                )
                return info

            with tarfile.open(target, "w:gz", compresslevel=6) as tar:
                tar.add(dst, arcname=name, filter=portable)
        else:
            with zipfile.ZipFile(
                target, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6
            ) as z:
                for path in sorted(dst.rglob("*")):
                    if path.is_file():
                        z.write(path, path.relative_to(work))
        if final.exists():
            # Preserve a user's additions to an unpacked release. Only rotate directories
            # containing an unchanged set of files generated by this build tool.
            manifest = final / "SHA256SUMS"
            if not manifest.is_file() or final.is_symlink():
                raise SystemExit(f"Keep existing files and move {final} before packaging.")
            listed = {
                n: h
                for h, n in (
                    line.split("  ", 1) for line in manifest.read_text(encoding="utf8").splitlines()
                )
            }
            contents = {
                p.relative_to(final).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                for p in final.rglob("*")
                if p.is_file() and p != manifest
            }
            if contents != listed:
                raise SystemExit(
                    f"Existing release {final} has local changes. Preserve it before repacking."
                )
            final.rename(work / "previous")
        try:
            dst.rename(final)
        except OSError:
            if (work / "previous").exists():
                (work / "previous").rename(final)
            raise
        publish(target, archive)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("platform", choices=["linux", "windows", "source"])
    cli.add_argument("--binary", type=Path, help="Use an already built native executable")
    args = cli.parse_args()
    if args.platform == "source":
        if args.binary:
            cli.error("A source package does not include a binary")
        package_source()
    else:
        package(args.platform, args.binary)
