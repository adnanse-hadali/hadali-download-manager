#!/bin/sh
# Installs HDM on Fedora, or updates it. Asks for your password.
set -e
here=$(dirname "$(realpath "$0")")
# Started inside a distrobox container: HDM belongs on the computer itself, next to the browser.
if [ -e /run/.containerenv ] && command -v distrobox-host-exec >/dev/null; then exec distrobox-host-exec "$here/fedora.sh"; fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/../Cargo.toml" | head -n 1)
sudo dnf install "$here/../dist/hadali-download-manager-$version-1.x86_64.rpm"
echo
echo "HDM $version is installed. Now close Helium completely (menu with the three dots > Exit) and open it again."
