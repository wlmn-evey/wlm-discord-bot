# Stage 1: Build the React + Tailwind v4 Dashboard
FROM node:22-slim AS frontend-builder
WORKDIR /app/dashboard/frontend
COPY dashboard/frontend/package.json dashboard/frontend/package-lock.json ./
RUN npm ci
COPY dashboard/frontend/ ./
RUN npm run build

# Stage 2: Build the Rust Bot + Axum API Server
FROM rust:1-slim AS rust-builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY migrations ./migrations
COPY src ./src
RUN cargo build --release --locked

# Stage 3: Minimal Runtime Image
FROM debian:bookworm-slim AS runtime
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home wlm \
    && mkdir -p /app/data && chown -R wlm:wlm /app

COPY --from=rust-builder /app/target/release/wlm-discord-bot /app/wlm-discord-bot
COPY --from=frontend-builder /app/dashboard/frontend/dist /app/dashboard/frontend/dist

ENV API_BIND_ADDR=0.0.0.0:8080 \
    STATIC_FRONTEND_DIR=/app/dashboard/frontend/dist \
    DATABASE_URL=sqlite:///app/data/bot.db?mode=rwc \
    LOG_DIR=/app/data \
    RUST_LOG=info,wlm_discord_bot=info

USER wlm
EXPOSE 8080

ENTRYPOINT ["/app/wlm-discord-bot"]
