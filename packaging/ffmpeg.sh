#!/bin/sh
# ffmpeg.sh <out folder>: loads the FFmpeg program for the Windows setup and checks that it is exactly the expected file.
# The project keeps the builds of a month's last day for two years, all others only for two weeks.
set -e
DAY=autobuild-2026-11-30-12-45; NAME=ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-9.1; SUM=b6542fbb6d391bab3c52f77210e2403b3804b90241c3099f8497d8f4ca772536
mkdir -p "$1"; cd "$1"
curl -fsSL --retry 5 -o ffmpeg.zip "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/$DAY/$NAME.zip"
echo "$SUM  ffmpeg.zip" | sha256sum -c --quiet
unzip -qoj ffmpeg.zip "$NAME/bin/ffmpeg.exe" "$NAME/LICENSE.txt"; rm ffmpeg.zip
