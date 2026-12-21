# syntax=docker/dockerfile:1.7
# fanfarr backend image (ADR 0012). Built natively per architecture in CI (no QEMU for Rust).

ARG RUST_VERSION=1.100.1
ARG DEBIAN_RELEASE=trixie

# ---- chef: toolchain + cargo-chef ---------------------------------------------------------
FROM rust:${RUST_VERSION}-slim-${DEBIAN_RELEASE} AS chef
ARG CARGO_CHEF_VERSION=0.1.78
RUN cargo install cargo-chef --locked --version "${CARGO_CHEF_VERSION}"
WORKDIR /src

# ---- planner: dependency recipe -------------------------------------------------------------
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# ---- builder: cached deps, then the app ---------------------------------------------------
FROM chef AS builder
ARG FANFARR_VERSION=0.0.0-dev
COPY --from=planner /src/recipe.json recipe.json
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo chef cook --release --locked --recipe-path recipe.json -p fanfarr
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    FANFARR_VERSION="${FANFARR_VERSION}" cargo build --release --locked -p fanfarr \
 && install -Dm755 target/release/fanfarr /out/fanfarr

# ---- fake-providers: hermetic fakes for the frontend's e2e tests (not for production) -------
FROM chef AS fake-builder
COPY --from=planner /src/recipe.json recipe.json
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo chef cook --release --locked --recipe-path recipe.json -p fake-providers
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo build --release --locked -p fake-providers \
 && install -Dm755 target/release/fake-providers /out/fake-providers

FROM debian:${DEBIAN_RELEASE}-slim AS fake-providers
COPY --from=fake-builder /out/fake-providers /usr/local/bin/fake-providers
ENV FAKE_PROVIDERS_BIND=0.0.0.0:8690
EXPOSE 8690
USER 65532:65532
CMD ["fake-providers"]

# ---- tools: pinned, checksum-verified yt-dlp ------------------------------------------------
FROM debian:${DEBIAN_RELEASE}-slim AS tools
ARG TARGETARCH
# Checksums are pinned here (not fetched from the release) so a tampered release fails the build.
ARG YTDLP_VERSION=2026.12.12
ARG YTDLP_SHA256_AMD64=57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a
ARG YTDLP_SHA256_ARM64=13bfe554bc33a4c476a57f95484ddc3003a67d57381002ce2193005b84cbb81a
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
RUN set -eux; \
    case "${TARGETARCH}" in \
      amd64) asset=yt-dlp_linux; sum="${YTDLP_SHA256_AMD64}" ;; \
      arm64) asset=yt-dlp_linux_aarch64; sum="${YTDLP_SHA256_ARM64}" ;; \
      *) echo "unsupported arch ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo "/tmp/${asset}" \
      "https://github.com/yt-dlp/yt-dlp/releases/download/${YTDLP_VERSION}/${asset}"; \
    echo "${sum}  /tmp/${asset}" | sha256sum -c -; \
    install -Dm755 /tmp/${asset} /out/yt-dlp

# ---- runtime -------------------------------------------------------------------------------
FROM debian:${DEBIAN_RELEASE}-slim AS runtime
ARG FANFARR_VERSION=0.0.0-dev
LABEL org.opencontainers.image.version="${FANFARR_VERSION}" \
      org.opencontainers.image.title="fanfarr-backend" \
      org.opencontainers.image.description="On-demand music acquisition and library manager" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates ffmpeg libchromaprint-tools tini \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid 1000 fanfarr \
 && useradd --uid 1000 --gid fanfarr --home-dir /config --no-create-home --shell /usr/sbin/nologin fanfarr \
 && mkdir -p /config /data

COPY --from=tools /out/yt-dlp /usr/local/bin/yt-dlp
COPY --from=builder /out/fanfarr /usr/local/bin/fanfarr
COPY docker/entrypoint.sh /usr/local/bin/entrypoint.sh

ENV FANFARR_CONFIG_DIR=/config \
    FANFARR_BIND=0.0.0.0:8686 \
    PATH=/config/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    PUID=1000 PGID=1000 UMASK=002

EXPOSE 8686
VOLUME ["/config"]
HEALTHCHECK --interval=30s --timeout=10s --start-period=20s --retries=3 \
  CMD ["fanfarr", "healthcheck"]

ENTRYPOINT ["tini", "--", "entrypoint.sh"]
CMD ["fanfarr"]
