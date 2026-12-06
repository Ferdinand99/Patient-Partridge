# Image for long fuzz runs (fuzz/campaign.sh): the pinned nightly toolchain of fuzz/rust-toolchain.toml,
# the pinned cargo-fuzz and a C++ compiler for libFuzzer. The sources, the PDFium build and the
# corpus are not in the image; campaign.sh puts them in a volume.
#
# Pinned like the image of tools/redaction-verify: the base image by its digest, the packages from a
# dated snapshot of the Ubuntu archive, the rustup installer by its version and SHA-256.
#
#   docker build --build-arg TOOLCHAIN=nightly-2026-10-29 -t partridge-fuzz:nightly-2026-10-29 - < fuzz/Dockerfile
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
ARG TOOLCHAIN
ARG CARGO_FUZZ_VERSION=0.13.2
ARG SNAPSHOT=20261201T000000Z
ARG RUSTUP_VERSION=1.28.2
ARG RUSTUP_SHA256=20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c
ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
# The snapshot is served over HTTPS, so the certificates come first, from the archive of the base.
RUN test -n "$TOOLCHAIN" \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get update --snapshot "$SNAPSHOT" \
    && apt-get install -y --no-install-recommends --snapshot "$SNAPSHOT" curl build-essential git \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL -o /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init" \
    && echo "$RUSTUP_SHA256  /tmp/rustup-init" | sha256sum -c - \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --profile minimal --default-toolchain "$TOOLCHAIN" \
    && rm /tmp/rustup-init \
    && cargo install cargo-fuzz --version "=$CARGO_FUZZ_VERSION" --locked \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git
