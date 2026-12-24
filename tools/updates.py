"""Produce signed, incremental GitHub release assets from verified builds.

The private signing key is never part of the repository, ZIP or web bundle.
A new front end may reference a previous engine release without repacking it.
"""
import argparse
import base64
import gzip
import hashlib
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

from package import ROOT, OUT, VERSION


def number(version):
    if not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", version):
        raise ValueError("Expected major.minor.patch")
    return tuple(map(int, version.split(".")))


def compact(data):
    return json.dumps(data, separators=(",", ":"), ensure_ascii=False).encode()


def b64(data):
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def signature(action, data):
    """Only the signing process opens the account's private file."""
    key = (ROOT / "config/release-key.pub").read_text("ascii").strip()
    runner = """
const fs = require("node:fs"), crypto = require("node:crypto");
const [action,x] = process.argv.slice(1);
const pub = crypto.createPublicKey({format:"jwk",key:{kty:"OKP",crv:"Ed25519",x}});
const body=fs.readFileSync(0);
let message, signature;
if (action==="sign") {
  const key = crypto.createPrivateKey(fs.readFileSync(process.env.QUANTXZEMO_PUBLISH_KEY));
  message = body;
  signature = crypto.sign(null,body,key);
} else {
  const m=JSON.parse(body);
  message=Buffer.from(m.payload,"base64url");
  signature=Buffer.from(m.signature,"base64url");
}
if (!crypto.verify(null,message,pub,signature)) throw Error("Release signature mismatch");
process.stdout.write(action==="sign"?signature.toString("base64url"):message);
"""
    return subprocess.check_output(["node", "-e", runner, action, key], input=data)


def asset(directory, kind, version, raw):
    payload = gzip.compress(raw, compresslevel=6, mtime=0)
    file = directory / f"QuantXZeMo-{kind}-v{version}.qx.gz"
    file.write_bytes(payload)
    return {"sha256": hashlib.sha256(payload).hexdigest(), "bytes": len(payload)}


def web_bundle():
    folder = ROOT / "web/dist"
    required = {"index.html", "lab/index.html", "research/index.html"}
    rows = []
    for path in sorted(folder.rglob("*")):
        if path.is_symlink() or not path.resolve().is_relative_to(folder.resolve()):
            raise ValueError("Web content cannot contain symlinks")
        if not path.is_file():
            continue
        name = path.relative_to(folder).as_posix()
        if not re.fullmatch(r"(?:[A-Za-z0-9_-][\w.-]*/)*[A-Za-z0-9_-][\w.-]*\.(?:js|html|css|png|ico|webp|svg|woff2?)", name, re.ASCII):
            raise ValueError(f"Unexpected web asset {name}")
        rows.append([name, base64.b64encode(path.read_bytes()).decode()])
        required.discard(name)
    if required or len(rows) > 4096:
        raise ValueError("Build web first")
    return compact(rows)


def emit(version, notes, previous):
    if not notes.strip() or len(notes.encode()) > 4096:
        raise ValueError("Supply release notes under 4096 bytes")
    release = {"version": version, "engine": VERSION, "notes": notes}
    if previous:
        prior = json.loads(signature("verify", previous.read_bytes()))
        if prior["engine"] != VERSION or number(prior["version"]) >= number(version):
            raise ValueError("Previous release must use this engine and an earlier UI version")
        for os_name in ("windows", "linux"):
            release[os_name] = prior[os_name]
    elif number(version) != number(VERSION):
        raise ValueError("For a UI-only release, pass --previous with the signed manifest")
    parent = OUT / "updates"
    parent.mkdir(exist_ok=True, parents=True)
    target = parent / ("v" + version)
    with tempfile.TemporaryDirectory(dir=parent) as tmp:
        folder = Path(tmp) / "assets"
        folder.mkdir()
        release["web"] = asset(folder, "web", version, web_bundle())
        if not previous:
            for platform, exe in [("Windows", "QuantXZeMo.exe"), ("Linux", "quantxzemo")]:
                path = OUT / f"QuantXZeMo-{platform}-x64-v{VERSION}"
                raw = (path / exe).read_bytes()
                expected = hashlib.sha256(raw).hexdigest() + "  " + exe
                if expected not in (path / "SHA256SUMS").read_text("utf8").splitlines():
                    raise ValueError("Native binary differs from its package manifest")
                name = platform.lower()
                release[name] = asset(folder, name + "-x64", version, raw)
        data = compact(release)
        envelope = compact({"payload": b64(data), "signature": signature("sign", data).decode()})
        if signature("verify", envelope) != data:
            raise ValueError("Failed to verify release")
        manifest = folder / "quantxzemo-update.json"
        manifest.write_bytes(envelope)
        if target.exists():
            if sorted(p.name for p in target.iterdir()) != sorted(p.name for p in folder.iterdir()) or any(
                file.read_bytes() != (target / file.name).read_bytes() for file in folder.iterdir()
            ):
                raise ValueError("An existing release is immutable. Select the next version")
        else:
            folder.rename(target)
    print(f"Signed v{version}, engine v{VERSION}. Upload assets from {target}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", default=VERSION)
    parser.add_argument("--notes", required=True)
    parser.add_argument("--previous", type=Path, help="Reuse binaries from a signed earlier release")
    options = parser.parse_args()
    secret = os.environ.get("QUANTXZEMO_PUBLISH_KEY")
    if not secret or not Path(secret).is_file() or Path(secret).resolve().is_relative_to(ROOT):
        parser.error("QUANTXZEMO_PUBLISH_KEY must point to a private Ed25519 PKCS8 file outside the checkout")
    emit(options.version, options.notes, options.previous)
