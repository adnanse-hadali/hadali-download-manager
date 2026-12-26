#!/bin/sh
# store.sh <out.zip>: the edition for the Chrome Web Store. The shared scripts and the store's own ones, without anything for YouTube.
set -e
cd "$(dirname "$0")/.."; T=$(mktemp -d); trap 'rm -rf "$T"' EXIT; mkdir -p "$(dirname "$1")"; OUT=$(readlink -f "$1")
cp -r extension/background.js extension/system.js extension/button.js extension/sites.js extension/icons extension-store/*.js extension-store/*.json extension-store/*.html "$T"
python3 -I - "$T" "$OUT" <<'PYTHON'
import json, os, re, sys, zipfile
folder, out = sys.argv[1:]
manifest = json.load(open(os.path.join(folder, "manifest.json")))
assert "key" not in manifest, "the store gives the extension its own key"
# Each file that is named must be there, and nothing of the YouTube part may have come along.
named = set(manifest["content_scripts"][0]["js"]) | {manifest["background"]["service_worker"], "welcome.html", "welcome.js"}
named |= set(re.findall(r'"([\w-]+\.js)"', open(os.path.join(folder, "worker.js")).read())) | set(manifest["icons"].values())
files = {os.path.relpath(os.path.join(base, n), folder) for base, _, names in os.walk(folder) for n in names}
assert files == named | {"manifest.json"}, files ^ (named | {"manifest.json"})
for name in files:
    if name.endswith(".js"):
        text = open(os.path.join(folder, name)).read()
        assert not re.search(r"TUBE = |youtubei|googlevideo|movie_player|offscreen|declarativeNetRequest", text), name
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for name in sorted(files):
        entry = zipfile.ZipInfo(name)  # always the same date: 1980
        entry.compress_type, entry.external_attr = zipfile.ZIP_DEFLATED, 0o644 << 16
        z.writestr(entry, open(os.path.join(folder, name), "rb").read())
print(out)
PYTHON
