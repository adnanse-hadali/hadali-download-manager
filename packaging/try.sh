#!/bin/sh
# try.sh <docker or podman> <fedora or debian>: installs the package from dist/ in a fresh system, starts HDM, speaks to it, removes it
set -e
cd "$(dirname "$0")/.."; VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
inside() { "$1" run --rm --security-opt label=disable -e VERSION="$VERSION" -e DEBIAN_FRONTEND=noninteractive -v "$PWD:/hdm:ro" -w /hdm "$2" sh -ec "$3"; }
case $2 in
  fedora) inside "$1" registry.fedoraproject.org/fedora:45 '
    dnf install -y -q --setopt=install_weak_deps=False "dist/hadali-download-manager-$VERSION-1.x86_64.rpm" python3 xorg-x11-server-Xvfb libxkbcommon-x11 libX11-xcb libXcursor libXi libXrandr >/dev/null
    rpm -V hadali-download-manager
    xvfb-run -a python3 -I packaging/try.py /usr/bin/hdm /usr/share/hdm/hdm.crx /usr/share/hdm/extension/manifest.json /usr/share/hdm/firefox/hdm-firefox.xpi /usr/share/chromium/extensions/*.json
    dnf remove -y -q hadali-download-manager >/dev/null; [ ! -e /usr/bin/hdm ]; [ ! -e /usr/share/hdm ]' ;;
  debian) inside "$1" docker.io/library/debian:13 '
    apt-get update -qq; apt-get install -y -qq --no-install-recommends ca-certificates ffmpeg procps python3 xvfb xauth libfontconfig1 libxkbcommon-x11-0 libx11-xcb1 libxcursor1 libxi6 libxrandr2 >/dev/null
    tar -C /tmp -xzf "dist/hdm-$VERSION-linux.tar.gz"; cd "/tmp/hdm-$VERSION-linux"; ./install.sh
    xvfb-run -a python3 -I /hdm/packaging/try.py ~/.local/bin/hdm ~/.local/share/hdm/extension/manifest.json ~/.local/share/hdm/firefox/hdm-firefox.xpi
    ./install.sh uninstall; [ ! -e ~/.local/bin/hdm ]' ;;
esac
echo "$2: installed, started, answered, removed"
