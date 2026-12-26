#!/bin/sh
# sign.sh <private key>: packs and signs HDM's own edition of the extension into packaging/hdm.crx, with Chromium's own packer.
# For the owner of the key only, once for each version. The signed file belongs into the repository. The key never does.
set -e
cd "$(dirname "$0")/.."; KEY=$(readlink -f "$1"); T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
# Settings that an editor leaves in the folder (hidden files) stay out, and all files get the same date.
mkdir "$T/hdm"; tar -C extension --exclude='.[!./]*' -cf - . | tar -C "$T/hdm" -xf -; find "$T/hdm" -exec touch -d 1980-01-02T00:00:00Z {} +
env -u WAYLAND_DISPLAY TZ=UTC timeout 60 chromium --headless=new --user-data-dir="$T/profile" --pack-extension="$T/hdm" --pack-extension-key="$KEY" --no-message-box >/dev/null 2>&1 || true
[ -s "$T/hdm.crx" ] || { echo "the extension could not be packed"; exit 1; }
python3 -I packaging/crx.py "$T/hdm.crx" extension "$T/check"
install -m644 "$T/hdm.crx" packaging/hdm.crx
