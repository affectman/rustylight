#!/bin/bash
# Inside the toolbox image: pack /work/<stage>/Rustylight.app into /work/<out>,
# then prove the image byte for byte with fsck, a reopen and dmg2img.
set -euo pipefail
stage="/work/$1"
out="/work/$2"
temp="$(mktemp -d)"
h=/opt/libdmg/hfs/hfsplus
d=/opt/libdmg/dmg/dmg
mkdir "$temp/input"
cp -R "$stage/Rustylight.app" "$temp/input/"
cp "$stage/Rustylight.app/Contents/Resources/Rustylight.icns" "$temp/input/.VolumeIcon.icns"
find "$temp/input" -type d -exec chmod 755 {} +
find "$temp/input" -type f -exec chmod 644 {} +
chmod 755 "$temp/input/Rustylight.app/Contents/MacOS/rustylight"
truncate -s 64M "$temp/volume.hfs"
mkfs.hfsplus -v Rustylight "$temp/volume.hfs"
"$h" "$temp/volume.hfs" addall "$temp/input"
"$h" "$temp/volume.hfs" chmod 0755 /Rustylight.app/Contents/MacOS/rustylight
"$h" "$temp/volume.hfs" symlink /Applications /Applications

python3 /kit/catalog.py "$temp/volume.hfs" stamp "$temp/input"
fsck.hfsplus -fn "$temp/volume.hfs"
"$d" build "$temp/volume.hfs" "$temp/out.dmg" >"$temp/compress.log"
dmg2img -s "$temp/out.dmg" "$temp/disk.raw"
"$d" extract "$temp/out.dmg" "$temp/reopen.hfs" >"$temp/extract.log"
cmp "$temp/volume.hfs" "$temp/reopen.hfs"
python3 /kit/catalog.py "$temp/reopen.hfs" verify "$temp/input"
python3 - "$temp/volume.hfs" "$temp/disk.raw" <<'PY'
import sys,pathlib
vol,raw=[pathlib.Path(f).read_bytes() for f in sys.argv[1:]]
off=raw.find(vol)
assert off>=512 and off%512==0, (off,len(vol),len(raw))
assert raw[512:514]==b'PM'
print("Independent dmg2img decoder verifies all HFS+ bytes within Apple partition map at",off)
PY
cp "$temp/out.dmg" "$out"
sha256sum "$out"
rm -rf "$temp"
