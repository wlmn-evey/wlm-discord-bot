# syntax=docker/dockerfile:1

# Stage 1: Build the React + Tailwind v4 Dashboard
FROM node:22-bookworm-slim AS frontend-builder
WORKDIR /app/dashboard/frontend
COPY dashboard/frontend/package.json dashboard/frontend/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY dashboard/frontend/index.html dashboard/frontend/postcss.config.js dashboard/frontend/vite.config.js ./
COPY dashboard/frontend/public ./public
COPY dashboard/frontend/src ./src
RUN npm run build

# Stage 2: Build the Rust Bot + Axum API Server (matched Debian Bookworm GLIBC)
FROM rust:1-slim-bookworm AS rust-builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git pkg-config && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY scripts/migration-manifest.sh ./scripts/
RUN bash scripts/migration-manifest.sh > /app/migrations.sha384
COPY src ./src
# Rebuild our crate even when only the migration directory gained a file.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/app/target,sharing=locked \
    touch src/db/mod.rs \
    && cargo build --release --locked --no-default-features --bin wlm-discord-bot \
    && cp /app/target/release/wlm-discord-bot /app/wlm-discord-bot

# Stage 3: Minimal Hardened Runtime Image
FROM debian:bookworm-slim AS runtime
WORKDIR /app
# Refresh Debian packages once per CI attempt. The scan and push share the same key.
ARG RUNTIME_APT_REFRESH=local
RUN apt-get update \
    && apt-get upgrade -y --no-install-recommends \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin wlm \
    && mkdir -p /app/data \
    && chown wlm:wlm /app/data

COPY --from=rust-builder --chown=root:root /app/wlm-discord-bot /app/wlm-discord-bot
COPY --from=rust-builder --chown=root:root /app/migrations.sha384 /app/migrations.sha384
COPY --from=frontend-builder --chown=root:root /app/dashboard/frontend/dist /app/dashboard/frontend/dist

ENV API_BIND_ADDR=0.0.0.0:8080 \
    STATIC_FRONTEND_DIR=/app/dashboard/frontend/dist \
    LOG_DIR=/app/data \
    RUST_LOG=info,wlm_discord_bot=info

USER wlm
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD port="${API_BIND_ADDR##*:}"; port="${port:-8080}"; curl -fsS "http://127.0.0.1:${port}/api/health" || exit 1

ENTRYPOINT ["/app/wlm-discord-bot"]
