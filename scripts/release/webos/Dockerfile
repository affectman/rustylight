# Toolbox for the LG webOS client: builds Rustylight for webOS TVs on a Windows (or any
# x86_64) machine and packs the IPK. build-webos.ps1 builds this image on demand, tagged
# with a hash of this directory, and runs cargo in it.
#
# - arm-webos-linux-gnueabi SDK from openlgtv/buildroot-nc4 (32-bit ARM, glibc, the
#   toolchain moonlight-tv and the webOS Homebrew Channel build with).
# - SDL2 for webOS from webosbrew/SDL-webOS: prebuilt, Zlib licence, shipped inside the IPK.
#   clang generates the sdl2-sys bindings for 32-bit ARM (the crate ships 64-bit ones only).
# - Rust pinned to the version of the desktop builds, target armv7-unknown-linux-gnueabi.
# - qemu-arm runs the armv7 unit tests and the headless probe. They link against the SDK's
#   glibc 2.12 but run on Debian's armel glibc (same EABI, same /lib/ld-linux.so.3), as on
#   the TVs, whose glibc is newer: under qemu 10 the 2.12 loader itself crashes, even for C.
# - @webos-tools/cli (ares-package) packs the IPK.
FROM debian:trixie-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl xz-utils bzip2 file \
        build-essential cmake ninja-build pkg-config python3 git clang libclang-dev \
        qemu-user libc6-armel-cross libgcc-s1-armel-cross nodejs npm \
    && rm -rf /var/lib/apt/lists/*

ARG SDK_URL=https://github.com/openlgtv/buildroot-nc4/releases/download/2026.08-webos/arm-webos-linux-gnueabi_sdk-buildroot-x86_64.tar.gz
ARG SDK_SHA256=2230a6351e5cce6fcb9d4fdcb4697335f223995401ef969c81744aaeb14c5344
RUN curl -fsSL -o /tmp/sdk.tar.gz "$SDK_URL" \
    && echo "$SDK_SHA256  /tmp/sdk.tar.gz" | sha256sum -c - \
    && mkdir -p /opt \
    && tar -xzf /tmp/sdk.tar.gz -C /opt \
    && mv /opt/arm-webos-linux-gnueabi_sdk-buildroot /opt/webos-sdk \
    && /opt/webos-sdk/relocate-sdk.sh \
    && rm /tmp/sdk.tar.gz

ARG SDL_URL=https://github.com/webosbrew/SDL-webOS/releases/download/release-2.32.10-webos.2/SDL2-2.32.10-webos.tar.gz
ARG SDL_SHA256=4726920702a35c1bd9304a513d5d3a1c5e16bed299140927524888d56632ec6f
RUN curl -fsSL -o /tmp/sdl.tar.gz "$SDL_URL" \
    && echo "$SDL_SHA256  /tmp/sdl.tar.gz" | sha256sum -c - \
    && mkdir -p /opt/sdl-webos \
    && tar -xzf /tmp/sdl.tar.gz -C /opt/sdl-webos \
    && rm /tmp/sdl.tar.gz

ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:/opt/webos-sdk/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.0 \
        --target armv7-unknown-linux-gnueabi \
    && rustup component add clippy rustfmt

ARG ARES_VERSION=3.2.6
RUN npm install -g "@webos-tools/cli@$ARES_VERSION" && npm cache clean --force

# The SDK's glibc 2.12 predates getauxval(); see compat/getauxval.c.
COPY compat/ /opt/webos-compat/src/
RUN arm-webos-linux-gnueabi-gcc -O2 -fPIC -Wall -Werror -c /opt/webos-compat/src/getauxval.c \
        -o /opt/webos-compat/getauxval.o

ENV WEBOS_SDK=/opt/webos-sdk \
    WEBOS_SYSROOT=/opt/webos-sdk/arm-webos-linux-gnueabi/sysroot \
    SDL_WEBOS=/opt/sdl-webos \
    CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER=arm-webos-linux-gnueabi-gcc \
    CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_RUNNER="qemu-arm -L /usr/arm-linux-gnueabi -E LD_LIBRARY_PATH=/opt/webos-sdk/arm-webos-linux-gnueabi/sysroot/usr/lib" \
    CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_RUSTFLAGS="-C link-arg=/opt/webos-compat/getauxval.o -L /opt/sdl-webos/lib" \
    CC_armv7_unknown_linux_gnueabi=arm-webos-linux-gnueabi-gcc \
    CXX_armv7_unknown_linux_gnueabi=arm-webos-linux-gnueabi-g++ \
    AR_armv7_unknown_linux_gnueabi=arm-webos-linux-gnueabi-ar \
    CMAKE_TOOLCHAIN_FILE_armv7_unknown_linux_gnueabi=/opt/webos-sdk/share/buildroot/toolchainfile.cmake \
    PKG_CONFIG_armv7_unknown_linux_gnueabi=/opt/webos-sdk/bin/pkg-config \
    BINDGEN_EXTRA_CLANG_ARGS_armv7_unknown_linux_gnueabi="--sysroot=/opt/webos-sdk/arm-webos-linux-gnueabi/sysroot" \
    CMAKE_GENERATOR=Ninja \
    CMAKE_POLICY_VERSION_MINIMUM=3.5 \
    CARGO_TARGET_DIR=/target

COPY build.sh /kit/
WORKDIR /src
