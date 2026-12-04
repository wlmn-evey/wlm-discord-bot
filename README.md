<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="dashboard/frontend/public/wlmn-logo-white.png" />
    <source media="(prefers-color-scheme: light)" srcset="dashboard/frontend/public/wlmn-logo-dark.png" />
    <img alt="Wanna Learn More Network" src="dashboard/frontend/public/wlmn-logo-dark.png" width="320" />
  </picture>
</p>

# WLM Network Discord Bot & Staff Dashboard

A single-binary Rust Discord bot and web staff dashboard for the **Wanna Learn More Network**, powered by `poise` / `serenity`, `axum`, `sqlx` (async PostgreSQL with Rustls TLS), and a React + Vite + Tailwind CSS v4 frontend.

## Features

- **Core & Help**: `/help` (categorized command browser), `/ping`, `/about`, `/serverinfo`, owner-only `/sync` and graceful `/shutdown`
- **Member Approval & Pronoun Policy**: Assigns the unapproved role on join, greets new members with persistent pronoun buttons (`she/her`, `he/him`, `they/them`, `Custom` modal), self-service `/pronouns`, permanent `/setup-waiting-room` panel, automatic approval on nickname update, and a safe hourly compliance loop (skipping bots, server owner, and higher roles)
- **Welcome Wagon**: Tracks non-bot server message activity, `/newmembers`, `/graduate`, daily graduation suggestions to a configured report channel, and one-click graduation from the staff dashboard
- **Moderation & Two-Tier Channel Safety Flags**:
  - Channel safety flags: member-usable `/yellow` (anonymous gentle reminder + `#flag-alerts` / `#mod-log` heads-up) and `/red` (anonymous urgent stop notice + moderator role pings + instant staff DMs) with anti-abuse safeguards; staff triage via `/flags`, `/resolve-flag`, `/reopen-flag`
  - Member moderation: `/warn`, `/warnings`, `/timeout`, `/kick`, `/ban`, `/note`, `/notes` — all hierarchy-checked and recorded in PostgreSQL audit logs + optional `mod_log_channel_id`
- **Levels & XP Engine**: Configurable Message, Voice (interval-based with anti-solo-farming minimum human check & AFK/exclusion skipping), and Reaction XP (blocking self-reactions), per-role XP multipliers (`0.1×–10.0×`, highest role wins), per-source UTC daily caps & admin daily award cap (HTTP `429` guardrail), quadratic leveling curve, optional level-up announcements & milestone role rewards, `/rank`, windowed `/leaderboard [all_time|7d|30d]` with zero-XP nudge, `/xp multipliers|ledger|settings`, append-only immutable `xp_ledger` with PostgreSQL mutation trigger & GDPR/retention integration, two-step guild-wide XP reset, and formula-safe CSV leaderboard export
- **Community Q&A**: Interactive Components V2 & Modals V2 `/qa` (`ask`, `browse`, `search`, `mine`) with anonymous-by-default attribution, member-selected & staff-editable tags, PostgreSQL GIN full-text search, permanent `/setup-qa-panel` Hub message, Discord staff-channel Approve/Reject alert cards, best-effort author moderation DMs, optional XP rewards, and 24h/48h/72h stale-question helper escalation
- **Suggestion Box**: Public voting board (`/suggest submit|browse|mine`, `/setup-suggestion-panel`) supporting both Text channels (with optional auto-created discussion threads) and Discord Forum channels (with auto-synced status tags), configurable moderator pre-approval (default ON), anonymous-by-default submissions (with staff accountability), live 👍/👎 voting buttons, public staff status updates (`Open`, `Under Review`, `Planned`, `Implemented`, `Declined`), best-effort author DMs, and a dedicated Staff Dashboard queue & settings view
- **Ask a Mod**: Private member-to-moderator question threads (`/ask-a-mod open|mine`, `/setup-ask-mod-panel`) that automatically spin up a locked-invite Discord private thread for the member and configured moderator roles, post optional staff alert cards, sync live thread messages (including edits, attachments, and soft-deletes) into the Staff Dashboard, and support moderator claiming, dashboard-to-Discord replies, private staff notes, and resolve/close/reopen thread lifecycle management
- **SAM Channel Health Appraisal**: Daily channel health scoring (topic, pins, naming convention, announcement permissions, and 14-day utilization) persisted natively in PostgreSQL with 180-day appraisal history, trend deltas, sortable dashboard view, CSV export, `/sam-report`, and `/sam-update`
- **Tomato Throwing Game**: `/claim`, `/daily` (22-hour cooldown), `/balance`, `/lootbox` (atomic coin deduction), `/inventory`, `/tomato` (interactive 8-second `Dodge!` button + Rotten/Golden effects), `/tomatostats`, `/give` (atomic coin transfers), `/tomatoleaderboard`, and persistent chat activity milestones
- **Goose Chaos Events**: Spontaneous guild-wide wild goose rampages triggered by Tomato/Basil/Caprese play (or staff Force Spawn), escalating collaborative chaos (`Normal` → `Energized` → `Rampage` → `Legendary`) via `/goose feed` or Spawn Alert buttons, dedicated Goose Watch thread broadcasts (persona webhook with automatic Components V2 fallback), 72-hour special ammo (`/goose use` — Splat Grenade, Golden Goose Tomato, Boomerang Tomato, Stealth Tomato, The Honkinator), end-of-rampage **Goose Gazette** crowning the *Nemesis* and *Champion Feeder*, Basil-Only splat shielding, full GDPR export/erasure/opt-out support, and a dedicated **Goose Events** staff dashboard page
- **Givebutter Donor Integration**: `/donate` slash command, signing-secret verified Givebutter webhook ingress (`POST /api/webhooks/givebutter`) with idempotency & auto-revocation on full refunds, hourly Givebutter API v1 reconciliation worker, privacy-first HMAC-hashed + masked donor emails (zero plaintext storage), OAuth-bound self-service 6-digit email claim portal (`/donate` via Resend API or webhook fallback), automatic Discord Supporter role grant/revoke, GDPR export/erasure/retention support, and an admin **Supporters & Donations** dashboard page (`/donations`)
- **Scheduled Announcements & Member Profiles / Birthdays**: PostgreSQL-backed scheduled channel announcements with 1-minute delivery loop, explicit mention policy controls, and visible permanent-failure handling (e.g. Discord error `10003`); private `/profile` Discord command (`view`, `edit` modal, `timezone`, `clear`) and self-service web editor (`/profile`); PII-hidden staff profile list with single-member detail view & Staff Dossier card; and a timezone-aware daily birthday announcement worker honoring GDPR `birthday_announcements` opt-outs and leap-year Feb 29 birthdays
- **Multi-Server & Community Networks**: Invite the bot to any number of Discord servers with full tenant isolation (every server has its own settings, channels, roles, XP, moderation logs, warnings, automod, SAM reports, Q&A, suggestions, and staff RBAC — optionally guarded by `ALLOWED_GUILD_IDS`). Bot Owners can also group sister servers into **Community Networks** via `/owner/networks` to opt-in share Tomato Game wallets/inventory, member privacy opt-outs/consents, and Givebutter Supporter perks across linked servers.
- **Authenticated Multi-Server Staff Dashboard**: Discord OAuth2 login with automatic server discovery (`/servers`), one-click bot invite links for manageable servers, a live Server Switcher (`/g/:guildId/*`), an editable per-server **Setup Wizard** (no `.env` edits needed to add servers), Bot Owner **Community Networks Console**, and multi-server member self-service portals (`/portal`, `/leaderboard`, `/privacy`, `/appeals`, `/donate`, `/profile`, `/privacy/request`, and `/legal/privacy` supporting `?guild_id=`)

---

## Prerequisites

- **Rust** 1.95+ (`rustup` / `cargo`)
- **PostgreSQL** 14+ (local server, Docker `postgres:17-alpine`, or a managed provider such as Neon/Supabase/RDS)
- **Node.js** 22+ & `npm` (for the React dashboard)
- A Discord application in the [Discord Developer Portal](https://discord.com/developers/applications) with:
  - **Bot** enabled and all three **Privileged Gateway Intents** turned ON:
    - `Presence Intent`
    - `Server Members Intent`
    - `Message Content Intent`
  - **OAuth2 Redirect URI** configured (e.g. `http://localhost:8080/api/auth/callback` for local dev) if using Discord OAuth2 staff login

---

## Local Development Setup

1. **Configure environment variables:**
   ```bash
   cp .env.example .env
   ```
   Fill in your `DISCORD_BOT_TOKEN`, `BOT_OWNER_IDS`, and Discord OAuth2 settings in `.env` (per-server channels, roles, and optional modules like Pronoun Approval and Welcome Wagon are configured right inside each server's Dashboard Setup Wizard; `PRIMARY_GUILD_ID` / `GUILD_ID` and `ALLOWED_GUILD_IDS` are optional).
   - For quick local testing on `127.0.0.1` without OAuth2 configured yet, you may temporarily set `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL=true` (**debug builds only** — disabled in `--release` builds, and ignored automatically if `API_BIND_ADDR` is not a loopback address).

2. **Start the Rust bot & Axum API server:**
   ```bash
   cargo run
   ```
   - PostgreSQL migrations in `migrations/` run automatically on startup.
   - If required `.env` keys are missing, the Discord client skips login while the Axum server stays online so the dashboard displays the `ConfigError` screen.
   - `GET /api/health` returns container/database liveness without exposing secrets.

3. **Start the React dashboard (development mode):**
   ```bash
   cd dashboard/frontend
   npm install
   npm run dev
   ```
   Open `http://localhost:5173`. Vite proxies `/api/*` requests to `http://127.0.0.1:8080`.

4. **Serve the built dashboard directly from Rust (single-server mode):**
   ```bash
   (cd dashboard/frontend && npm run build)
   STATIC_FRONTEND_DIR=dashboard/frontend/dist cargo run --release
   ```

---

## Docker Deployment

### Self-Hosted PostgreSQL 17 (Recommended Default)

```bash
cp .env.example .env
# Set POSTGRES_PASSWORD (e.g. `openssl rand -hex 32`) plus Discord & OAuth2 credentials
# Leave DATABASE_URL unset to connect automatically to the internal `postgres` service
docker compose up -d --build
```

`docker-compose.yml` runs a hardened `postgres:17-alpine` container (`scram-sha-256`, no public port, isolated on an air-gapped `db-internal` Docker network) alongside the minimal `debian:bookworm-slim` bot container. PostgreSQL data persists in the `wlm-pgdata` volume and runtime logs persist in `wlm-data`.

### Managed Cloud PostgreSQL (Neon / Supabase / RDS)

Set `DATABASE_URL=postgres://user:pass@host:5432/wlm_bot?sslmode=require` in `.env` (TLS is handled natively via Rustls; `POSTGRES_PASSWORD` can be left unset/empty when skipping the local `postgres` service) and run only the bot container:

```bash
docker compose up -d --no-deps --build wlm-bot
```

### One-Time Migration from Legacy SQLite (`bot.db`)

To migrate an existing SQLite database into PostgreSQL without losing member history, XP, warnings, notes, Tomato Game data, SAM history, or Q&A records (active dashboard `sessions` are intentionally skipped so staff sign in cleanly):

```bash
# Inside the deployed Docker container (after PostgreSQL is healthy):
docker compose exec wlm-bot /app/migrate_sqlite_to_pg /app/data/bot.db

# Or locally via Cargo:
DATABASE_URL=postgres://wlm:wlm@127.0.0.1:5432/wlm_bot \
  cargo run --bin migrate_sqlite_to_pg -- data/bot.db
```

The importer runs all PostgreSQL migrations first, copies every table in foreign-key order with `ON CONFLICT DO NOTHING` (safe to re-run), converts SQLite `0`/`1` flags to native PostgreSQL booleans, and resets every `BIGSERIAL` sequence.

---

## Testing & Quality Checks

```bash
# Point integration tests at a local PostgreSQL server (each test creates an isolated database)
export TEST_DATABASE_URL="postgres://wlm:wlm@127.0.0.1:5432/postgres"

# Rust formatting, lints, unit & integration tests
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test

# Frontend lint & production build
cd dashboard/frontend && npm run lint && npm run build
```
