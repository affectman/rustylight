# The Linux toolbox that turns a signed Rustylight.app into a verified DMG on a
# Windows build machine: hfsprogs makes and checks the HFS+ volume, libdmg-hfsplus
# fills it and compresses it into UDIF, dmg2img decodes the result independently.
# package.py builds this image on demand, tagged with a hash of this directory.
#
# libdmg-hfsplus 7ac55ec (GPL-3.0) is vendored as source and only runs here, at
# build time; nothing of it ships in Rustylight.
FROM debian:bookworm-slim
# hfsprogs (mkfs.hfsplus, fsck.hfsplus) is in non-free: Apple Public Source License.
RUN sed -i 's/^Components: main$/Components: main non-free/' /etc/apt/sources.list.d/debian.sources \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        hfsprogs dmg2img python3 cmake make gcc g++ libc6-dev zlib1g-dev \
    && rm -rf /var/lib/apt/lists/*
# Only zlib: without OpenSSL libdmg leaves out FileVault encryption, which a public
# installer does not use (and its filevault.c does not build against OpenSSL 3).
COPY libdmg-hfsplus-7ac55ec.tar.gz /tmp/
RUN tar -xzf /tmp/libdmg-hfsplus-7ac55ec.tar.gz -C /tmp \
    && cmake -S /tmp/libdmg-hfsplus-7ac55ec64c96f7800d9818ce64c79670e7f02b67 -B /opt/libdmg \
    && cmake --build /opt/libdmg --target dmg-bin hfsplus -j "$(nproc)" \
    && rm -rf /tmp/libdmg-hfsplus-*
COPY pack.sh catalog.py /kit/
WORKDIR /work
