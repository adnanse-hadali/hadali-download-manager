#!/bin/sh
# build.sh <folder with ffmpeg.exe and its LICENSE.txt> <private key of the extension>: builds all packages into dist/
# Runs in a Debian container. The RPM is packed by Fedora's own rpmbuild.
set -e
cd "$(dirname "$0")/.."; SRC=$PWD; FFMPEG=$(cd "$1" && pwd); KEY=$(readlink -f "$2"); VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
for m in extension/manifest.json extension-firefox/manifest.json; do
  grep -q "\"version\": \"$VERSION\"" $m || { echo "$m must have version $VERSION"; exit 1; }
done
# The programs shall not name the folders (and with them the user) of this computer.
export RUSTFLAGS="--remap-path-prefix=$SRC=/hdm --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$HOME=/home"
cargo build -q --release -p hdm
cargo build -q --release -p hdm --target x86_64-pc-windows-gnu
mkdir -p dist
# HDM's own edition of the extension as one signed file, and the edition for the Chrome Web Store (own version number, without YouTube).
# Settings that an editor leaves in the folder (hidden files) stay out of the packages.
rm -rf target/extension; mkdir -p target/extension; tar -C extension --exclude='.[!./]*' -cf - . | tar -C target/extension -xf -
packaging/crx.sh target/extension "$KEY" target/hdm.crx
STORE=HDM-chrome-store-$(sed -n 's/.*"version": "\(.*\)".*/\1/p' extension-store/manifest.json).zip
packaging/store.sh "dist/$STORE"
packaging/xpi.sh dist/firefox; cp dist/firefox/hdm-firefox.xpi "dist/HDM-firefox-$VERSION-unsigned.xpi"
makensis -V2 -DSRC="$SRC" -DFFMPEG="$FFMPEG" -DVERSION="$VERSION" -DOUT="$SRC/dist/HDM-$VERSION-setup.exe" packaging/setup.nsi
RUN=$(command -v distrobox-host-exec || true)
$RUN rpmbuild -bb --quiet --define "version $VERSION" --define "source $SRC" --define "_buildhost localhost" --define "_topdir $SRC/target/rpm" packaging/hdm.spec
cp target/rpm/RPMS/x86_64/hadali-download-manager-"$VERSION"-1.x86_64.rpm dist/
L=target/hdm-$VERSION-linux; rm -rf "$L"; mkdir -p "$L"
cp -r target/release/hdm target/extension packaging/install.sh packaging/hadali.hdm.desktop LICENSE "$L"; cp -r dist/firefox "$L/firefox"; cp crates/app/ui/icon.png "$L/hadali.hdm.png"
tar -C target --owner=0 --group=0 -czf "dist/hdm-$VERSION-linux.tar.gz" "hdm-$VERSION-linux"
(cd dist && sha256sum HDM-"$VERSION"-setup.exe "$STORE" HDM-firefox-"$VERSION"-unsigned.xpi hdm-"$VERSION"-linux.tar.gz hadali-download-manager-"$VERSION"-1.x86_64.rpm | tee SHA256SUMS)
