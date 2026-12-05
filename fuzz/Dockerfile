# Image for long fuzz runs (fuzz/campaign.sh): the pinned nightly toolchain of fuzz/rust-toolchain.toml,
# the pinned cargo-fuzz and a C++ compiler for libFuzzer. The sources, the PDFium build and the
# corpus are not in the image; campaign.sh puts them in a volume.
#
#   docker build --build-arg TOOLCHAIN=nightly-2026-10-29 -t partridge-fuzz:nightly-2026-10-29 - < fuzz/Dockerfile
FROM ubuntu:24.04
ARG TOOLCHAIN
ARG CARGO_FUZZ_VERSION=0.13.2
ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN test -n "$TOOLCHAIN" \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl build-essential git \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$TOOLCHAIN" \
    && cargo install cargo-fuzz --version "=$CARGO_FUZZ_VERSION" --locked \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git
