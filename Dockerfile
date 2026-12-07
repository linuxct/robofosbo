# syntax=docker/dockerfile:1
FROM rust:1.95.0-bookworm AS build
ARG TARGETARCH
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
ARG FOSCBOT_REVISION=local
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target,id=robofosbo-${TARGETARCH},sharing=locked \
    cargo build --locked --release \
 && install -D -m 0755 target/release/foscbot /out/foscbot

FROM debian:bookworm-slim
LABEL org.opencontainers.image.title="RoboFosbo" \
      org.opencontainers.image.source="https://github.com/linuxct/robofosbo" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && install -d -o 10001 -g 10001 /data
WORKDIR /app
COPY --from=build /out/foscbot /usr/local/bin/foscbot
COPY assets ./assets
COPY LICENSE /usr/share/doc/foscbot/LICENSE
ENV FOSCBOT_DATA=/data FOSCBOT_ASSETS=/app/assets
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/foscbot"]
