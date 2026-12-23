# Toolbox for the Linux client: builds Rustylight and packs the AppImage. build-linux.ps1
# builds this image on demand, tagged with a hash of this directory, and runs cargo in it.
#
# - Ubuntu 22.04: a program linked against its glibc 2.35 runs on SteamOS 3, Ubuntu 22.04,
#   Debian 12, Fedora and later.
# - FFmpeg with the three decoders the client needs and nothing else, linked into the program:
#   the libraries of the systems differ in version and in the codecs they were built with. It
#   stays under the LGPL: no GPL or non-free part is enabled. libva, EGL and OpenGL ES come from
#   the system, because they belong to its graphics driver.
# - dav1d decodes AV1 on the CPU.
# - The AppImage runtime is linked statically: the package needs no FUSE library to start.
# - Mesa's software GPU and PyAV are here for the tests (build.sh --test).
FROM ubuntu:22.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl xz-utils file git \
        build-essential cmake ninja-build meson nasm pkg-config python3 squashfs-tools desktop-file-utils \
        libx11-dev libxext-dev libxrandr-dev libxcursor-dev libxi-dev libxss-dev libxfixes-dev \
        libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libwayland-dev wayland-protocols libdecor-0-dev \
        libegl-dev libgles-dev libgl-dev libdrm-dev libgbm-dev libva-dev \
        libasound2-dev libpulse-dev libpipewire-0.3-dev libudev-dev libdbus-1-dev \
        libfontconfig-dev libfreetype-dev \
        libegl-mesa0 libgl1-mesa-dri fonts-dejavu-core python3-av python3-numpy \
    && rm -rf /var/lib/apt/lists/* \
    && install -Dm644 /usr/share/doc/libva2/copyright /opt/licenses/libva.txt

ARG DAV1D_VERSION=1.5.5
ARG DAV1D_SHA256=ca96b1d0ba3f01f55de7231d775892b64994ba061aaeeaaa4f662a390b3abf9e
RUN curl -fsSL -o /tmp/dav1d.tar.xz \
        "https://downloads.videolan.org/pub/videolan/dav1d/$DAV1D_VERSION/dav1d-$DAV1D_VERSION.tar.xz" \
    && echo "$DAV1D_SHA256  /tmp/dav1d.tar.xz" | sha256sum -c - \
    && mkdir /tmp/dav1d && tar -xJf /tmp/dav1d.tar.xz -C /tmp/dav1d --strip-components=1 \
    && meson setup /tmp/dav1d/build /tmp/dav1d --prefix=/opt/ffmpeg --libdir=lib --buildtype=release \
        --default-library=static -Denable_tools=false -Denable_tests=false \
    && ninja -C /tmp/dav1d/build install \
    && install -Dm644 /tmp/dav1d/COPYING /opt/licenses/dav1d.txt \
    && rm -rf /tmp/dav1d /tmp/dav1d.tar.xz

ENV PKG_CONFIG_PATH=/opt/ffmpeg/lib/pkgconfig
# The key that signs the releases of FFmpeg: FCF986EA15E6E293A5644F10B4322F04D67658D8. The
# checksum is of the archive its signature was checked for.
ARG FFMPEG_VERSION=8.1.4
ARG FFMPEG_SHA256=8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac
RUN curl -fsSL -o /tmp/ffmpeg.tar.xz "https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VERSION.tar.xz" \
    && echo "$FFMPEG_SHA256  /tmp/ffmpeg.tar.xz" | sha256sum -c - \
    && mkdir /tmp/ffmpeg && tar -xJf /tmp/ffmpeg.tar.xz -C /tmp/ffmpeg --strip-components=1 \
    && cd /tmp/ffmpeg \
    && ./configure --prefix=/opt/ffmpeg --enable-static --disable-shared --enable-pic --disable-debug \
        --disable-programs --disable-doc --disable-network --disable-autodetect --disable-everything \
        --disable-avdevice --disable-avfilter --disable-avformat --disable-swresample --disable-swscale \
        --enable-libdav1d --enable-libdrm --enable-vaapi \
        --enable-decoder=h264,hevc,av1,libdav1d --enable-hwaccel=h264_vaapi,hevc_vaapi,av1_vaapi \
    && make -j"$(nproc)" install \
    && { echo "FFmpeg $FFMPEG_VERSION"; cat LICENSE.md COPYING.LGPLv2.1; } > /opt/licenses/ffmpeg.txt \
    && cd / && rm -rf /tmp/ffmpeg /tmp/ffmpeg.tar.xz

ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.0 \
    && rustup component add clippy rustfmt

ARG RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
ARG RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
RUN curl -fsSL -o /opt/appimage-runtime "$RUNTIME_URL" \
    && echo "$RUNTIME_SHA256  /opt/appimage-runtime" | sha256sum -c - \
    && curl -fsSL -o /opt/licenses/appimage-runtime.txt \
        https://raw.githubusercontent.com/AppImage/type2-runtime/20251108/LICENSE \
    && echo "aa154fc9070614bbe7921f89db11efd1dba7a1f3a41685958110e2230f9c0ca1  /opt/licenses/appimage-runtime.txt" | sha256sum -c -

ENV CARGO_TARGET_DIR=/target CMAKE_POLICY_VERSION_MINIMUM=3.5
COPY build.sh AppRun /kit/
WORKDIR /src
