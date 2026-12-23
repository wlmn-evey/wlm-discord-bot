# Production Deployment Runbook

Operational runbook for deploying, monitoring, backing up, restoring, and rolling back `wlm-discord-bot` on a Linux VPS or with Managed Cloud PostgreSQL.

For security invariants and secret rotation procedures, see [`../SECURITY.md`](../SECURITY.md). For runtime architecture, see [`ARCHITECTURE.md`](ARCHITECTURE.md).

---

## 1. Deployment Topologies (`docker-compose.yml`)

[`docker-compose.yml`](../docker-compose.yml) supports both self-hosted and managed PostgreSQL deployments without modifying the file:

For an existing production host, start with [the release procedure](#4-deploying-a-release-and-recovering-from-failure). This section covers initial provisioning.

Confirm the Infisical project, environment and folder for the host before starting services. Use [`.env.example`](../.env.example) as a list of names. The base Compose file reads `.env` for `wlm-bot`. Keep that file free of secrets and use a managed runtime integration or Compose override to pass the required settings to the container. Compose interpolation alone only supplies variables referenced in the Compose file.

### Option A: Self-Hosted PostgreSQL 17 on VPS (Bundled)

1. Supply a strong hex or alphanumeric `POSTGRES_PASSWORD` through Infisical. Compose interpolates it directly into the connection URL.
2. Leave `DATABASE_URL` unset so the bot connects to the bundled PostgreSQL service on the internal network.
3. Start both services from the configured environment.
   ```bash
   docker compose up -d --build
   ```
   *(If `POSTGRES_PASSWORD` is empty, the `postgres` container entrypoint intentionally exits non-zero with a clear error message.)*

### Option B: Managed Cloud PostgreSQL (Neon / Supabase / RDS)

1. Supply `DATABASE_URL` through Infisical. Use `sslmode=verify-full` when the provider supplies a CA bundle.
2. Leave `POSTGRES_PASSWORD` unset.
3. Start only the bot from the configured environment.
   ```bash
   docker compose up -d --no-deps --build wlm-bot
   ```

### Pre-Built GHCR Images on a Production VPS

CI (`.github/workflows/ci.yml`) publishes container images (with SBOM/provenance attestations and Trivy scanning) to GitHub Container Registry (`ghcr.io/<owner>/<repo>:sha-<shortsha>` and `:latest`). To deploy pre-built images instead of building on the VPS, pair `docker-compose.yml` with a small `docker-compose.prod.yml` override on the server:

```yaml
# /opt/wlm-discord-bot/docker-compose.prod.yml (example — keep on VPS)
services:
  wlm-bot:
    build: !reset null
    image: ${WLM_BOT_IMAGE:-ghcr.io/your-org/wlm-discord-bot:latest}
```

Then deploy specific release tags using [`scripts/deploy.example.sh`](../scripts/deploy.example.sh) as described in [section 4](#4-deploying-a-release-and-recovering-from-failure).

### Keeping VPS `docker-compose.yml` in Sync with This Repository

When maintaining a server-local `docker-compose.yml` on the VPS (instead of layering a minimal `docker-compose.prod.yml` override on top of the tracked [`docker-compose.yml`](../docker-compose.yml)), review diffs against the repository copy after infrastructure updates so security and reliability hardening does not drift:

- **Limit the database container to its own settings.** Pass only `POSTGRES_DB`, `POSTGRES_USER` and `POSTGRES_PASSWORD`. Do not attach the bot’s environment to PostgreSQL.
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
- **Set `DASHBOARD_ORIGIN`:** Set to your public HTTPS dashboard origin(s) (comma-separated if multiple). Keep `PUBLIC_API_ORIGINS` strictly to external sites that consume `/api/public/*` or `/api/member/*`. The first public address is also the one the bot links to in Discord. Without one (for example with only `localhost`), a message about a penalty can't link to the appeal form and tells the member to contact the moderators.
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

## 4. Deploying a release and recovering from failure

### Routine release through GitHub Actions

1. Review the changes against the deployed commit. For database changes or a missing compatible rollback image, complete [the recovery preflight](#before-an-upgrade) before releasing.
2. Push or merge the reviewed commit to `main`. To redeploy the current head, run **CI & Deploy** manually with `main` selected. The [workflow](../.github/workflows/ci.yml) only deploys on these two events. Pull requests run checks without changing production.
3. Open the run for the intended commit. After the Rust and dashboard jobs pass, **Build & Deploy to Production** uses the `production` environment. It scans the Linux image, checks migrations against an isolated PostgreSQL instance and publishes to GHCR. The VPS receives the tag `sha-<first seven commit characters>`.
4. Check both **Deploy on VPS via restricted SSH gate** and **Verify live HTTPS health & Discord gateway readiness**. The public check requires `ok` and `bot_logged_in` to be true. A published image alone does not establish what is running. For recovery, compare the intended tag with the host’s last good tag and follow [the failure procedure](#deployment-and-failure-behavior).

### Deployment inputs

The SSH step reads four GitHub Actions repository secrets. These belong to the deployment job. Keep them out of the bot and database environments.

| Actions secret | Purpose |
| --- | --- |
| `VPS_HOST` | Destination of the release |
| `VPS_USER` | Account that invokes the restricted deployment script |
| `VPS_SSH_KEY` | Private key used by the CI runner to authenticate |
| `VPS_SSH_KNOWN_HOSTS` | Trusted server host key entry for the destination |

The runner enforces strict host key checking. The CI key fingerprint identifies the client key and cannot replace the server’s `known_hosts` entry. If the host check fails, confirm the server identity through a trusted operator channel before updating the managed entry.

Check names and timestamps in **Settings → Secrets and variables → Actions**. [GitHub’s metadata API](https://docs.github.com/en/rest/actions/secrets#list-repository-secrets) does not return the saved values. Confirm the Infisical project, environment, folder and sync before changing deployment inputs. The workflow reads the GitHub secrets directly and does not establish their upstream mapping. Never infer production credentials from a similarly named test server.

Two optional Actions variables override the workflow defaults.

| Variable | Default |
| --- | --- |
| `VPS_DEPLOY_SCRIPT` | `/home/wlmn/wlm-rust-bot/deploy.sh` |
| `HEALTHCHECK_URL` | `https://bot.wlmn.org/api/health` |

### Installing or updating the VPS script

CI invokes the installed script and passes the image tag. **It does not install script changes.** The example below uses `/opt/wlm-discord-bot`. If you use this layout, set `VPS_DEPLOY_SCRIPT` to the installed path and align the restricted SSH command with it. Images built with this Dockerfile include `/app/migrations.sha384`. A legacy image without the manifest cannot be selected as a new release or automatic rollback target.

```bash
install -d -m 750 /opt/wlm-discord-bot
install -m 700 scripts/deploy.example.sh /opt/wlm-discord-bot/deploy.sh
```

Configure `APP_DIR` with the absolute directory containing both Compose files. Set `IMAGE_REPO` to your image repository. Put these settings in the host's restricted deployment wrapper or the local script defaults. This script expects Bash, Docker Compose, `flock`, `curl` and write access to the application directory.

- **Bundled PostgreSQL** uses `docker compose exec -T postgres` and the database container's own credentials. Start the database before the first deployment.
- **Managed PostgreSQL** requires host `psql` and `WLM_PGSERVICE` set to a libpq service profile with read access to `_sqlx_migrations`. Point that profile at the **same database and schema** used by the bot. Supply database credentials through the host’s Infisical integration. The script does not read the bot's `.env` as shell code.

The script locks the deployment directory, checks the resolved Compose image, pulls the candidate and records its image ID. It compares the applied versions and checksums with the beginning of the image manifest. An unknown version, edited checksum, failed migration or unavailable ledger stops the release before replacement. An empty database with no previous service is eligible for an initial install.

### Before an upgrade

A code-only release can reuse the previous image when its verified manifest matches the candidate and live database. For schema changes, or if no compatible previous image can be verified, prepare a separate recovery image and a fresh backup. This includes the first upgrade from the older images that lack a manifest.

When a migration only adds something the running version ignores, such as a new nullable column, release it on its own before the code that uses it. The app refuses to start on a database with a migration it doesn't know, so an image from before the migration can't be the way back. The image from this first release can: it knows the migration and runs the old code. Its own way back is the backup, so take that first.

1. Make a native backup or a managed recovery point using section 6. Restore it into an isolated staging database, restrict access to the clone and check the restored data. Never point staging at production Discord, mail or payment services.
2. Test the exact candidate and a separate known-good recovery image against the clone. The recovery image must run on the upgraded schema and embed the exact same versions and checksums. An older binary that only knows migrations through `0033` will reject later applied versions even if the SQL changes were additive. Use a tested compatibility build or a forward repair.
3. Rehearse a failed replacement, recovery, representative reads and writes, and HTTP and test gateway readiness. Record recovery time, any potential write loss and the backup identifier. Keep the recovery image available locally. If the candidate failed CI deployment because the receipt was missing, use the candidate already published to the registry.
4. Only after those checks, write the receipt on the VPS. Set `CANDIDATE_TAG`, `RECOVERY_TAG`, `IMAGE_REPO`, `APP_DIR` and `BACKUP_ID` for the tested pair. The backup identifier must be a single nonsecret word. Confirm that the image IDs match the staging evidence.

```bash
set -eu
umask 077
docker pull "$IMAGE_REPO:$CANDIDATE_TAG"
docker pull "$IMAGE_REPO:$RECOVERY_TAG"
candidate_id=$(docker image inspect --format '{{.Id}}' "$IMAGE_REPO:$CANDIDATE_TAG")
recovery_id=$(docker image inspect --format '{{.Id}}' "$IMAGE_REPO:$RECOVERY_TAG")
printf '%s %s %s %s %s\n' "$candidate_id" "$RECOVERY_TAG" "$recovery_id" \
  "$(date +%s)" "$BACKUP_ID" > "$APP_DIR/.verified-recovery"
```

This receipt is an operator attestation. It expires after 24 hours by default (`RECOVERY_MAX_AGE_SECS=86400`). The script verifies the timestamp, image IDs, manifest compatibility and presence of a backup reference. The operator verifies that the backup restores and that the recovery build works. Rehearse and issue a new receipt if either image changes.

### Deployment and failure behavior

```bash
IMAGE_REPO="ghcr.io/your-org/wlm-discord-bot" \
APP_DIR="/opt/wlm-discord-bot" \
HEALTH_URL="http://127.0.0.1:8080/api/health" \
  /opt/wlm-discord-bot/deploy.sh sha-abc1234
```

The script recreates only the bot with `--no-deps --no-build --pull never`. It verifies the running image ID, database and gateway health, and actual migration history before writing a good tag. The gateway check defaults to enabled.

| Result | Script behavior |
| ------ | --------------- |
| Pull or preflight fails | Leave the service alone. Fix the reported prerequisite and retry. |
| Replacement fails but the previous image and database are still healthy | Leave the existing service running. |
| Replacement or readiness fails after the old service stops | Stop the candidate to prevent further migrations. Re-read the database. Start only an image matching the resulting schema and verify its identity and health. |
| History is partial, unverifiable or has no matching image | Stop automatic recovery. Follow section 6 and preserve current data. |
| Recovery image fails to start or pass checks | Report a critical failure for manual intervention. |

The deployment exits nonzero on every failed candidate, including a successful automatic rollback. The script never restores a database or removes migration history.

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

When upgrading a Givebutter installation through migration 0036, run Givebutter reconciliation from the dashboard. For a partial refund interrupted on the old release, the provider's cumulative balance resolves whether that refund was already applied. Until reconciliation, the webhook returns a conflict for a replay of that ambiguous refund.

### If Go Live stops at a channel reuse step

Go Live compares the planned type, parent and permissions with the guild listing. Immediately before reusing a channel or category, it fetches that Discord resource again by ID. If the fetch fails or the identity, normalized name, type, parent or permission overwrites changed, the step fails before it can bind a setting or post a starter panel.

Check the channel and category in Discord. Confirm who can view the channel, then refresh **Rehearsal Studio → Staged Plan** and retry or stage a different name. The check also runs on retries that already have a channel ID. It does not repair earlier bindings or monitor permission changes after reuse.

### One-time Go Live check after migration 0034

Earlier Go Live releases could reuse a same-name channel without checking who could view it. Run this read-only query in the bot database to list channel settings bound through that path before the upgrade.

```sql
SELECT guild_id, setting_key, applied_resource_id AS discord_channel_id,
       display_name, permission_summary_json
FROM rehearsal_staged_actions
WHERE action_type = 'create_channel' AND status = 'reused_existing'
  AND setting_key IS NOT NULL AND applied_resource_id IS NOT NULL
  AND applied_at::timestamptz <= (
      SELECT installed_on FROM _sqlx_migrations WHERE version = 34 AND success
  )
ORDER BY guild_id, setting_key, applied_at DESC;
```

For each row, compare the recorded channel ID with that setting's current selection in **Setup & Settings**. If it still matches, compare Discord's channel and category permissions with the intended audience shown in the row. For a staff-only channel, check **View Channel** for `@everyone`, other roles, and individual member overrides. If the audience is wrong, select a verified private channel in Setup & Settings and save the binding.

**Rehearsal Studio → Staged Plan** flags pre-upgrade pending panels, channel plans with starter panels, explicit duplicate creations, and earlier Discord writes with uncertain outcomes. Check the target in Discord, remove each reviewed item individually, and stage only the work that is still missing. If a channel already exists, bind it in Setup & Settings and stage a missing panel on that channel by ID.

### Before applying the privacy and delivery migrations

Migration `0037` begins recording which census role grants the bot owns. Existing roles are ambiguous. Review sensitive historical mappings in each linked server and preserve roles earned independently.

Migration `0038` permanently scrubs content and attachment references for previously deleted Ask a Mod messages and reapplies redaction to erased forum replies. Resolve any approved retention requirements before migrating. After restoring an older backup, replay the privacy changes made since that backup before enabling member access or Discord sync.

Let active onboarding backfills finish before the upgrade. Migration `0039` marks old running jobs as failed because their target lists existed only in memory. Check Discord role grants against recorded approvals before retrying any interrupted job.

### After upgrading refunds and temporary bans

Migration `0040` tracks hashed refund identities separately from provider totals. Existing partial refunds have no historical per-event evidence. Run Givebutter reconciliation. If a local record shows a full refund while the provider reports a smaller refunded amount, review the transaction and refund history before changing the local balance. The bot deliberately avoids automatically lowering that amount. See [the reviewed correction procedure](../scripts/correct-reviewed-refund.sql) for confirmed historical overcounts.

Older temporary ban timers can lack a case ID even when Discord's reason includes one. Review those timers against the Discord audit log. Confirm the live ban matches the expired action and that no later ban replaced it before lifting it. New temporary bans record the case and expiry together.

### Discord cleanup and client changes

Migration 0041 queues cleanup of known Discord copies of previously erased records. Before connecting the gateway, verify the bot can edit its own cards and manage the affected threads. Review the pending counts in each server’s Privacy dashboard after startup. A retry warning means staff should verify channel access and thread permissions. Original member-authored Discord messages remain under the member’s control. Successful jobs discard their delivery coordinates.

Deploy the dashboard and API together. A member deletion requires an explicit scope and the same session’s five-minute preview token. Staff replies require a per-draft request ID. If Discord delivery is uncertain, check the private thread before posting again. Go Live needs the current review version and acknowledgement of applicable sweep warnings. Reload old dashboard tabs before confirming actions.

### Taking a Native `pg_dump` Backup

Choose a protected `BACKUP_DIR` outside the application directory. Use PostgreSQL client tools compatible with the server.

```bash
set -eu
umask 077
BACKUP_FILE="$BACKUP_DIR/wlm-bot-$(date -u +%Y%m%dT%H%M%SZ).dump"

# Bundled PostgreSQL
docker compose exec -T postgres sh -ec '
  export PGPASSWORD="$POSTGRES_PASSWORD"
  exec pg_dump -w -U "$POSTGRES_USER" -d "$POSTGRES_DB" -Fc' > "$BACKUP_FILE"
```

For a managed database, use the same backup path setup and replace the Docker command with `PGSERVICE="$BACKUP_SERVICE" pg_dump -w -Fc -f "$BACKUP_FILE"`. Use a protected libpq profile with access to all application data. Keep encrypted backups off-host with a retention limit. Verify by restoring to a separate empty database.

### Restoring into an isolated database

Prepare an empty database separate from production. For bundled PostgreSQL, set `RESTORE_DB` to that database name. For managed PostgreSQL configure `RESTORE_SERVICE` to point at the isolated destination. Run the matching command.

```bash
# Bundled PostgreSQL
docker compose exec -T postgres sh -ec '
  export PGPASSWORD="$POSTGRES_PASSWORD"
  test -n "$1" && test "$1" != "$POSTGRES_DB" || exit 1
  exec pg_restore -w -U "$POSTGRES_USER" -d "$1" --no-owner --single-transaction' \
  -- "$RESTORE_DB" < "$BACKUP_FILE"

# Managed PostgreSQL
PGSERVICE="$RESTORE_SERVICE" pg_restore -w --no-owner --single-transaction \
  -d "service=$RESTORE_SERVICE" "$BACKUP_FILE"
```

Verify the restored migration history and key application records. Keep access restricted and remove temporary copies when the exercise is complete.

### Rolling back a release

For a code-only problem, use the previously verified compatible tag recorded on successful deployment. After a migration, this file names the rehearsed recovery image. A fresh installation has no such tag.

```bash
/opt/wlm-discord-bot/deploy.sh "$(cat /opt/wlm-discord-bot/.previous-good-tag)"
```

If automatic recovery stopped, capture the exact applied versions and checksums and inspect the failed step. Preserve current data. Prefer repairing forward with a tested image compatible with the observed history. Never edit `_sqlx_migrations` or turn off SQLx validation to force an older binary to start.

If the only viable route is an older backup, first freeze writes, take a safety snapshot of the current database and identify writes that would be lost. Restore the older point into a separate database and reconcile intervening writes, especially privacy requests and donor records. Get operational approval for the recovery point and any remaining loss. Switch the bot and deployment checks to the verified destination and deploy a matching image. Confirm both health fields before reopening access. Never restart a failed candidate against the restored database just to check health.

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
