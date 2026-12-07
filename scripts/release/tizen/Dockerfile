# Toolbox for the Samsung Tizen client: Rust compiled to WebAssembly with Emscripten.
#
# Samsung's own Emscripten (1.39.4.7) ships only the old fastcomp backend, which cannot link
# what a current Rust emits. The TV's browser provides the sockets and the media player itself
# (the `tizentvwasm` object); this image uses a current Emscripten and carries Samsung's
# MIT/NCSA bindings to those objects as JS libraries of its own.
#
# Threads need atomics in std, so std is rebuilt (-Zbuild-std) with a pinned nightly.
FROM emscripten/emsdk:7.0.1

ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
ARG RUST_NIGHTLY=nightly-2026-11-20
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$RUST_NIGHTLY" \
    && rustup component add rust-src \
    && rustup target add wasm32-unknown-emscripten

# ring 0.17 has no SystemRandom for emscripten, though the getrandom it calls supports it
# (getentropy). The copy here adds emscripten to that list and nothing else. The build points
# cargo at it with --config 'patch.crates-io.ring.path="/opt/ring"' on a copy of the sources,
# so the repository's Cargo.toml and Cargo.lock stay as they are.
ARG RING_SHA256=a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7
RUN curl -fsSL -o /tmp/ring.crate https://static.crates.io/crates/ring/ring-0.17.14.crate \
    && echo "$RING_SHA256  /tmp/ring.crate" | sha256sum -c - \
    && tar -xzf /tmp/ring.crate -C /opt \
    && mv /opt/ring-0.17.14 /opt/ring \
    && sed -i '/^    target_os = "dragonfly",$/a\    target_os = "emscripten",' /opt/ring/src/rand.rs \
    && grep -q '^    target_os = "emscripten",$' /opt/ring/src/rand.rs \
    && rm /tmp/ring.crate

ENV CARGO_TARGET_DIR=/target
WORKDIR /src
