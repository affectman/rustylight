#!/usr/bin/env bash
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo"
export CMAKE_POLICY_VERSION_MINIMUM=3.5 MACOSX_DEPLOYMENT_TARGET=13.0
target=aarch64-apple-darwin
cargo build --locked --release -p rustylight --target "$target" --target-dir "$repo/target"
version="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="rustylight"))')"
mkdir -p target/package
work="$(mktemp -d "$repo/target/macos-package.XXXXXXXX")"
stage="$work/contents"
mount="$work/mounted"
mounted=false
cleanup() {
  if "$mounted"; then
    hdiutil detach "$mount" || return
  fi
  rm -rf -- "$work"
}
trap cleanup EXIT
mkdir -p "$stage" "$mount"
app="$stage/Rustylight.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "target/$target/release/rustylight" "$app/Contents/MacOS/rustylight"
cp clients/desktop/packaging/macos/Info.plist "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
icon="$(plutil -extract CFBundleIconFile raw -o - "$app/Contents/Info.plist")"
install -m 644 "clients/desktop/packaging/macos/$icon" "$app/Contents/Resources/$icon"
install -m 644 LICENSE "$app/Contents/Resources/LICENSE.txt"
python3 scripts/package-notices.py "$target" "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt"
iconutil -c iconset -o "$work/check.iconset" "$app/Contents/Resources/$icon"
for size in 16 32 128 256 512; do
  test -s "$work/check.iconset/icon_${size}x${size}.png"
  test -s "$work/check.iconset/icon_${size}x${size}@2x.png"
done
lipo "$app/Contents/MacOS/rustylight" -verify_arch arm64
python3 scripts/check-macos-libraries.py "$app/Contents/MacOS/rustylight"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
ln -s /Applications "$stage/Applications"
install -m 644 "clients/desktop/packaging/macos/$icon" "$stage/.VolumeIcon.icns"
image="$repo/target/package/Rustylight-macos-arm64.dmg"
hdiutil create -quiet -fs HFS+ -volname Rustylight -format UDRW -srcfolder "$stage" "$work/volume.dmg"
hdiutil attach -quiet -nobrowse -noautoopen -mountpoint "$mount" "$work/volume.dmg"
mounted=true
xcrun SetFile -c icnC "$mount/.VolumeIcon.icns"
xcrun SetFile -a C "$mount"
hdiutil detach "$mount"
mounted=false
hdiutil convert -quiet "$work/volume.dmg" -format UDZO -o "$work/release.dmg"
hdiutil verify "$work/release.dmg"
hdiutil attach -quiet -readonly -nobrowse -noautoopen -mountpoint "$mount" "$work/release.dmg"
mounted=true
test "$(xcrun GetFileInfo -aC "$mount")" = 1
installed="$mount/Rustylight.app"
test "$(plutil -extract CFBundleIconFile raw -o - "$installed/Contents/Info.plist")" = "$icon"
test -x "$installed/Contents/MacOS/rustylight"
lipo "$installed/Contents/MacOS/rustylight" -verify_arch arm64
test "$(readlink "$mount/Applications")" = /Applications
cmp "clients/desktop/packaging/macos/$icon" "$installed/Contents/Resources/$icon"
cmp "clients/desktop/packaging/macos/$icon" "$mount/.VolumeIcon.icns"
codesign --verify --deep --strict "$installed"
test "$("$installed/Contents/MacOS/rustylight" --version)" = "Rustylight $version"
hdiutil detach "$mount"
mounted=false
mv -f "$work/release.dmg" "$image"
(cd target/package && shasum -a 256 Rustylight-macos-arm64.dmg > Rustylight-macos-arm64.dmg.sha256)
