"""Collect declared licenses and attribution files of local build dependencies."""

import hashlib
import json
import re
import subprocess
from pathlib import Path

root = Path(__file__).resolve().parents[1]
meta = json.loads(
    subprocess.check_output(
        [
            "cargo",
            "metadata",
            "--locked",
            "--format-version=1",
            "--filter-platform",
            "x86_64-unknown-linux-musl",
            "--filter-platform",
            "x86_64-pc-windows-gnu",
            "--filter-platform",
            "x86_64-pc-windows-msvc",
        ],
        cwd=root,
    )
)
rows = []
for package in meta["packages"]:
    if package["name"] == "quantxzemo":
        continue
    rows.append(
        (
            "Rust",
            package["name"],
            package["version"],
            package.get("license") or "see source",
            Path(package["manifest_path"]).parent,
            package.get("repository") or "https://crates.io/crates/" + package["name"],
        )
    )
web = root / "web"
lock = json.loads((web / "package-lock.json").read_bytes())
for path, p in lock["packages"].items():
    if not path or p.get("dev") or not (web / path).is_dir():
        continue
    name = path.rsplit("node_modules/", 1)[-1]
    rows.append(
        (
            "Web",
            name,
            p["version"],
            p.get("license") or "see source",
            web / path,
            "https://www.npmjs.com/package/" + name,
        )
    )
texts = {}
lines = [
    "QuantXZeMo – third-party notices",
    "Dependencies include build tools. License terms belong to their respective authors.",
    "Exact versions and package integrity records are available in the two source lockfiles.",
    "",
]
for kind, name, version, license_id, folder, url in sorted(rows):
    keys = []
    for file in sorted(folder.iterdir()):
        if not file.is_file() or not re.fullmatch(
            r"(?:licen[cs]e|copying|notice|copyright|authors)(?:[._-].+)?", file.name, re.IGNORECASE
        ):
            continue
        body = file.read_text(encoding="utf-8", errors="replace").strip()
        body = "\n".join(line.rstrip() for line in body.splitlines())
        key = hashlib.sha256(body.encode()).hexdigest()[:16]
        texts[key] = body
        keys.append(key)
    lines.extend([f"{kind}  {name} {version}  {license_id}", url, " ".join(keys), ""])
for key, body in texts.items():
    lines.extend([f"----- {key} -----", body, ""])
(root / "THIRD_PARTY_NOTICES.txt").write_text("\n".join(lines), encoding="utf8", newline="\n")
print(f"{len(rows)} dependencies, {len(texts)} distinct attribution files")
