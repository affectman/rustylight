#!/usr/bin/env bash
# Builds Skia for armeabi-v7a and packs it in the skia-binaries archive format that skia-bindings
# downloads. rust-skia publishes prebuilt Android binaries only for arm64-v8a and x86_64, and the
# Skia source build fails on Windows (it needs symlinks), so this runs in a Linux container:
#
#   docker run --rm -v "$PWD:/src:ro" -v "$PWD/target/skia-binaries:/out" \
#     -v rustylight-skia-cache:/cache rust:bookworm bash /src/clients/android/skia/build-armv7.sh
#
# The archive lands in target/skia-binaries/<version>, where clients/android/build_native.py picks
# it up. Upload it to the `skia-binaries-<version>` release of this repository and pin its file
# name and SHA-256 in ARMV7_SKIA of build_native.py, which downloads it on other machines and in
# CI. Rebuild it when Cargo.lock moves to another skia-bindings version.
set -euo pipefail

target=armv7-linux-androideabi
version=$(awk '/^name = "skia-bindings"$/ { getline; gsub(/"/, "", $3); print $3 }' /src/Cargo.lock)
[ -n "$version" ] || { echo "skia-bindings is missing from Cargo.lock" >&2; exit 1; }

apt-get update -qq
apt-get install -y -qq --no-install-recommends ninja-build python3 unzip >/dev/null

ndk=/cache/android-ndk-r29
if [ ! -d "$ndk" ]; then
    curl -fsSL -o /cache/ndk.zip https://dl.google.com/android/repository/android-ndk-r29-linux.zip
    unzip -q /cache/ndk.zip -d /cache
    rm /cache/ndk.zip
fi
grep -q '^Pkg.Revision = 29.0.14206865$' "$ndk/source.properties"
rustup target add "$target"

# A throwaway crate with the same skia-safe features as Slint's Android renderer
# (i-slint-renderer-skia: gl and vulkan on top of the defaults).
project=/cache/skia-$version
mkdir -p "$project/src"
cat > "$project/Cargo.toml" <<EOF
[package]
name = "skia-armv7"
version = "0.0.0"
edition = "2021"

[workspace]

[dependencies]
skia-safe = { version = "=$version", features = ["gl", "vulkan"] }
EOF
: > "$project/src/lib.rs"

bin=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
export CARGO_HOME=/cache/cargo
export ANDROID_NDK=$ndk ANDROID_NDK_HOME=$ndk
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER=$bin/armv7a-linux-androideabi29-clang
export CC_armv7_linux_androideabi=$bin/armv7a-linux-androideabi29-clang
export CXX_armv7_linux_androideabi=$bin/armv7a-linux-androideabi29-clang++
export AR_armv7_linux_androideabi=$bin/llvm-ar
# bindgen has to parse the NDK's libc++ headers, which a distribution libclang neither finds nor
# understands; the NDK ships its own. Loaded as a library, it cannot find its builtin headers.
export LIBCLANG_PATH=$ndk/toolchains/llvm/prebuilt/linux-x86_64/lib
resource_dir=$(ls -d "$LIBCLANG_PATH"/clang/* | head -n 1)
export BINDGEN_EXTRA_CLANG_ARGS_armv7_linux_androideabi="-resource-dir=$resource_dir"
# A download that cannot succeed: skia-bindings prints the archive key, then builds from source.
export SKIA_BINARIES_URL='file:///nonexistent/{key}'

cd "$project"
cargo build --release --target "$target" -p skia-bindings

build=target/$target/release/build
# Build script stdout is `output` in the classic build directory layout, `run/stdout` in the new one.
key=$(find "$build" -path '*skia-bindings*' \( -name output -o -name stdout \) -exec sed -n 's|^TRYING TO DOWNLOAD AND INSTALL SKIA BINARIES: [^/]*/||p' {} + | head -n 1)
skia=$(dirname "$(find "$build" -path '*skia-bindings*' -path '*/out/skia/*' -name libskia.a | head -n 1)")
[ -n "$key" ] && [ -f "$skia/libskia.a" ] || { echo "no Skia build output in $build" >&2; exit 1; }

staging=$(mktemp -d)
mkdir "$staging/skia-binaries"
cp "$skia/libskia.a" "$skia/libskia-bindings.a" "$skia/bindings.rs" "$staging/skia-binaries/"
license=$(ls "$CARGO_HOME"/registry/src/*/skia-bindings-"$version"/skia*/LICENSE | head -n 1)
cp "$license" "$staging/skia-binaries/LICENSE_SKIA"
printf '%s' "$version" > "$staging/skia-binaries/tag.txt"
printf '%s' "$key" > "$staging/skia-binaries/key.txt"
mkdir -p "/out/$version"
tar -czf "/out/$version/skia-binaries-$key.tar.gz" -C "$staging" skia-binaries
echo "Packed target/skia-binaries/$version/skia-binaries-$key.tar.gz"
