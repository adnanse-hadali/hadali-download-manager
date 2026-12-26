#!/bin/sh
# xpi.sh <out folder>: puts the shared scripts and the Firefox parts together. The folder gets hdm-firefox.xpi, not signed.
set -e
cd "$(dirname "$0")/.."; T=$(mktemp -d); trap 'rm -rf "$T"' EXIT; mkdir -p "$1"; OUT=$(cd "$1" && pwd)
cp -r extension/background.js extension/youtube.js extension/button.js extension/bridge.js extension/sites.js extension/embed.js extension/page.js extension/icons extension-firefox/manifest.json extension-firefox/system.js "$T"
python3 -I - "$T" "$OUT/hdm-firefox.xpi" <<'PYTHON'
import os, sys, zipfile
folder, out = sys.argv[1:]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for base, _, names in sorted(os.walk(folder)):
        for name in sorted(names):
            path = os.path.join(base, name)
            entry = zipfile.ZipInfo(os.path.relpath(path, folder))  # always the same date: 1980
            entry.compress_type, entry.external_attr = zipfile.ZIP_DEFLATED, 0o644 << 16
            z.writestr(entry, open(path, "rb").read())
PYTHON
