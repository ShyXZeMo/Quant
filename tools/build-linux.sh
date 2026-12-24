#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
(cd web && npm ci && npm run build)
cargo build --locked --release --target x86_64-unknown-linux-musl
python3 tools/notices.py
python3 tools/package.py linux
