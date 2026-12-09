# Production Deployment Runbook

Operational runbook for deploying, monitoring, backing up, restoring, and rolling back `wlm-discord-bot` on a Linux VPS or with Managed Cloud PostgreSQL.

For security invariants and secret rotation procedures, see [`../SECURITY.md`](../SECURITY.md). For runtime architecture, see [`ARCHITECTURE.md`](ARCHITECTURE.md).

---

## 1. Deployment Topologies (`docker-compose.yml`)

[`docker-compose.yml`](../docker-compose.yml) supports both self-hosted and managed PostgreSQL deployments without modifying the file:

### Option A: Self-Hosted PostgreSQL 17 on VPS (Bundled)

1. Copy [`.env.example`](../.env.example) to `.env` (`chmod 600 .env`).
2. Generate a strong **hex/alphanumeric-only** `POSTGRES_PASSWORD` (e.g. `openssl rand -hex 32`) — avoid URL-reserved characters (`@`, `/`, `?`, `#`, `:`, `%`) because `docker-compose.yml` interpolates `POSTGRES_PASSWORD` directly into `DATABASE_URL`.
3. Leave `DATABASE_URL` commented/unset in `.env` so `wlm-bot` connects automatically to the internal `postgres:17-alpine` container over the air-gapped `db-internal` network (port `5432` is never exposed to the host or internet).
4. Start both services:
   ```bash
   docker compose up -d --build
   ```
   *(If `POSTGRES_PASSWORD` is empty, the `postgres` container entrypoint intentionally exits non-zero with a clear error message.)*

### Option B: Managed Cloud PostgreSQL (Neon / Supabase / RDS)

1. Set `DATABASE_URL=postgres://user:pass@host:5432/wlm_bot?sslmode=require` in `.env` (Rustls handles TLS natively; use `sslmode=verify-full` if your provider supplies a CA bundle).
2. Leave `POSTGRES_PASSWORD` unset/empty — Compose does not fail interpolation when skipping the `postgres` service.
3. Start only `wlm-bot`:
   ```bash
   docker compose up -d --no-deps --build wlm-bot
   ```

### Pre-Built GHCR Images on a Production VPS

CI (`.github/workflows/ci.yml`) publishes signed container images (with SBOM/provenance attestations and Trivy scanning) to GitHub Container Registry (`ghcr.io/<owner>/<repo>:sha-<shortsha>` and `:latest`). To deploy pre-built images instead of building on the VPS, pair `docker-compose.yml` with a small `docker-compose.prod.yml` override on the server:

```yaml
# /opt/wlm-discord-bot/docker-compose.prod.yml (example — keep on VPS)
services:
  wlm-bot:
    build: !reset null
    image: ${WLM_BOT_IMAGE:-ghcr.io/your-org/wlm-discord-bot:latest}
```

Then deploy specific immutable tags using [`scripts/deploy.example.sh`](../scripts/deploy.example.sh) (see Section 4).

### Keeping VPS `docker-compose.yml` in Sync with This Repository

When maintaining a server-local `docker-compose.yml` on the VPS (instead of layering a minimal `docker-compose.prod.yml` override on top of the tracked [`docker-compose.yml`](../docker-compose.yml)), review diffs against the repository copy after infrastructure updates so security and reliability hardening does not drift:

- **Never add `env_file: .env` to the PostgreSQL service:** The database container only needs `POSTGRES_DB`, `POSTGRES_USER`, and `POSTGRES_PASSWORD` passed via its `environment:` block (Docker Compose interpolates those from `.env` automatically). Attaching `env_file: .env` to `postgres` loads `DISCORD_BOT_TOKEN`, `SESSION_SECRET`, Givebutter/Resend keys, and HMAC secrets into the database container's environment.
- **Keep log rotation and shutdown grace periods aligned:** Ensure both services retain the bounded `json-file` `logging:` block (`max-size: "20m"`, `max-file: "5"`) and `wlm-bot` retains `stop_grace_period: 30s` for clean Discord shard disconnects and voice XP flushing.
- **Audit database container env keys after any Compose change** (prints key names only, never values):
  ```bash
  docker inspect <postgres-container> --format '{{range .Config.Env}}{{println .}}{{end}}' | cut -d= -f1 | sort
  ```
  Confirm only `POSTGRES_*` and standard base-image variables appear.

---

## 2. Reverse Proxy, TLS & Pre-Flight Checklist

`wlm-bot` binds strictly to `127.0.0.1:8080` on the host (`docker-compose.yml`). Place a TLS-terminating reverse proxy (Caddy, nginx, or Cloudflare Tunnel) in front of it:

- **HTTPS is mandatory in production:**
  - Givebutter sends `GIVEBUTTER_WEBHOOK_SECRET` directly in the `Signature` HTTP header (`POST /api/webhooks/givebutter`). Never expose this endpoint over plain HTTP.
  - Set `DISCORD_REDIRECT_URI=https://<your-domain>/api/auth/callback` so session cookies enable `Secure` + `HttpOnly` + `SameSite=Lax`, Axum emits `Strict-Transport-Security`, and same-origin CSRF checks enforce `https://`.
- **Configure `TRUSTED_PROXY_IPS`:** Set `TRUSTED_PROXY_IPS` to the exact IP or CIDR of your reverse proxy (e.g. `127.0.0.1,::1` for host-local nginx/Caddy, or your Docker/VPC proxy CIDR). Without this, `X-Forwarded-For` / `X-Real-IP` are ignored and all proxied clients share one rate-limit bucket.
- **Set `DASHBOARD_ORIGIN`:** Set to your public HTTPS dashboard origin(s) (comma-separated if multiple). Keep `PUBLIC_API_ORIGINS` strictly to external sites that consume `/api/public/*` or `/api/member/*`.
- **Set strong secrets:** `SESSION_SECRET` (`openssl rand -hex 64`), `PRIVACY_ARCHIVE_HASH_SECRET` (`>=32` chars), and `DONATION_CLAIM_HASH_SECRET` (`>=32` chars, if using Givebutter).
- **Check `ALLOWED_GUILD_IDS`:** Leave empty for self-service multi-server mode, or verify every entry is a valid Discord snowflake (invalid tokens fail closed at startup).

---

## 3. Container Hardening & Log Rotation

[`docker-compose.yml`](../docker-compose.yml) already applies runtime hardening and bounded logging to both services:

- **Security constraints:** `read_only: true` root filesystem, `cap_drop: [ALL]` (minimal entrypoint caps only on `postgres`), `security_opt: [no-new-privileges:true]`, `pids_limit: 128`, memory caps (`256m` bot / `512m` postgres), non-root `wlm` user (UID `10001`), and `stop_grace_period: 30s` on `wlm-bot` for clean Discord shard disconnect and log flush.
- **Docker stdout/stderr rotation:** Both `wlm-bot` and `postgres` configure:
  ```yaml
  logging:
    driver: json-file
    options:
      max-size: "20m"
      max-file: "5"
  ```
  This bounds Docker JSON logs to at most **100 MB per container** (5 × 20 MB) so VPS disk space cannot be exhausted.
- **Application file logs (`wlm-data` volume):** `src/main.rs` writes daily rolling logs (`bot.log.YYYY-MM-DD`) to `LOG_DIR` (`/app/data`) with `max_log_files(14)` (automatic 14-day retention).

---

## 4. Automated Deploy & Rollback Script (`scripts/deploy.example.sh`)

A sanitized, executable reference deploy script is provided at [`scripts/deploy.example.sh`](../scripts/deploy.example.sh). Install and customize it on the VPS (outside the git working tree or with restricted permissions):

```bash
install -d -m 750 /opt/wlm-discord-bot
install -m 700 scripts/deploy.example.sh /opt/wlm-discord-bot/deploy.sh
```

Key behaviors of `scripts/deploy.example.sh`:

1. Validates the requested image tag against a strict allowlist (`^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`).
2. Captures the currently running container image (`PREVIOUS_IMAGE`) before making changes.
3. Pulls the new image tag and recreates `wlm-bot` with `--no-deps` (never restarting local `postgres`).
4. Polls `/api/health` until **both** `"ok":true` (PostgreSQL connectivity) **and** `"bot_logged_in":true` (Discord gateway `Ready`) succeed (configurable via `REQUIRE_BOT_LOGGED_IN=true`).
5. **Automatic rollback:** If the health check fails after all retries, the script prints the last 50 container log lines, restores `PREVIOUS_IMAGE`, re-checks health, and exits non-zero so CI marks the deployment failed.

Example manual invocation on the VPS:

```bash
IMAGE_REPO="ghcr.io/your-org/wlm-discord-bot" \
APP_DIR="/opt/wlm-discord-bot" \
HEALTH_URL="http://127.0.0.1:8080/api/health" \
  /opt/wlm-discord-bot/deploy.sh sha-abc1234
```

---

## 5. Health Check Verification (`/api/health`)

`GET /api/health` (`src/api/mod.rs`) returns HTTP `200 OK` when PostgreSQL responds to `SELECT 1::bigint`, or `503 Service Unavailable` if the database check fails:

```json
{
  "ok": true,
  "db": "ok",
  "bot_logged_in": true
}
```

| Field | Meaning | Action if `false` / `"error"` |
| ----- | ------- | ----------------------------- |
| `ok` / `db` | PostgreSQL pool liveness (`SELECT 1`) | Check `postgres` container health or managed DB credentials/network/TLS. |
| `bot_logged_in` | Discord gateway client reached `Ready` | Check `docker logs wlm-discord-bot` for missing config (`DISCORD_BOT_TOKEN`), invalid `ALLOWED_GUILD_IDS`, privileged intent errors, or Discord outages. |

Always verify **both** `"ok":true` and `"bot_logged_in":true` after every deployment:

```bash
curl -fsS --max-time 5 http://127.0.0.1:8080/api/health
# Or over public HTTPS:
curl -fsS --max-time 5 https://your-domain.example/api/health
```

---

## 6. PostgreSQL Backup, Restore & Rollback Procedures

> **Important: `/api/admin/backup` and `/api/owner/backup` are NOT SQL restore dumps.**  
> Those endpoints (`src/db/mod.rs`, `src/api/routes/admin.rs`) export a consistent, session-scrubbed **logical JSON snapshot** (`format: "wlm-discord-bot-postgres-backup-v1"`) inside a `REPEATABLE READ` read-only transaction, intentionally omitting ephemeral session/secret tables. There is **no built-in JSON-to-PostgreSQL restore CLI**. For disaster recovery and pre-upgrade safety, always take native PostgreSQL `pg_dump` backups (or managed DB PITR snapshots).

### Taking a Native `pg_dump` Backup

**Bundled Docker PostgreSQL:**

```bash
set -a && source .env && set +a
BACKUP_FILE="wlm-bot-$(date -u +%Y%m%dT%H%M%SZ).dump"
docker compose exec -T postgres \
  pg_dump -U "${POSTGRES_USER:-wlm}" -d "${POSTGRES_DB:-wlm_bot}" -Fc \
  > "${BACKUP_FILE}"
chmod 600 "${BACKUP_FILE}"
```

**Managed Cloud PostgreSQL:**

```bash
set -a && source .env && set +a
BACKUP_FILE="wlm-bot-$(date -u +%Y%m%dT%H%M%SZ).dump"
pg_dump "${DATABASE_URL}" -Fc -f "${BACKUP_FILE}"
chmod 600 "${BACKUP_FILE}"
```

Store encrypted backups off-host (e.g. object storage with retention lifecycle) and test restores periodically on a staging database.

### Restoring from a `pg_dump` Backup

1. **Stop the bot** so no background workers or HTTP handlers write during restore:
   ```bash
   docker compose stop wlm-bot
   ```
2. **Restore into PostgreSQL** (custom-format `-Fc` dump):
   - *Bundled Docker PostgreSQL:*
     ```bash
     set -a && source .env && set +a
     docker compose exec -T postgres \
       pg_restore -U "${POSTGRES_USER:-wlm}" -d "${POSTGRES_DB:-wlm_bot}" \
       --clean --if-exists --no-owner --single-transaction \
       < "${BACKUP_FILE}"
     ```
   - *Managed Cloud PostgreSQL:*
     ```bash
     set -a && source .env && set +a
     pg_restore -d "${DATABASE_URL}" \
       --clean --if-exists --no-owner --single-transaction \
       "${BACKUP_FILE}"
     ```
3. **Start the bot and verify health:**
   ```bash
   docker compose start wlm-bot
   curl -fsS http://127.0.0.1:8080/api/health
   ```

### Rolling Back a Release

- **Code-only rollback (no new incompatible DB migration):**
  Re-deploy the previous known-good image tag (recorded in `${APP_DIR}/.previous-good-tag` by `deploy.example.sh`):
  ```bash
  /opt/wlm-discord-bot/deploy.sh "$(cat /opt/wlm-discord-bot/.previous-good-tag)"
  ```
- **Release that ran a new `migrations/00XX_*.sql` file:**
  `sqlx` migrations are forward-only and verified by checksum on startup. Before deploying any release that adds a migration, take a fresh `pg_dump`. If you must roll back past a breaking migration:
  1. `docker compose stop wlm-bot`
  2. Restore the pre-deploy `pg_dump` (procedure above)
  3. Deploy the previous image tag and confirm `"ok":true` and `"bot_logged_in":true` on `/api/health`.

---

## 7. Quick Incident Triage

```bash
# Container status & recent logs
docker compose ps
docker compose logs --tail=100 wlm-bot

# Inspect persistent daily file logs inside wlm-data
docker compose exec wlm-bot ls -lh /app/data

# Check PostgreSQL readiness (bundled Postgres)
docker compose exec postgres pg_isready -U "${POSTGRES_USER:-wlm}" -d "${POSTGRES_DB:-wlm_bot}"

# Check live API & Discord gateway readiness
curl -fsS http://127.0.0.1:8080/api/health
```
