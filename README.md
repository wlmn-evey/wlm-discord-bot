<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="dashboard/frontend/public/wlmn-logo-white.png" />
    <source media="(prefers-color-scheme: light)" srcset="dashboard/frontend/public/wlmn-logo-dark.png" />
    <img alt="Wanna Learn More Network" src="dashboard/frontend/public/wlmn-logo-dark.png" width="320" />
  </picture>
</p>

# WLMN Discord Bot & Staff Console

A single-binary Rust Discord bot and web **Staff Console** / **Member Hub** for the **Wanna Learn More Network (WLMN)**, powered by `poise` / `serenity`, `axum`, `sqlx` (async PostgreSQL with Rustls TLS), and a React 19 + Vite 6 + Tailwind CSS v4 frontend (**WLMN Synthesis** design system).

Ships **84 slash commands**, **6 Discord context menus**, background workers, a multi-server **Staff Console** (with **Rehearsal Mode** & a 2,500-member **Interactive Sandbox**), and **6 unified Member Hub portals** (plus 2 public privacy pages).

---

## Features & Command Overview

- **Core, Help & Operations**: `/help` (permission-aware categorized command browser + autocomplete), `/ping`, `/about`, `/serverinfo`, `/setup` (interactive existing-server quick-setup wizard), staff `/status` (live bot health, permissions, channels, and queues), and Bot Owner `/sync [dry_run:true]` (with zero-write **Slash Command Diff Preview** in Discord and `/owner/networks`) & graceful `/shutdown` (with confirmation card)
- **Existing-Server Onboarding, Rehearsal Mode & Interactive Sandbox**:
  - Adopt the bot into established servers without disrupting existing members (`existing_server` mode with member grandfathering cutoffs, unified searchable channel/role pickers, and structured setup step explainers)
  - **Rehearsal Mode & Quiet Observation** (`/rehearsal`) simulates automatic onboarding checks and AutoMod policies, logs what would have fired, and previews staged channels and roles. Dashboard member removals, timeouts, warnings and direct role edits are paused. Slash commands and other staff tools can still act on Discord. Staff can also practice in a simulated 2,500-member server with 20 browsable sample members.
- **Onboarding, Approval, Pronouns & Self-Roles**:
  - Pronoun policy & waiting room: assigns the unapproved role on join, greets newcomers with persistent pronoun buttons (`she/her`, `he/him`, `they/them`, `she/they`, and `✨ Choose / Custom` modal), `/pronouns`, permanent `/setup-waiting-room` panel, `/waitingroom`, `/approve`, automatic approval on nickname update, and an hourly compliance sweep (skipping bots, server owner, and higher roles)
  - Self-assignable roles & Onboarding Census: `/roles` & `/setup-roles-panel` (guild-configurable single/multi-select role dropdown groups), `/census` & `/setup-census-panel` (post-approval dropdown categories mapping choices to Discord roles)
- **Welcome Wagon**: Tracks non-bot activity, `/newmembers` (interactive Welcome Queue claiming, engaging, and graduation), `/graduate`, `/ungraduate`, daily graduation suggestion reports, Welcome Queue claiming/undo/escalation/notes in the dashboard (`/welcome-wagon`), automated post-approval check-in DMs, and 7-day falling-off detection
- **Moderation, Safety Flags, Appeals, Locks & Dossier**:
  - Two-tier channel safety flags & abuse controls: anonymous `/yellow` (gentle reminder + `#flag-alerts` / `#mod-log` heads-up) and `/red` (urgent stop notice with degraded delivery notice when alert channels fail + moderator role pings + instant staff DMs) with configurable per-member 24h daily caps (`5/24h` default), cooldowns, anonymous channel velocity auto-escalation, repeat-pattern & false-alarm detection, and manual/automatic temporary restrictions with auto-restore via `/flag-restrict` (`impose|lift|status|list`) and the Moderation `Flag Controls` tab; staff triage via `/flags`, `/resolve-flag` (with structured outcome tracking), `/reopen-flag`
  - Member moderation & dossier: `/dossier` (full member profile with overview, warnings, notes, logs, and quick actions), `/warn`, `/warnings`, `/delwarn`, `/note`, `/notes`, `/delnote`, `/modlogs`, `/timeout`, `/untimeout`, `/kick`, `/ban` (permanent, softban, or temporary ban with auto-expiry worker), `/unban`, `/appeal` (`submit|status`), `/modundo` (case voiding with optional Discord reversal), and guild-managed moderation reason templates
  - Appeals: every private message about a warning, timeout, kick or ban links to the form for that case (`/appeals?case=…`), which also works for people who can't use commands or have left the server. If the dashboard has no public address, the message says to contact the moderators instead. The team gets one card per appeal, whether it came from Discord or the website, and a reminder 24 hours before the deadline. A moderator who wasn't involved has 72 hours to decide; after that the penalty stands. Moderators can accept appeals about each other's penalties, but not about one that an admin or the server owner gave. The Staff Console says beforehand what each person may decide, and afterwards what became of the penalty on Discord
  - Channel controls & roles: `/lock` (with optional auto-unlock timer), `/unlock`, `/locks`, `/slowmode`, `/purge` (filtered bulk delete with Confirm/Cancel card on high-impact purges), `/role` (`add|remove|hierarchy|move|organize`), and `/promote`
- **Custom Automod, Advisory Escalation Ladder & Raid Mode**:
  - `/raidmode` (`on|off|status`) timed emergency protection with optional public channel slowmode apply/restore and automatic expiry
  - Dashboard **Automod & Raid Shield** (`/automod`): 5 rule types (`keyword`, `regex`, `spam_rate`, `mention_limit`, `link_filter`), bypass-resistant NFKD/confusable normalization, staged `shadow` → `soft` → `enforce` rollout promotion with Admin + live Discord permission gates on `soft`/`enforce` rules, a **Staff Rule Proposals** workflow allowing Moderators and Welcome Wagon staff to suggest new rules or tier promotions into an Admin review queue, channel/role exemptions, and a 2-track time-decaying advisory **Escalation Ladder** (Content 90d / Conduct 180d)
- **Role Studio & Permissions Matrix**: Upgraded Staff Console workspace (`/roles-permissions`) with full live role inspection, bot-usage badges across bot modules, and Admin role management (create, edit across all 52 Discord permissions, clone with optional channel overwrite copying, delete with safety confirmations, and visual hierarchy reordering) alongside channel-by-role permission overwrite editing, role clash/conflict auditing, and per-member effective permission debugging
- **Channels & Categories Studio**: Admin Staff Console workspace (`/channels`) with a visual category & channel tree, batch position reordering and cross-category moves, type-aware settings editor (topics/guidelines, slowmode, NSFW, auto-archive, voice bitrate/limit/region, and ID-preserving forum tags), parent-category permission sync with active `/lock` protection, create/clone/delete workflows, previewed bulk actions, and direct deep-links into the Role Permissions Matrix
- **GDPR & Member Privacy Suite**:
  - `/privacy` (`info|opt-out|opt-in|consent|revoke-consent|view-consent`): `opt-out`, `opt-in`, `consent`, `revoke-consent`, and `view-consent` are server-scoped (`guild_only`), while `/privacy info` can also be invoked in DMs to surface links to the web Privacy Portal (`/privacy`) and Data Rights Form (`/privacy/request`); enforces real runtime controls across XP tracking, Tomato/Goose games, Q&A, birthday announcements, onboarding check-in DMs, community profiles (`profile_data`), and onboarding census answers (`census_data`) with 1:1 consent/restriction sync
  - Self-service web **Privacy Settings** (`/privacy`) for JSON/CSV personal data exports (excluding private staff notes), restriction/consent management, and atomic GDPR Art. 17 erasure (including audit log summary redaction, Ask-a-Mod thread archiving, Tomato Splatted role cleanup, and persisted duel escrow cleanup)
  - Public **Privacy Policy** (`/legal/privacy`), rate-limited **No-Login Data Rights Request Form** (`/privacy/request`, linked in moderation DMs), Admin **Privacy & Data Requests** console (`/privacy-admin`), HMAC-SHA256 immutable compliance archive, and decoupled daily retention cleanup (missing `PRIVACY_ARCHIVE_HASH_SECRET` only skips DSR archiving with an Admin setup banner while all non-DSR retention jobs continue running)
- **Levels & XP Engine**: Configurable Message, Voice (interval-based with anti-solo-farming minimum human check & AFK/exclusion skipping), and Reaction XP (blocking self-reactions), per-role XP multipliers (`0.1×–10.0×`), per-source UTC daily caps & admin daily award cap, quadratic leveling curve, optional level-up announcements & milestone role rewards, `/rank`, windowed `/leaderboard [all_time|7d|30d]`, `/xp` (`add|set|set-level|reset|exclude|settings|rewards|reward-add|reward-remove|multipliers|ledger`), append-only immutable `xp_ledger`, two-step guild-wide XP reset, and formula-safe CSV export
- **Community Q&A & Public Member Q&A REST API**:
  - Interactive Components V2 & Modals V2 `/qa` (`ask|browse|search|mine`) with anonymous-by-default attribution, member-selected & staff-editable tags, PostgreSQL GIN full-text search, `/setup-qa-panel`, Discord Forum channel sync, staff Approve/Reject cards, optional XP rewards, and 24h/48h/72h stale-question escalation
  - Reusable **Public Member Q&A REST API** (`/api/public/qa/*`): unauthenticated privacy-safe read endpoints (`/meta`, `/categories`, `/tags`, `/questions`, `/questions/{id}`) plus authenticated write endpoints (`/my-questions`, create/edit question, answer, accept, vote) supporting both Discord Member OAuth and server-to-server `Authorization: Bearer <PUBLIC_QA_API_KEY>` + `X-WLM-User-Id`
- **Suggestion Box**: Public voting board (`/suggest submit|browse|mine`, `/setup-suggestion-panel`) supporting Text channels (auto-created threads) and Discord Forum channels (auto-synced status tags), configurable pre-approval, anonymous-by-default submissions, live 👍/👎 buttons, public status updates (`Open`, `Under Review`, `Planned`, `Implemented`, `Declined`), and Staff Dashboard queue (`/suggestions`)
- **Ask a Mod**: Private member-to-moderator question threads (`/ask-a-mod open|mine`, `/setup-ask-mod-panel`) creating locked-invite Discord private threads, syncing live messages/edits/attachments/soft-deletes to the Staff Dashboard (`/ask-a-mod`), with claiming, dashboard-to-Discord replies, private staff notes, resolve/close/reopen lifecycle management, and configurable **SLA Breach Reminders** (60s sweep alerting staff when open inquiries stay unclaimed past threshold, with optional scoped role ping, Rehearsal Mode shadow logging, and non-color `⏰ Over SLA` badges)
- **SAM Channel Health Appraisal**: Daily channel health scoring persisted in PostgreSQL with 180-day appraisal history, trend deltas, sortable dashboard view (`/sam-reports`), CSV export, `/sam-report`, `/sam-update`, `/sam-channel`, `/sam-history`, `/sam-exclude` (`add|remove|list`), and `/sam-digest`
- **Tomato Game 2.0 & Goose Chaos Events**:
  - Tomato Game 2.0: `/claim`, `/daily` (22h cooldown + 7-day bonus box), `/balance`, `/lootbox`, `/tomato-shop`, `/inventory`, `/tomato` (interactive `Dodge!` button, Perfect Catches, Throw Backs, Rotten/Golden effects), `/basil` (cozy garnish & wiping off Splatted members), `/splatted`, `/caprese` (45-second co-op Kitchen Rush), `/tomato-duel` (High-Noon Quick-Draw wagers), `/tomato-optout` (Full / Basil-Only / Opted Out), `/tomato-info`, `/tomatostats`, `/give`, `/tomatoleaderboard`, and admin `/tomato-admin` (`give|coins|lootbox|splat`)
  - Goose Chaos Events: `/goose` (`status|feed|use|arsenal|me|history|info`), spontaneous guild rampages escalating `Normal` → `Energized` → `Rampage` → `Legendary`, dedicated Goose Watch broadcasts, 72-hour special ammo (`Splat Grenade`, `Golden Goose Tomato`, `Boomerang Tomato`, `Stealth Tomato`, `The Honkinator`), end-of-rampage **Goose Gazette**, and Staff Dashboard **Goose Events** (`/goose`)
- **Givebutter Donor Integration**: `/donate` slash command, signing-secret verified Givebutter webhook ingress (`POST /api/webhooks/givebutter`) with idempotency & refund auto-revocation, hourly Givebutter API v1 reconciliation worker, privacy-first HMAC-hashed + masked donor emails (zero plaintext storage), OAuth-bound 6-digit self-service email claim portal (`/donate`), automatic Discord Supporter role sync, and Admin **Supporters & Donations** console (`/donations`)
- **Scheduled Announcements & Member Profiles / Birthdays**: PostgreSQL-backed scheduled channel posts (1-minute delivery loop, mention policy controls, permanent failure reporting), `/profile` (`view|edit|timezone|clear`), self-service web editor (`/profile`), PII-hidden staff profile list (`/announcements`), and timezone-aware daily birthday announcements honoring GDPR opt-outs and leap-year Feb 29 birthdays
- **Discord Context Menus (6 total — 5 User + 1 Message)**:
  - *User context menus* (Right-click member -> **Apps**): `🍅 Toss Tomato`, `✨ Check Rank`, `📋 Staff Dossier`, `⚠️ Quick Warn`, `📝 Add Staff Note`
  - *Message context menu* (Right-click message -> **Apps**): `🚨 Warn & Log Message`
- **Multi-Server Console, Security Guardrails, Config Portability & Accessibility**:
  - A home page that lists what is waiting for the person who opens it, by their role: flags, private questions, appeals, calls for help from the welcome team, failed announcements, privacy requests with their 30-day deadline, the waiting room, newcomers and everything that needs approval. It says so, and why, when something couldn't be checked. Its links open the matching list, and a filter that someone picks there stays in the address, so it's still set after a reload
  - Discord OAuth2 login with automatic server discovery (`/servers`), live Server Switcher (`/g/:guildId/*`), `Cmd+K` / `Ctrl+K` Quick Jump palette, editable per-server **Setup & Settings** (`/configuration`), **Portable Guild JSON Config Export/Import** (`wlm-guild-config-v1` with zero-write dry-run diff preview and secret/PII scrubbing), **Step-Up Re-Confirmation** (single-use SHA-256 tokens guarding GDPR DSR erasure, user session revocation, Role Studio deletes/`ADMINISTRATOR` grants, and Channel Studio deletions), append-only searchable **Admin Audit Log** (`/audit-log` with category/action/actor/target filters, detail drawer, GDPR summary redaction on erasure, and formula-safe CSV export), and Bot Owner **Community Networks Console** (`/owner/networks`) with **Slash Command Sync Diff Preview** and opt-in cross-server sharing of Tomato economy, privacy preferences, and Givebutter Supporter perks
  - **Accessibility by Default**: Non-color state glyphs + literal labels across semantic Discord Components V2 cards (`tests/discord_card_a11y.rs`), deterministic OKLCH WCAG 2.1 AA/AAA Light/Dark contrast verification, and automated `axe-core` WCAG 2.1 AA checks in CI (`npm run test:a11y`)
  - Unified **Member Hub** & Public Portals (unified `1320px` flat WLMN Synthesis shell, all supporting `?guild_id=`): **My Hub** (`/portal`), **Public Leaderboards** (`/leaderboard`), **Community Profile** (`/profile`), **Privacy Settings** (`/privacy`), **Moderation Appeals** (`/appeals`), **Supporter Role Claim** (`/donate`), plus public **Privacy Policy** (`/legal/privacy`) and **No-Login Data Rights Request Form** (`/privacy/request`)

---

## Documentation

- [Architecture Guide](docs/ARCHITECTURE.md) — single-binary layout, multi-guild scoping & Community Networks, RBAC tiers, database migrations, background workers, and caches
- [Deployment Runbook](docs/DEPLOYMENT_RUNBOOK.md) — VPS & managed PostgreSQL deployment, log rotation, `pg_dump`/restore, `/api/health` checks, and rollback with [`scripts/deploy.example.sh`](scripts/deploy.example.sh)
- [Security Policy](SECURITY.md) — vulnerability disclosure, secret rotation checklist, HTTPS/Givebutter requirements, fail-closed allowlist, proxy CIDRs, and GDPR guarantees
- [Contributing Guide](CONTRIBUTING.md) — local setup, verification checklist, migration conventions, and PR workflow
- [Frontend README](dashboard/frontend/README.md) · [Design System (`DESIGN.md`)](DESIGN.md) · [Product Principles (`PRODUCT.md`)](PRODUCT.md)

---

## Prerequisites

- **Rust** 1.95+ (`rustup` / `cargo`, Edition 2024 — see [`Cargo.toml`](Cargo.toml))
- **PostgreSQL** 17 recommended (CI & Docker Compose use `postgres:17-alpine`; PostgreSQL 14+ or managed providers such as Neon/Supabase/RDS also work)
- **Node.js** 22+ & `npm` (for [`dashboard/frontend`](dashboard/frontend/README.md))
- A Discord application in the [Discord Developer Portal](https://discord.com/developers/applications) with:
  - **Bot** enabled and all three **Privileged Gateway Intents** turned ON:
    - `Presence Intent`
    - `Server Members Intent`
    - `Message Content Intent`
  - **OAuth2 Redirect URI** configured (e.g. `http://localhost:8080/api/auth/callback` for local dev) if using Discord OAuth2 sign-in

---

## Local Development Setup

1. **Configure environment variables:**
   ```bash
   cp .env.example .env
   ```
   Fill in `DISCORD_BOT_TOKEN`, `BOT_OWNER_IDS`, `DATABASE_URL`, and Discord OAuth2 settings in `.env` (per-server channels, roles, and optional modules like Pronoun Approval and Welcome Wagon are configured inside each server's **Setup & Settings** page; `PRIMARY_GUILD_ID` / `GUILD_ID` and `ALLOWED_GUILD_IDS` are optional).
   - **Local unauthenticated dev bypass (`DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL`):** For quick local testing on `127.0.0.1` without OAuth2 configured yet, you may temporarily set `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL=true`. **Important:** this flag is **unconditionally disabled in `--release` builds** (`cfg!(debug_assertions)` in [`src/config.rs`](src/config.rs)), ignored on non-loopback `API_BIND_ADDR` binds, and blocked behind proxies.

2. **Start the Rust bot & Axum API server (debug build):**
   ```bash
   cargo run
   ```
   - PostgreSQL migrations in `migrations/` run automatically on startup.
   - If required `.env` keys are missing, the Discord client skips login while the Axum server stays online so the dashboard displays the `ConfigError` screen.
   - `GET /api/health` returns `{"ok":true,"db":"ok","bot_logged_in":true|false}` without exposing secrets.

3. **Start the React dashboard (development mode):**
   ```bash
   cd dashboard/frontend
   npm ci
   npm run dev
   ```
   Open `http://localhost:5173`. Vite proxies `/api/*` requests to `http://127.0.0.1:8080`.

4. **Serve the built dashboard directly from Rust (single-server mode):**
   ```bash
   (cd dashboard/frontend && npm run build)
   STATIC_FRONTEND_DIR=dashboard/frontend/dist cargo run --release
   ```
   > **Note:** Because `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL` is compiled out in `--release` builds (`src/config.rs`), `cargo run --release` requires Discord OAuth2 (`DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`, `DISCORD_REDIRECT_URI`). To preview the built SPA locally without OAuth2 on `127.0.0.1`, omit `--release` (`STATIC_FRONTEND_DIR=dashboard/frontend/dist cargo run`).

---

## Docker Deployment

A push to `main` or a manual **CI & Deploy** run on `main` starts the production release after the Rust and dashboard checks pass. Pull requests run checks only. See the [production release procedure](docs/DEPLOYMENT_RUNBOOK.md#4-deploying-a-release-and-recovering-from-failure) for the GitHub Actions inputs, VPS script, recovery preflight and live health checks.

The commands below are for setting up a Compose host. First configure [runtime settings and database access](docs/DEPLOYMENT_RUNBOOK.md#1-deployment-topologies-docker-composeyml) through the host’s Infisical integration.

### Self-Hosted PostgreSQL 17 (Default Compose Stack)

```bash
# Supply POSTGRES_PASSWORD through the managed runtime. Leave DATABASE_URL unset.
docker compose up -d --build
```

`docker-compose.yml` runs a hardened `postgres:17-alpine` container (`scram-sha-256`, entrypoint check requiring `POSTGRES_PASSWORD`, no public port, isolated on an air-gapped `db-internal` network) alongside the minimal `debian:bookworm-slim` bot container (`stop_grace_period: 30s`, bounded `json-file` log rotation `20m × 5`). PostgreSQL data persists in `wlm-pgdata` and daily rolling application logs persist in `wlm-data`.

### Managed Cloud PostgreSQL (Neon / Supabase / RDS)

Supply `DATABASE_URL` through the managed runtime. Use TLS and leave `POSTGRES_PASSWORD` unset when starting only the bot.

```bash
docker compose up -d --no-deps --build wlm-bot
```

### One-Time Migration from Legacy SQLite (`bot.db`)

To migrate an existing SQLite database into PostgreSQL without losing member history, XP, warnings, notes, Tomato Game data, SAM history, or Q&A records (active dashboard `sessions` are intentionally skipped so staff sign in cleanly):

```bash
# Run locally via Cargo (the `sqlite-import` feature is enabled in default builds;
# production Docker images are built with `--no-default-features --bin wlm-discord-bot`
# and do not bundle SQLite or `migrate_sqlite_to_pg`):
DATABASE_URL="postgres://wlm:wlm@127.0.0.1:5432/wlm_bot" \
  cargo run --release --bin migrate_sqlite_to_pg -- data/bot.db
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

# Frontend unit/component tests (Vitest + Testing Library), WCAG a11y suite, ESLint, audit & production build
cd dashboard/frontend
npm test
npm run test:a11y
npm run lint
npm audit --omit=dev --audit-level=high
npm run build
```
