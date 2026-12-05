# syntax=docker/dockerfile:1

# Stage 1: Build native sync-server and wasm32 crdt-wasm bindings
FROM rust:1-bookworm AS rust-builder
WORKDIR /app

RUN rustup target add wasm32-unknown-unknown && \
    cargo install wasm-bindgen-cli --version 0.2.130 --locked

COPY Cargo.toml rust-toolchain.toml ./
COPY .cargo ./.cargo
COPY crates ./crates
COPY scripts ./scripts

RUN cargo build --release --package sync-server && \
    ./scripts/build-wasm.sh

# Stage 2: Build static React + TypeScript + Wasm frontend
FROM node:24-bookworm-slim AS web-builder
WORKDIR /app/web

COPY web/package.json web/package-lock.json ./
RUN npm ci

COPY web/ ./
COPY --from=rust-builder /app/web/src/wasm-pkg ./src/wasm-pkg

RUN npm run typecheck && npm run build

# Stage 3: Minimal runtime container serving WS relay + static SPA
FROM debian:bookworm-slim AS runtime
WORKDIR /app

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates && \
    rm -rf /var/lib/apt/lists/* && \
    mkdir -p /data

COPY --from=rust-builder /app/target/release/sync-server /usr/local/bin/sync-server
COPY --from=web-builder /app/web/dist /app/web/dist

ENV SYNC_BIND=0.0.0.0:8080
ENV SYNC_DB_PATH=/data/sync_relay.sqlite
ENV SYNC_STATIC_DIR=/app/web/dist

EXPOSE 8080
VOLUME ["/data"]

CMD ["sync-server"]
