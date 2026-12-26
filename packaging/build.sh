#!/bin/sh
# build.sh <folder with ffmpeg.exe and its LICENSE.txt>: builds the programs, the editions of the extension, the Windows setup and
# the archive for Linux into dist/. Made for Debian 13; packaging/rpm.sh then packs the package for Fedora.
set -e
cd "$(dirname "$0")/.."; SRC=$PWD; FFMPEG=$(cd "$1" && pwd); VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
for m in extension/manifest.json extension-firefox/manifest.json; do
  grep -q "\"version\": \"$VERSION\"" $m || { echo "$m must have version $VERSION"; exit 1; }
done
# HDM's own edition of the extension: signed by packaging/sign.sh, checked here against the source.
rm -rf target/extension; python3 -I packaging/crx.py packaging/hdm.crx extension target/extension
# The same source gives the same files: they carry the date of the newest commit, not of the building.
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}" TZ=UTC
# The programs shall not name the folders (and with them the user) of this computer.
export RUSTFLAGS="--remap-path-prefix=$SRC=/hdm --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$HOME=/home"
LINUX=x86_64-unknown-linux-gnu
cargo build -q --locked --release -p hdm --target $LINUX --target x86_64-pc-windows-gnu
mkdir -p dist
# The edition for the Chrome Web Store has its own version number and nothing for YouTube.
packaging/store.sh "dist/HDM-chrome-store-$(sed -n 's/.*"version": "\(.*\)".*/\1/p' extension-store/manifest.json).zip"
packaging/xpi.sh dist/firefox; cp dist/firefox/hdm-firefox.xpi "dist/HDM-firefox-$VERSION-unsigned.xpi"
makensis -V2 -DSRC="$SRC" -DFFMPEG="$FFMPEG" -DVERSION="$VERSION" -DOUT="$SRC/dist/HDM-$VERSION-setup.exe" packaging/setup.nsi
L=target/hdm-$VERSION-linux; rm -rf "$L"; mkdir -p "$L"
cp -r target/$LINUX/release/hdm target/extension packaging/install.sh packaging/hadali.hdm.desktop LICENSE "$L"; cp -r dist/firefox "$L/firefox"; cp crates/app/ui/icon.png "$L/hadali.hdm.png"
tar -C target --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner --mode=u=rwX,go=rX -cf - "hdm-$VERSION-linux" | gzip -9n > "dist/hdm-$VERSION-linux.tar.gz"
