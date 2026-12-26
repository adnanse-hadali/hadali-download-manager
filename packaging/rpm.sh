#!/bin/sh
# rpm.sh: packs the package for Fedora from what packaging/build.sh has built, and writes the checksums. Runs on Fedora.
set -e
cd "$(dirname "$0")/.."; SRC=$PWD; VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}" TZ=UTC
rm -rf target/rpm
rpmbuild -bb --quiet --define "version $VERSION" --define "source $SRC" --define "_topdir $SRC/target/rpm" --define "_buildhost localhost" \
  --define "use_source_date_epoch_as_buildtime 1" --define "clamp_mtime_to_source_date_epoch 1" --define "build_mtime_policy clamp_to_source_date_epoch" packaging/hdm.spec
cp target/rpm/RPMS/x86_64/hadali-download-manager-"$VERSION"-1.x86_64.rpm dist/
(cd dist && sha256sum HDM-"$VERSION"-setup.exe HDM-firefox-"$VERSION"-unsigned.xpi hdm-"$VERSION"-linux.tar.gz hadali-download-manager-"$VERSION"-1.x86_64.rpm | tee SHA256SUMS)
