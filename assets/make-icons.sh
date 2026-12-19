#!/bin/sh
# Regenerates every icon file from assets/icon-source.png (needs ImageMagick 7 and python3).
# The source is the 1254x1254 artwork; the rounded square is cropped out of it
# and the area outside the corners is made transparent.
set -e
cd "$(dirname "$0")"

magick icon-source.png -crop 793x783+231+232 +repage -alpha set \
    \( -size 793x783 xc:none -fill white -draw "roundrectangle 0.5,0.5 791.5,781.5 196,196" \) \
    -compose DstIn -composite -compose Over \
    -background none -gravity center -extent 793x793 /tmp/rmacro-icon-master.png

# README / GitHub and the Linux icon theme.
magick /tmp/rmacro-icon-master.png -resize 512x512 -strip icon.png
magick /tmp/rmacro-icon-master.png -resize 256x256 -strip icon-256.png
# Windows executable icon (all the sizes Explorer and the taskbar ask for).
# Entries are PNG-compressed (supported since Windows Vista) to keep the .exe small.
for size in 256 128 64 48 32 24 16; do
    magick /tmp/rmacro-icon-master.png -resize ${size}x${size} -strip PNG32:/tmp/rmacro-icon-$size.png
done
python3 - <<'PY'
import struct
sizes = [256, 128, 64, 48, 32, 24, 16]
images = [open(f"/tmp/rmacro-icon-{s}.png", "rb").read() for s in sizes]
offset = 6 + 16 * len(sizes)
header = struct.pack("<HHH", 0, 1, len(sizes))
entries = b""
for size, data in zip(sizes, images):
    entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
open("icon.ico", "wb").write(header + entries + b"".join(images))
PY
rm -f /tmp/rmacro-icon-[0-9]*.png
# Raw straight-alpha RGBA, embedded in the binary for the in-app logo and the
# X11 window icon (no image decoder needed at runtime).
magick /tmp/rmacro-icon-master.png -resize 256x256 -depth 8 rgba:icon-256.rgba

rm -f /tmp/rmacro-icon-master.png
