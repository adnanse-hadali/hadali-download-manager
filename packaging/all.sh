#!/bin/sh
# all.sh [docker or podman]: builds all packages of the newest commit into dist/, in a fresh Debian and a fresh Fedora.
# GitHub's machines run exactly this. The same commit gives the same files, as long as Debian and Fedora still ship the same tools.
set -e
cd "$(dirname "$0")/.."; TOOL=${1:-docker}; W=target/packages; DATE=$(git log -1 --format=%ct)
RUST=1.101.0
DEBIAN=docker.io/library/debian:13@sha256:44d3090379a2b9c3035efbb6c4176fcd8f10c4ee8cb929b545126f6dc320b02f
FEDORA=registry.fedoraproject.org/fedora:45@sha256:4de6843a213aa8533d273f1de00ab7e71bec7d33c6481b810d63fc07efd3ca83
# Only what is in the repository goes in, nothing else from this folder.
rm -rf "$W"; mkdir -p "$W" dist; git archive HEAD | tar -C "$W" -xf -
packaging/ffmpeg.sh "$W/ffmpeg"
inside() { "$TOOL" run --rm --security-opt label=disable -e SOURCE_DATE_EPOCH="$DATE" -e RUST="$RUST" -e DEBIAN_FRONTEND=noninteractive -v "$PWD/$W:/hdm" -w /hdm "$1" sh -ec "$2"; }
inside "$DEBIAN" '
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends ca-certificates build-essential pkg-config cmake python3 openssl nsis rustup \
    gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 libfontconfig-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libssl-dev >/dev/null
  rustup -q toolchain install "$RUST" --profile minimal --target x86_64-pc-windows-gnu; rustup -q default "$RUST"
  packaging/build.sh ffmpeg'
inside "$FEDORA" '
  dnf install -y -q --setopt=install_weak_deps=False rpm-build desktop-file-utils >/dev/null
  packaging/rpm.sh
  chown -R --reference=Cargo.toml .'
cp "$W"/dist/*.* "$W"/dist/SHA256SUMS dist/
