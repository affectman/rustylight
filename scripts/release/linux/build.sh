#!/bin/sh
# Builds the AppImage of the Linux client inside the toolbox (see Dockerfile).
#   build.sh [output directory]          Rustylight-linux-x64.AppImage, written to /out by default
#   build.sh --test                      lint, tests, and the decoder check on the CPU
set -eu

if [ "${1:-}" = "--test" ]; then
    cargo clippy --locked --all-targets -p rustylight -p rustylight-launcher -- -D warnings
    cargo test --locked -p rustylight -p rustylight-launcher
    # Every frame of a generated video is decoded with the FFmpeg the package carries, drawn off
    # screen and compared: colours, place and order.
    checks="$CARGO_TARGET_DIR/native-tests"
    cmake -G Ninja -S clients/desktop/native/tests -B "$checks" -DCMAKE_BUILD_TYPE=Release
    cmake --build "$checks"
    ctest --test-dir "$checks" --output-on-failure
    for codec in h264 hevc av1; do
        clip="$checks/$codec.rlav"
        [ -f "$clip" ] || python3 clients/desktop/native/tests/generate_video.py "$clip" "$codec"
        EGL_PLATFORM=surfaceless "$checks/video-check" "$clip"
    done
    exit 0
fi

out=${1:-/out}
cargo build --locked --release -p rustylight
binary="$CARGO_TARGET_DIR/release/rustylight"

# Only what every desktop has may be needed at run time: the C and C++ libraries, the graphics
# driver's side (libva, libdrm, EGL, OpenGL ES) and fontconfig. SDL loads the libraries of
# windows and sound by itself.
needed=$(readelf -d "$binary" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p')
for library in $needed; do
    case "$library" in
        libva.so.2|libva-drm.so.2|libdrm.so.2|libEGL.so.1|libGLESv2.so.2|libfontconfig.so.1) ;;
        libstdc++.so.6|libgcc_s.so.1|libm.so.6|libc.so.6|ld-linux-x86-64.so.2) ;;
        *) echo "Unexpected library dependency: $library" >&2; exit 1 ;;
    esac
done
glibc=$(readelf -V "$binary" | grep -o 'GLIBC_2\.[0-9]*' | sort -Vu | tail -n 1)
[ "$(printf '%s\nGLIBC_2.35\n' "$glibc" | sort -V | tail -n 1)" = GLIBC_2.35 ] ||
    { echo "The program needs $glibc" >&2; exit 1; }

id=dev.rustylight.client
packaging=clients/desktop/packaging/linux
stage=$(mktemp -d)/Rustylight.AppDir
install -Dm755 "$binary" "$stage/usr/bin/rustylight"
strip --strip-unneeded "$stage/usr/bin/rustylight"
for library in libva.so.2 libva-drm.so.2; do
    install -Dm644 "$(readlink -f "/usr/lib/x86_64-linux-gnu/$library")" "$stage/usr/lib/fallback/$library"
done
install -Dm644 "$packaging/$id.desktop" "$stage/usr/share/applications/$id.desktop"
install -Dm644 "$packaging/rustylight.png" "$stage/usr/share/icons/hicolor/512x512/apps/$id.png"
# The license and the notices of every component the package carries.
install -Dm644 LICENSE "$stage/usr/share/doc/rustylight/LICENSE.txt"
python3 scripts/package-notices.py x86_64-unknown-linux-gnu "$stage/usr/share/doc/rustylight/THIRD-PARTY-NOTICES.txt"
desktop-file-validate "$stage/usr/share/applications/$id.desktop"
# What the AppImage runtime and desktops look for at the top.
install -m755 /kit/AppRun "$stage/AppRun"
ln -s "usr/share/applications/$id.desktop" "$stage/$id.desktop"
ln -s "usr/share/icons/hicolor/512x512/apps/$id.png" "$stage/$id.png"
ln -s "$id.png" "$stage/.DirIcon"

# An AppImage is the runtime followed by a squashfs image of the folder.
mkdir -p "$out"
image="$stage.squashfs"
mksquashfs "$stage" "$image" -all-root -noappend -no-progress -quiet -comp zstd -Xcompression-level 19
package="$out/Rustylight-linux-x64.AppImage"
cat /opt/appimage-runtime "$image" > "$package.part"
chmod 755 "$package.part"
mv -f "$package.part" "$package"
version=$(tr -d '\r' < Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
# A container has no FUSE: the package unpacks itself for these starts. The second one is a
# system without libva.
for hidden in "" /usr/lib/x86_64-linux-gnu/libva.so.2; do
    [ -z "$hidden" ] || mv "$hidden" "$hidden.hidden"
    printed=$(cd "$(dirname "$stage")" && "$package" --appimage-extract-and-run --version)
    [ -z "$hidden" ] || mv "$hidden.hidden" "$hidden"
    [ "$printed" = "Rustylight $version" ] || { echo "The package says: $printed" >&2; exit 1; }
done
(cd "$out" && sha256sum "$(basename "$package")" | tee "$(basename "$package").sha256")
