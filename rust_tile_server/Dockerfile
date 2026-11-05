# Multi-stage build for ultra-minimal, high-performance production binary
FROM rust:1.80-bullseye AS builder

WORKDIR /usr/src/rust_tile_server

# Install build dependencies
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    libopenjp2-7-dev \
    && rm -rf /var/lib/apt/lists/*

# Copy dependency manifest for build layer caching
COPY Cargo.toml ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src

# Copy real source code and build optimized release binary
COPY src ./src
RUN touch src/main.rs && RUSTFLAGS="-C target-cpu=native" cargo build --release

# Production runtime stage
FROM debian:bullseye-slim

WORKDIR /app

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libopenjp2-7 \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /usr/src/rust_tile_server/target/release/rust_tile_server /usr/local/bin/

ENV TILE_SERVER_HOST=0.0.0.0
ENV TILE_SERVER_PORT=8088
ENV TILE_SERVER_DATA_DIR=/data
ENV TILE_SERVER_CACHE_MB=4096

EXPOSE 8088

ENTRYPOINT ["/usr/local/bin/rust_tile_server"]

