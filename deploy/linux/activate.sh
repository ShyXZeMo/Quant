#!/bin/sh
# Activate an installed release by changing one pointer. No service or data changes.
set -eu
home=${1:?Usage: activate.sh /absolute/install/folder version}
version=${2:?Missing release version}
case "$home" in /*) ;; *) echo "Absolute path required" >&2; exit 1;; esac
case "$version" in ''|.*|*[!a-zA-Z0-9._-]*) echo "Invalid release name" >&2; exit 1;; esac
cd "$home"
release="releases/$version"
test -x "$release/quantxzemo" && test -f "$release/web/index.html" || exit 1
(cd "$release" && sha256sum -c SHA256SUMS >/dev/null)
"$release/quantxzemo" --version
if [ -e current ] && [ ! -L current ]; then echo "current is not a symlink" >&2; exit 1; fi
pending=".current-$$"
ln -s "$release" "$pending"
mv -Tf "$pending" current
echo "Selected $release"
