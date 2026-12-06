# Build and test image for the redaction verifier, and the image of the corpus check
# (scripts/redaction-corpus/check.py): the pinned Rust toolchain, the two independent tools the
# verifier drives (qpdf and Poppler) and pdfminer.six, the third reader of text of the corpus check.
#
# Everything is pinned: the base image by its digest (ubuntu 24.04, the image of the CI runner), qpdf
# and Poppler by the package versions of a dated snapshot of the Ubuntu archive (so that these
# versions can still be installed after newer ones come out), and pdfminer.six and the packages it
# needs by version and the SHA-256 of their wheels (x86-64), the rustup installer by its version and
# SHA-256. The verifier and the corpus check print
# the versions they ran with, so a result can be tied to them; REDACTION_TOOL_VERSIONS below is what
# the corpus check insists on. The PDFium library of the x-ray render is not in the image:
# scripts/run-in-docker.sh and the CI job fetch the pinned build with scripts/fetch-pdfium.mjs of
# the repository and hand it in.
#
# Build with no context:
#   docker build -t redaction-verify:3 - < tools/redaction-verify/Dockerfile
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
ARG SNAPSHOT=20261201T000000Z
ARG RUSTUP_VERSION=1.28.2
ARG RUSTUP_SHA256=20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c
ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/opt/pdfminer/bin:$PATH \
    REDACTION_TOOL_VERSIONS="qpdf=11.9.0 poppler=24.02.0 pdfminer.six=20260107"
# The snapshot is served over HTTPS, so the certificates come first, from the archive of the base.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get update --snapshot "$SNAPSHOT" \
    && apt-get install -y --no-install-recommends --snapshot "$SNAPSHOT" \
       curl build-essential \
       qpdf=11.9.0-1.1ubuntu0.1 poppler-utils=24.02.0-1ubuntu9.11 python3-venv=3.12.3-0ubuntu2.1 \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv /opt/pdfminer \
    && printf '%s\n' \
       'pdfminer.six==20260107 --hash=sha256:366585ba97e80dffa8f00cebe303d2f381884d8637af4ce422f1df3ef38111a9' \
       'charset-normalizer==3.5.3 --hash=sha256:e5e4785d8a0adeadfbdf75f4efc357911842674651cbafd7e97f69b11ec3cbc6' \
       'cryptography==51.0.1 --hash=sha256:17805e0fa1d90997b0841d4091e7f96b333af9ad5807f6dfee3ea2e630f5ed54' \
       'cffi==2.1.1 --hash=sha256:c1453022f490d2459a11819d83ad1d586e9ff65a12ac3e705ffebd46d3685dcf' \
       'pycparser==3.12 --hash=sha256:a076f3f489b39b43ed13563a1dafe42447445bec2e294154ec5c57fcdda4c85e' \
       > /tmp/pdfminer.txt \
    && /opt/pdfminer/bin/pip install --no-cache-dir --no-deps --only-binary :all: --require-hashes -r /tmp/pdfminer.txt \
    && rm /tmp/pdfminer.txt \
    && curl -fsSL -o /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init" \
    && echo "$RUSTUP_SHA256  /tmp/rustup-init" | sha256sum -c - \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --profile minimal --default-toolchain 1.99.1 \
    && rm /tmp/rustup-init \
    && rustup component add clippy rustfmt \
    && qpdf --version | head -1 && pdftotext -v 2>&1 | head -1 && pdf2txt.py --version
