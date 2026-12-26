#!/bin/sh
# crx.sh <extension folder> <private key> <out.crx>: packs the extension with Chromium's own packer
set -e
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
cp -r "$1" "$T/hdm"
env -u WAYLAND_DISPLAY timeout 60 chromium --headless=new --user-data-dir="$T/profile" --pack-extension="$T/hdm" --pack-extension-key="$2" --no-message-box >/dev/null 2>&1 || true
[ -s "$T/hdm.crx" ] || { echo "the extension could not be packed"; exit 1; }
install -m644 "$T/hdm.crx" "$3"
