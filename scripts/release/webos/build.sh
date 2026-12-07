#!/bin/sh
# Builds the webOS IPK inside the toolbox (see Dockerfile): the release binary, SDL2-webOS
# next to it, appinfo.json with the workspace version, then ares-package.
#   build.sh [output directory]          the IPK, written to /out by default
#   build.sh --test                      armv7 tests of the core and the TV crate under qemu
set -eu

if [ "${1:-}" = "--test" ]; then
    # The webOS code builds only for the TV, so only this build lints it.
    cargo clippy --locked --target armv7-unknown-linux-gnueabi --all-targets \
        -p rustylight-webos -p rustylight-tv -p rustylight-player-kit -p rustylight-launcher \
        -- -D warnings
    cargo test --locked --target armv7-unknown-linux-gnueabi \
        -p rustylight-host -p rustylight-app -p rustylight-tv
    # The stream tests time frames; under emulation they run one at a time.
    cargo test --locked --target armv7-unknown-linux-gnueabi -p rustylight-stream \
        -- --test-threads=1
    exit 0
fi

out=${1:-/out}
target=armv7-unknown-linux-gnueabi
cargo build --locked --release -p rustylight-webos --target "$target"

stage=$(mktemp -d)/dev.rustylight.client
mkdir -p "$stage/bin" "$stage/lib"
cp "$CARGO_TARGET_DIR/$target/release/rustylight-webos" "$stage/bin/"
arm-webos-linux-gnueabi-strip "$stage/bin/rustylight-webos"
cp -L "$SDL_WEBOS/lib/libSDL2-2.0.so.0" "$stage/lib/"
cp /src/clients/webos/packaging/icon.png /src/clients/webos/packaging/icon_large.png \
    /src/clients/webos/packaging/splash.png "$stage/"
# The license and the notices of every component the IPK carries, SDL2 for webOS included.
cp /src/LICENSE "$stage/LICENSE.txt"
(cd /src && python3 scripts/package-notices.py "$target" "$stage/THIRD-PARTY-NOTICES.txt")
# A Windows checkout may write Cargo.toml with CRLF; the carriage return would hide the version.
version=$(tr -d '\r' < /src/Cargo.toml | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
[ -n "$version" ] || { echo "No workspace version in Cargo.toml" >&2; exit 1; }
python3 - "$version" /src/clients/webos/packaging/appinfo.json "$stage/appinfo.json" <<'PY'
import json, sys
version, source, target = sys.argv[1:]
info = json.load(open(source, encoding="utf-8"))
info["version"] = version
json.dump(info, open(target, "w", encoding="utf-8"), indent=4, ensure_ascii=False)
PY

# Only the libraries the TV does not have may be needed at run time.
needed=$(arm-webos-linux-gnueabi-readelf -d "$stage/bin/rustylight-webos" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p')
for library in $needed; do
    case "$library" in
        libSDL2-2.0.so.0|libfontconfig.so.1|libdl.so.2|libgcc_s.so.1|librt.so.1|libpthread.so.0|libm.so.6|libc.so.6|ld-linux.so.3) ;;
        *) echo "Unexpected library dependency: $library" >&2; exit 1 ;;
    esac
done

mkdir -p "$out"
ares-package --no-minify "$stage" -o "$out"
ipk="$out/dev.rustylight.client_${version}_arm.ipk"
test -f "$ipk"
sha256sum "$ipk" | sed "s#  $out/#  #" > "$ipk.sha256"
cat "$ipk.sha256"
