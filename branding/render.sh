#!/bin/sh
# render.sh: turns the two drawings into every size the app, the setup and the extension need (uses Chromium in the build container)
set -e; cd "$(dirname "$0")"; T=$(mktemp -d); mkdir -p png
one() { # <svg> <size>
  printf '<!doctype html><style>*{margin:0}img{display:block;width:%spx;height:%spx}</style><img src="file://%s/%s">' "$2" "$2" "$PWD" "$1" > "$T/$2.html"
  chromium --headless=new --no-sandbox --disable-gpu --hide-scrollbars --user-data-dir="$T/p$2" --default-background-color=00000000 --window-size=600,700 --screenshot="$T/$2.png" "file://$T/$2.html" >/dev/null 2>&1
  convert "$T/$2.png" -crop "$2x$2+0+0" +repage "png/$2.png"
}
for s in 16 20 24; do one logo-small.svg $s & done
for s in 32 48 64 128 256 512; do one logo.svg $s & done
wait
# The Windows icon. Written by hand, because ImageMagick drops the soft edges of small sizes. BMP with 32 bits below 256 pixels, PNG at 256.
python3 - <<'PYTHON'
import struct, subprocess
sizes, parts = [16, 20, 24, 32, 48, 64, 256], []
for n in sizes:
    if n == 256:
        parts.append(open("png/256.png", "rb").read())
        continue
    raw = subprocess.run(["convert", f"png/{n}.png", "-flip", "-depth", "8", "bgra:-"], check=True, capture_output=True).stdout
    assert len(raw) == n * n * 4
    row = (n + 31) // 32 * 4  # the old mask with one bit for each pixel: 1 where nothing is drawn
    mask = b"".join(sum(1 << (row * 8 - 1 - x) for x in range(n) if raw[(y * n + x) * 4 + 3] < 128).to_bytes(row, "big") for y in range(n))
    parts.append(struct.pack("<IiiHHIIiiII", 40, n, n * 2, 1, 32, 0, len(raw) + len(mask), 0, 0, 0, 0) + raw + mask)
at, head = 6 + 16 * len(sizes), struct.pack("<HHH", 0, 1, len(sizes))
for n, part in zip(sizes, parts):
    head += struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(part), at)
    at += len(part)
open("../packaging/hdm.ico", "wb").write(head + b"".join(parts))
PYTHON
mkdir -p ../extension/icons; for s in 16 32 48 128; do cp png/$s.png ../extension/icons/$s.png; done
cp logo.svg ../crates/app/ui/logo.svg; cp png/256.png ../crates/app/ui/icon.png
rm -rf "$T"
