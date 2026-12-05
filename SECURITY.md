# Security Policy

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues, pull requests, or Discord channels.

To report a suspected vulnerability privately:

1. Use **GitHub Security Advisories** (*Security* -> *Advisories* -> *Report a vulnerability* on this repository), or contact the repository maintainers directly through a private channel.
2. Include the affected component (slash command, HTTP API route, frontend view, or deployment manifest), clear reproduction steps or proof-of-concept, and expected security impact.
3. Avoid accessing, modifying, or exfiltrating other users' data while verifying an issue.

Maintainers aim to acknowledge private reports within **72 hours**, coordinate a fix and release plan before public disclosure, and credit reporters if desired.

---

## Production Security Requirements

### 1. Mandatory HTTPS & Transport Security

- **Givebutter Webhook `Signature` Header (`POST /api/webhooks/givebutter`)**: Givebutter sends the webhook signing secret directly in the `Signature` header on every delivery rather than signing the request body (`src/db/donations/crypto.rs`). The server hashes both values with SHA-256 and compares them in constant time (`subtle::ConstantTimeEq` with `zeroize` cleanup), caps webhook payloads at **256 KiB**, and rate-limits by client IP. Because the secret itself travels in the request header, **the webhook endpoint must only ever be exposed over HTTPS** behind a TLS-terminating reverse proxy.
- **Secure Session Cookies & HSTS**: Setting `DISCORD_REDIRECT_URI` to an `https://` URL automatically activates:
  - `Secure`, `HttpOnly`, and `SameSite=Lax` flags on `wlm_session` and `wlm_oauth_state` cookies (`src/api/auth/oauth.rs`).
  - `Strict-Transport-Security: max-age=31536000; includeSubDomains` (`src/api/mod.rs`).
  - HTTPS-only enforcement on same-origin CSRF origin checks (`src/api/mod.rs`).
- **Standard Security Headers**: Axum applies `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, and a restrictive `Content-Security-Policy` (`frame-ancestors 'none'`, `object-src 'none'`) across both `/api/*` and the served SPA, plus `Cache-Control: no-store` specifically on `/api/*` responses (`src/api/mod.rs`).

### 2. Guild Allowlist Fail-Closed Enforcement (`ALLOWED_GUILD_IDS`)

- Leaving `ALLOWED_GUILD_IDS` empty enables self-service multi-server mode (any server the bot is invited to can be managed by its Discord Admins).
- If `ALLOWED_GUILD_IDS` is set to **any non-empty value**, every comma-separated token is strictly parsed as a Discord snowflake (`src/config.rs`). If any token is invalid or the list parses to zero valid IDs, `AppConfig::validate()` reports a startup configuration error and `is_guild_allowed()` **fails closed (`false`)** for every guild—including `PRIMARY_GUILD_ID`—so a typo never silently opens the instance to unauthorized servers.

### 3. Reverse Proxy & Client IP Trust (`TRUSTED_PROXY_IPS`)

- `X-Forwarded-For` and `X-Real-IP` are **ignored** unless the direct TCP socket peer IP matches an entry in `TRUSTED_PROXY_IPS` (`src/api/mod.rs`).
- `TRUSTED_PROXY_IPS` accepts comma-separated single IP addresses and CIDR blocks in both IPv4 and IPv6, including dual-stack IPv4-mapped IPv6 addresses such as `::ffff:10.0.0.0/104` (`IpNetwork` in `src/config.rs`).
- When the direct peer is trusted, `X-Forwarded-For` is walked right-to-left past trusted proxy hops so spoofed left-hand client headers cannot bypass rate limits.

### 4. Local Auth Bypass Guard (`DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL`)

`AppConfig::local_unauthenticated_bypass_enabled()` (`src/config.rs`) is active **only** when all three conditions hold simultaneously:

1. The binary was compiled in **debug mode** (`cfg!(debug_assertions)` — unconditionally disabled in `--release` and Docker production builds).
2. `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL=true` is explicitly set.
3. `API_BIND_ADDR` is a loopback address (`127.0.0.1` or `::1`).

Requests arriving through forwarding proxies or non-loopback hosts are rejected (`local_bypass_rejected`).

### 5. Two-Tier CORS & CSRF Boundary

- **Tier 1 (Public & Member Routes)**: `/api/public/*`, `/api/member/*`, and session/logout endpoints allow `DASHBOARD_ORIGIN` plus optional `PUBLIC_API_ORIGINS`.
- **Tier 2 (Privileged Staff & Owner Routes)**: Staff and Bot Owner endpoints strictly allow `DASHBOARD_ORIGIN` (comma-separated) and exact same-origin `Host` — **never** `PUBLIC_API_ORIGINS`.
- All mutating HTTP requests (`POST`, `PUT`, `PATCH`, `DELETE`) require `X-Requested-With: fetch` (except verified `Authorization: Bearer <PUBLIC_QA_API_KEY>` server-to-server requests on `/api/public/qa/*` and Givebutter webhook deliveries on `/api/webhooks/givebutter`).

---

## GDPR & Data-Hygiene Guarantees

- **No Raw User Snowflakes on Public Leaderboards**: Public web leaderboards (`/leaderboard`, `/api/public/leaderboard/*`) never emit raw Discord `user_id` snowflakes. `sanitize_public_avatar_url()` (`src/api/routes/public_leaderboard.rs`) strips any avatar URL containing user snowflakes or `/avatars/`, `/users/`, `/banners/` segments, allowing only snowflake-free embed avatars or UI initials.
- **Staff-Note Confidentiality**: Self-service member portals and GDPR data exports (`src/db/privacy/export.rs`) strictly exclude private staff notes and internal review commentary (`member_notes`, `moderation_case_comments`, `ask_mod_threads.internal_note`, `suggestions.internal_note`, `data_subject_requests.admin_notes`, `welcome_queue_items.notes`/`escalation_reason`, and internal staff actor IDs). During GDPR Art. 17 erasure (`src/db/privacy/erasure.rs`), `member_notes` targeting the erased member are hard-deleted and erased staff author references are anonymized (`author_id = 0`) while legal-exempt moderation audit records are retained.
- **Zero Plaintext Donor Emails**: Givebutter donor emails are normalized and stored solely as HMAC-SHA256 hashes (`DONATION_CLAIM_HASH_SECRET`) plus masked display strings (`j***n@e***.com`).
- **Sanitized Logical Backups**: `POST /api/admin/backup` and `POST /api/owner/backup` exclude live secrets and session tables (`BACKUP_EXCLUDED_TABLES` in `src/db/mod.rs`: `sessions`, `session_guild_access`, `session_guild_revocations`, `goose_rampage_webhooks`, `donation_claim_challenges`, `xp_guild_reset_tokens`), stage temporary JSON files with `0o600` permissions, and remove them on stream completion or drop.
- **Secret Redaction in Logs**: `AppConfig`'s `Debug` implementation redacts all credentials as `[REDACTED]`, and `db::redact_database_url()` masks PostgreSQL passwords before logging.

---

## Secret Rotation Checklist

When rotating credentials (scheduled rotation or suspected exposure), update `.env` on the host, restart the service, and verify `/api/health`:

| Environment Variable | Where to Rotate | Restart / Operational Impact |
| -------------------- | --------------- | ---------------------------- |
| `SESSION_SECRET` | Generate new 64-byte hex (`openssl rand -hex 64`) | Immediately invalidates all signed `wlm_session` and `wlm_oauth_state` browser cookies; all staff and members sign in fresh via Discord OAuth2. |
| `DISCORD_BOT_TOKEN` | Discord Developer Portal -> Application -> **Bot** -> Reset Token | Bot briefly disconnects and reconnects on restart; verify `"bot_logged_in":true` on `/api/health`. |
| `DISCORD_CLIENT_SECRET` | Discord Developer Portal -> Application -> **OAuth2** -> Reset Secret | In-flight OAuth2 callbacks fail until restart; existing valid sessions are unaffected. |
| `GIVEBUTTER_WEBHOOK_SECRET` | Givebutter -> *Settings > Developers > Webhooks* | Update Givebutter and `.env` together; webhook deliveries fail with `401` during mismatch, and hourly API reconciliation catches up missed donations. |
| `GIVEBUTTER_API_KEY` | Givebutter -> *Settings > Developers > API Keys* | Rotate token in `.env`, restart, then revoke old key in Givebutter. |
| `RESEND_API_KEY` (or `DONATION_EMAIL_WEBHOOK_TOKEN`) | Resend dashboard (or custom email webhook receiver) | Issue new key, deploy updated `.env`, send a test claim email, then revoke the old key. |
| `PUBLIC_QA_API_KEY` | Generate new high-entropy key (`openssl rand -hex 32`) | Rotate simultaneously in bot `.env` and every trusted external backend calling `/api/public/qa/*`. |
| `POSTGRES_PASSWORD` / `DATABASE_URL` | PostgreSQL (`ALTER USER ...`) or managed DB console | For Docker Compose local Postgres, use hex/alphanumeric characters only (no URL-reserved chars). Update password in DB and `.env`, then restart `wlm-bot`. |
| `DONATION_CLAIM_HASH_SECRET` *(rotate with care)* | Generate >=32-char hex (`openssl rand -hex 32`) | **Hash-keyed data impact:** Changing this HMAC key invalidates pending 6-digit claim challenges and changes donor-email hashes; run Givebutter reconciliation and plan re-linking for affected records. |
| `PRIVACY_ARCHIVE_HASH_SECRET` *(rotate with care)* | Generate >=32-char hex (`openssl rand -hex 32`) | **Hash-keyed data impact:** Existing `dsr_compliance_archive` rows remain immutable under the old hash; new archive entries use the new key. Document the rotation date in your compliance log. |
