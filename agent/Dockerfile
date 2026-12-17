# マルチステージ Dockerfile：memd と density-controller のイメージビルド（ADR-0015 未確定 6 / C2）。
# ビルド例（agent/ ディレクトリまたはリポジトリルートから）：
#   docker build -f agent/Dockerfile --target memd       -t ghcr.io/chikato222/mem-density-memd:0.1.0       agent
#   docker build -f agent/Dockerfile --target controller -t ghcr.io/chikato222/mem-density-controller:0.1.0 agent
ARG RUST_VERSION=1.100

FROM rust:${RUST_VERSION}-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked --bin memd --bin density-controller

FROM debian:bookworm-slim AS memd
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/memd /usr/local/bin/memd
LABEL org.opencontainers.image.source="https://github.com/chikato222/mem-density" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.description="mem-density node agent (memd)"
ENTRYPOINT ["/usr/local/bin/memd"]

FROM debian:bookworm-slim AS controller
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/density-controller /usr/local/bin/density-controller
USER 65534:65534
EXPOSE 8080
LABEL org.opencontainers.image.source="https://github.com/chikato222/mem-density" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.description="mem-density cluster controller and scheduler extender"
ENTRYPOINT ["/usr/local/bin/density-controller"]
