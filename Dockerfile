# Builds the Pi binary anywhere Docker runs, so the Nix shell is a
# convenience rather than a requirement.
#
#   docker build --target artifact --output type=local,dest=dist .
#
# leaves `dist/tesbridge` - an aarch64 binary for Raspberry Pi OS - and
# `dist/web`, the frontend it serves. Both go where `pi/install.sh` puts them.
#
# The image builds on whatever architecture the host is: the Rust toolchain
# runs natively and cross compiles, which is minutes rather than the hour an
# emulated arm64 build takes.
FROM rust:1-bookworm AS build

# Debian serves every architecture from the same archive, so the arm64
# libraries the link needs come from an added architecture rather than a
# separate sysroot.
RUN dpkg --add-architecture arm64 \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        gcc-aarch64-linux-gnu \
        libc6-dev-arm64-cross \
        cmake \
        pkg-config \
        protobuf-compiler \
        libdbus-1-dev:arm64 \
    && rm -rf /var/lib/apt/lists/*

# Deliberately no clang and no libclang. aws-lc-sys runs bindgen whenever it
# can find one, and otherwise uses the bindings it already ships for this
# exact target - which is both faster and the only thing that links here.
RUN rustup target add aarch64-unknown-linux-gnu

ENV CARGO_BUILD_TARGET=aarch64-unknown-linux-gnu \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    PKG_CONFIG_ALLOW_CROSS=1 \
    PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig \
    CARGO_TERM_COLOR=never

WORKDIR /src

# Dependencies first, against a stub main, so that editing the bridge does not
# rebuild the whole crate graph. Cargo.lock is copied with them: the build is
# meant to produce the same binary tomorrow as today.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release \
    && rm -rf src

COPY . .
# The stub left its fingerprint behind, so the real main has to look newer
# than the build that compiled it.
RUN touch src/main.rs && cargo build --release

# Nothing but the two things that get installed, so `--output` writes a clean
# directory rather than a container image.
FROM scratch AS artifact
COPY --from=build /src/target/aarch64-unknown-linux-gnu/release/tesbridge /tesbridge
COPY --from=build /src/web /web
