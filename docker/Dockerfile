# Build environment for pogue-manager. The programs are linked against glibc 2.31 (through cargo-zigbuild), so they run on
# any distribution from 2021 on, whatever this image's own glibc is.
FROM debian:trixie@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential pkg-config curl ca-certificates git xz-utils python3 \
 && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:/opt/zig:$PATH
ARG RUST_VERSION=1.89.0
ARG ZIG_VERSION=0.13.0
# what is fetched is compared with the sums its makers publish, so a build is the same whenever it is made
ARG RUSTUP_VERSION=1.29.4
ARG RUSTUP_SHA256=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13
ARG ZIG_SHA256=d45312e61ebcc48032b77bc4cf7fd6915c11fa16e4aad116b66c9468211230ea
RUN curl -fsSL -o /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init" \
 && echo "$RUSTUP_SHA256  /tmp/rustup-init" | sha256sum -c - \
 && chmod +x /tmp/rustup-init && /tmp/rustup-init -y --profile minimal --default-toolchain "$RUST_VERSION" && rm /tmp/rustup-init \
 && curl -fsSL -o /tmp/zig.tar.xz "https://ziglang.org/download/$ZIG_VERSION/zig-linux-x86_64-$ZIG_VERSION.tar.xz" \
 && echo "$ZIG_SHA256  /tmp/zig.tar.xz" | sha256sum -c - \
 && tar -xJ -C /opt -f /tmp/zig.tar.xz && rm /tmp/zig.tar.xz \
 && mv "/opt/zig-linux-x86_64-$ZIG_VERSION" /opt/zig \
 && cargo install --locked cargo-zigbuild@0.19.8 \
 && rm -rf /opt/cargo/registry /opt/cargo/git \
 && chmod -R a+rwX /opt/cargo /opt/rustup
RUN rustup target add aarch64-unknown-linux-gnu && chmod -R a+rwX /opt/rustup
LABEL pogue.rust="$RUST_VERSION"
