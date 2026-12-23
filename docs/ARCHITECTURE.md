# Architecture Guide

This document describes the runtime architecture, multi-server tenant model, authorization tiers, database evolution, background workers, and core security invariants of `wlm-discord-bot`.

---

## 1. Single-Binary Runtime Layout

`wlm-discord-bot` compiles into a single Rust binary (`Cargo.toml`: Rust **1.95+**, Edition 2024) running everything on one Tokio async runtime (`src/main.rs`):

```text
                        ┌──────────────────────────────────────────────┐
                        │        wlm-discord-bot (Tokio Runtime)       │
                        │                                              │
  Discord Gateway ◄────►│  Serenity + Poise Bot (src/bot/)             │
  (9 Gateway Intents)   │  • 84 slash commands + 6 context menus       │
                        │  • Components V2 / Modals V2 UI (a11y glyphs)│
                        │  • Discord workers start on the first Ready  │
                        │                      │                       │
                        │                Shared AppState               │
                        │       (PgPool, DashMap caches, Locks,        │
                        │        DiscordHandle, CancellationToken)     │
                        │                      │                       │
  Reverse Proxy   ◄────►│  Axum 0.8 HTTP Server (src/api/)             │
  (TLS / HTTPS)         │  • Tier 1: Public & Member Portal APIs       │
                        │  • Tier 2: Staff & Bot Owner APIs            │
                        │  • Tier 3: Givebutter Webhook Ingress        │
                        │  • Static Vite SPA (STATIC_FRONTEND_DIR)     │
                        └──────────────────────┬───────────────────────┘
                                               │ sqlx 0.9 (Rustls TLS)
                                               ▼
                                    PostgreSQL 17 Database
                                  (embedded SQLx migrations)
```

### Core Components

- **Startup & Degraded Mode (`src/main.rs`)**: Loads `.env` via `dotenvy`, builds `AppConfig`, initializes dual-sink `tracing` (stdout + 14-day daily rolling `bot.log` in `LOG_DIR`), opens the `sqlx` PostgreSQL pool (`DB_MAX_CONNECTIONS` defaults to 16 and is clamped to 4–40, `min_connections = 1`, `acquire_timeout = 10s`, `test_before_acquire = false`), runs embedded migrations (`sqlx::migrate!("./migrations")`), bootstraps the primary guild from legacy `.env` keys if applicable, and prunes stale sessions. If required config (such as `DISCORD_BOT_TOKEN`) is missing or invalid, the Discord client skips login while the Axum HTTP server stays online so staff can view `ConfigError` and `/api/health` remains reachable.
- **Bot Framework (`src/bot/mod.rs`)**: Uses `serenity` + `poise` with automatic exponential-backoff reconnect (5s up to 60s), global slash command registration (`all_commands()` = **84 slash commands + 6 context menus**) with guild-command deduplication, dry-run slash command diff preview (`src/bot/command_diff.rs`, `/sync dry_run:true`), non-color semantic state glyphs across Components V2 cards (`src/bot/ui/v2.rs`), and 9 gateway intents (`GUILDS`, `GUILD_MEMBERS`, `GUILD_MODERATION`, `GUILD_PRESENCES`, `GUILD_VOICE_STATES`, `GUILD_MESSAGES`, `GUILD_MESSAGE_REACTIONS`, `DIRECT_MESSAGES`, `MESSAGE_CONTENT`).
- **Discord Forms (`src/bot/forms/`)**: Someone can take a long time over a form (a Discord modal), and the bot may restart meanwhile, so nothing waits for a form in memory. What a form needs is written into its ID, for example `form:ban:<user>:<minutes>`. Discord sends the ID back with the answers, and `handle_form_interaction` takes it from there: it tells Discord that the form was accepted, checks what the sender may do now, runs the action and replies. If something couldn't be saved, the reply gives back everything the person typed. A form that Discord delivers twice is handled once, and one that arrives before the bot has finished starting waits for it. When the connection to Discord drops halfway, the bot looks up what happened instead of guessing (`src/bot/retry.rs`), and people and channels are looked up again in a way that keeps "gone" apart from "Discord didn't answer" (`src/bot/lookup.rs`). Lists and cards that are still on screen (`/newmembers`, `/warnings`, `/waitingroom` and others) register in `AppState::open_lists`, only so they can redraw when one of their forms is done. `clippy.toml` rejects the library functions that wait for a form.
- **Waiting Work (`src/waiting/`)**: One list of everything that is waiting for someone on the team, from open channel flags to locked channels. `GET /api/waiting` (`StaffAuth`) makes it for one person: only the kinds of work their team does, the most urgent first, with who can do each one (`you`, `a_moderator` or `another_moderator`) and who is already on it. An appeal is only up to `you` if you could also accept it, by the same rule as the decision itself (`check_may_accept_appeal`). A kind that couldn't be checked completely is in `incomplete`, with the reason: `connecting` while the bot is offline or Discord is still sending the member list, `not_set_up` when a role or channel it needs isn't set, and `failed` when something went wrong. That includes settings that can't be read (`AppState::try_guild_config`): they are never taken for "switched off" here. The home page only says that nothing is waiting when `incomplete` is empty too. Who counts as waiting to be let in is decided by `WaitingRule` (`src/bot/approval/waiting.rs`) for everything that lists or counts them: this list, `/waitingroom`, `/status`, the overview, and the Members and Welcome Wagon pages. In the same way, `load_welcome_queue` (`src/bot/welcome_wagon/queue.rs`) decides who is in the welcome queue, for this list and for the Welcome Wagon page, and `ResolvedGuildConfig::newcomer_role_id` whose role makes them a newcomer: nobody's while Welcome Wagon is switched off. People who are already in the queue stay in it then, so that a call for help from a check-in message, which has its own switch, is never hidden.
- **Penalties & Appeals (`src/bot/moderation/notices.rs`, `appeals.rs`)**: Every private message about a warning, timeout, kick or ban ends with the same part (`how_to_appeal`). Commands and the website send it as a `PenaltyNotice`, and automod adds it to its own message. It is a way to appeal that also works for someone who is timed out or banned and can't use the bot's commands: a button to that case on the website (`/appeals?guild_id=…&case=…`), or a line that says to contact the moderators if no public website is set (`AppConfig::website_page`). `AppealRow::result` decides how an appeal turned out (`AppealResult`), and every place that shows it uses the same words: "Accepted", "Partly accepted", "Turned down" or "Not decided in time". What became of the penalty on Discord is a separate fact (`PenaltyNow`), so nobody is told that a timeout or ban was lifted when it wasn't. `CasePenalty` first asks Discord whether someone has a timeout or a ban right now, and then uses the records only to tell whether it is this case's. Another one stays, even a timeout that was given in Discord itself and has no case. For each new appeal the team gets one card in the moderation log, whether it was sent on the website or with `/appeal`, and one reminder before it runs out. The list of appeals tells staff beforehand what they can't do about each one (`MayDecide`), by the same check as the decision itself (`check_may_accept_appeal`, `check_may_lift`). Moderators can accept appeals about each other's penalties, and about those of a moderator who has left. Only an admin can for an admin's penalty, and only an owner for an owner's. Voiding a case without an appeal is stricter (`check_may_void`): it takes a higher role than the moderator who gave the penalty.
- **HTTP Server & Embedded SPA (`src/api/mod.rs`)**: Serves all JSON/CSV API endpoints under `/api` and optionally serves the built React 19 + Vite 6 + Tailwind v4 SPA (`ServeDir` with `index.html` fallback) when `STATIC_FRONTEND_DIR` points to a built `dist/` directory. Outer security headers (`CSP`, `X-Frame-Options`, `nosniff`, `Referrer-Policy`, conditional `HSTS`) wrap both `/api/*` and SPA responses.

---

## 2. Multi-Guild Scoping & Community Networks

A single bot instance can serve any number of Discord servers (optionally constrained by fail-closed `ALLOWED_GUILD_IDS`).

### Per-Guild Isolation

Every server has isolated rows keyed by `guild_id` across guild settings, bot nickname, approval/onboarding, Welcome Wagon, XP & levels, warnings, moderation cases/appeals/temp-bans, custom automod rules, escalation tiers, raid mode, SAM appraisals, Q&A, suggestions, Ask a Mod threads, scheduled announcements, and member profiles.

In the HTTP API (`src/api/mod.rs`, `src/api/auth/extractors.rs`), guild context is resolved in strict priority order:

1. **Path prefix (`/api/guilds/{guild_id}/{rest}`)**: Intercepted by `guild_scope_rewrite_middleware` before route matching, validated as a Discord snowflake and against `ALLOWED_GUILD_IDS`, injected as `RequestedGuildId(gid)`, and rewritten to `/{rest}`.
2. **`X-WLM-Guild-Id` request header** (validated + allowlist-checked).
3. **`?guild_id=` query parameter** (primarily for member & public portal endpoints).
4. **Primary guild fallback** (`guilds.is_primary` -> `PRIMARY_GUILD_ID`/`GUILD_ID` -> first active guild).

### Community Networks (`guild:<id>` vs `net:<id>`)

Bot Owners can group sister servers into **Community Networks** (`community_networks` table, managed at `/owner/networks`, implemented in `src/db/networks.rs` and `src/db/guilds.rs`). Standalone guilds always scope shared-capable data under `guild:<guild_id>`. Linked guilds opt in to sharing via three independent booleans:

| Network Toggle | Isolated Scope Key | Shared Scope Key | Behavior When Enabled |
| -------------- | ------------------ | ---------------- | --------------------- |
| `share_tomato_economy` | `guild:<guild_id>` | `net:<network_id>` | Tomato Game wallets, stats, and inventory are shared across linked servers (with atomic merge/split helpers). |
| `share_privacy_preferences` | `guild:<guild_id>` | `net:<network_id>` | Member GDPR processing restrictions and consents apply across all servers in the network. |
| `share_givebutter_supporters` | Per-guild ledger | Primary/network ledger | Verified Givebutter donor status grants/revokes the Discord Supporter role across participating servers. |

When a member requests single-guild GDPR erasure (`PrivacyScope::Guild` in `src/db/privacy/erasure.rs`), shared `net:<id>` data is preserved while active peer servers remain in the network; network-wide or platform-wide erasure removes shared scopes too.

---

## 3. RBAC Tiers & Session Security

Authentication uses Discord OAuth2 (`identify guilds guilds.members.read`) backed by PostgreSQL sessions (`sessions`, `session_guild_access`, `session_guild_revocations`) and HMAC-signed `wlm_session` cookies (7-day TTL, `HttpOnly`, `SameSite=Lax`, `Secure` on HTTPS).

| Tier | Axum Extractor | Derived From (`src/api/auth/discord.rs`) | Access Scope |
| ---- | -------------- | ---------------------------------------- | ------------ |
| **Public** | *(none / `ResolvedGuild`)* | Unauthenticated | `/api/health`, `/api/status`, `/api/public/qa/*` reads, `/api/public/leaderboard/*`, `/api/public/privacy/policy`, `/api/public/privacy/request` |
| **Member** | `MemberAuth` | Discord OAuth2 (`mode=member` or staff session) | `/portal`, `/profile`, `/privacy`, `/appeals`, `/donate`, and authenticated `/api/public/qa/*` writes *(external backends can also use `PUBLIC_QA_API_KEY` + `X-WLM-User-Id`)* |
| **Welcome Wagon** | `WelcomeWagonAuth` / `StaffAuth` | `WELCOME_WAGON_ROLE_ID` in target guild (or Admin) | `/welcome-wagon`, graduation & Welcome Queue actions, plus read/shared staff views (`Overview`, `Members`, `Q&A`, `Suggestions`, `Community`, `Goose`, `SAM`, `Roles & Permissions`) |
| **Moderator** | `ModeratorAuth` | Discord `MODERATE_MEMBERS` permission or `FLAG_MODERATOR_ROLE_IDS` in target guild (or Admin) | `/moderation`, `/automod` (shadow/soft rules), `/ask-a-mod`, `/announcements`, member warnings/notes/timeouts/kicks/bans/appeals, and on `/welcome-wagon` reading the welcome queue and the waiting room and resolving calls for help |
| **Admin** | `AdminAuth` | Guild Owner, Discord `ADMINISTRATOR` or `MANAGE_GUILD` permission (or Bot Owner) | `/configuration` (Setup Wizard & Portable JSON Config Export/Import), `/rehearsal` (Rehearsal Mode & Quiet Observation Shadow Log), `/channels` (Channels & Categories Studio), `/roles-permissions` (Role Studio mutations & hierarchy), `/audit-log` (Unified Admin Audit Log + CSV export), `/privacy-admin`, `/donations`, flag abuse policy settings, automod `enforce` promotion, XP settings/resets, Ask-a-Mod SLA settings, guild session revocation, step-up challenge issuance |
| **Bot Owner** | `BotOwnerAuth` | Discord user ID in `BOT_OWNER_IDS` | `/owner/networks`, `/api/owner/*` (including `/api/owner/audit-log` and `GET /api/owner/commands/diff`), global command sync (`/sync [dry_run:true]`), `/shutdown`, cross-server sessions, logical JSON backups (`/api/owner/backup`, `/api/admin/backup`) |

Live guild capabilities are verified against Serenity's guild cache with bounded concurrent Discord REST fallback (`buffered(4)`) and durable per-guild revocation records (`session_guild_revocations`).

### Discord Studio Ceilings & Safety Guards

- **Role Studio (`/roles-permissions`, `src/api/routes/roles.rs`, `src/api/routes/roles_studio.rs`)**: `GET /api/roles/matrix` (accessible to `StaffAuth`) enriches live guild roles with cross-module bot-usage badges, 6-group permission summaries across all 52 Discord flags, and channel overwrite counts. Live role mutations (`create`, `edit`, `clone`, `delete`, `reorder`) require `AdminAuth` plus live Discord `MANAGE_ROLES` or `ADMINISTRATOR` (rejecting `MANAGE_GUILD`-only confused-deputy writes), enforce both bot and actor role-hierarchy and permission ceilings, require explicit confirmations for `ADMINISTRATOR` grants or in-use/bot-linked deletions, and append to `admin_audit_logs`.
- **Channels & Categories Studio (`/channels`, `src/api/routes/channels_studio.rs`)**: All read and write endpoints (`GET /api/channels/studio`, create/edit/clone/delete, batch position/category moves, parent permission sync, and previewed bulk actions) require `AdminAuth` so private channel topics and forum guidelines stay admin-scoped. Mutations additionally enforce live Discord `MANAGE_CHANNELS` (plus `MANAGE_ROLES` and permission-ceiling checks for permission sync/copy), block permission sync/copy on channels with active `/lock` snapshots, preserve existing forum tag IDs on edits, protect Community Rules/Updates channels from deletion, require step-up re-confirmation on deletion, and append to `admin_audit_logs`.
- **Step-Up Re-Confirmation (`src/db/step_up.rs`, `src/api/routes/step_up.rs`, `StepUpConfirmModal.jsx`)**: High-impact destructive mutations — GDPR DSR erasure execution (`confirm=true`), guild-wide session revocation for a user, Role Studio deletes and `ADMINISTRATOR` grants, and Channel Studio deletions — require a fresh single-use 256-bit CSPRNG token issued via `POST /api/admin/step-up/request` (rate-limited 15 / 5m, 5-minute TTL, persisted strictly as a SHA-256 hex digest, bound to `(guild_id, actor_user_id, action_type, target_id)`, and atomically consumed via `X-WLM-Step-Up-Token`, returning `428` when absent and `409` on invalid/expired/replayed tokens).
- **Existing-Server Onboarding, Rehearsal Mode & Portable Config (`src/api/routes/rehearsal.rs`, `src/api/routes/config/portability.rs`)**: Servers can onboard without disrupting existing members (`existing_server` mode with grandfathering cutoffs, interactive `/setup`, and unified searchable pickers), dry-run operations safely in **Rehearsal Mode** (Quiet Observation shadow log + 2,500-member client-side Interactive Sandbox), and back up or transfer sanitized guild settings via `wlm-guild-config-v1` export/preview/import (`GET /api/config/export`, `POST /api/config/import/preview`, `POST /api/config/import`) with zero secret/PII leakage and full role-ceiling / `SEC-02` / `QA-05` validation.

---

## 4. PostgreSQL Schema Evolution

The [migration directory](../migrations/) defines the schema. Run `bash scripts/migration-manifest.sh` to see the current versions and SHA-384 checksums. Docker builds package that manifest at `/app/migrations.sha384`. Startup uses `sqlx::migrate!("./migrations")` to validate applied migrations and run pending ones. A binary missing a version already applied to the database can fail before HTTP starts. The [deployment runbook](DEPLOYMENT_RUNBOOK.md) describes checks for both release and recovery images.

The following table groups changes by purpose.

| Migration(s) | Scope |
| ------------ | ----- |
| `0001` | Core PostgreSQL schema: `users`, `activity`, `graduation_queue`, `warnings`, `moderation_logs`, `member_notes`, `channel_locks`, `tomato_*`, `sam_*`, `guild_settings`, `sessions`, `qa_*` |
| `0002`–`0003` | Community Q&A Discord Forum channel integration & direct forum reply sync |
| `0004` | Suggestion Box (`suggestions`, `suggestion_votes`, `suggestion_settings`) and Ask a Mod private threads (`ask_mod_*`) |
| `0005` | Member OAuth sessions & Public Q&A API toggle |
| `0006` | GDPR Privacy Suite (`processing_restrictions`, `privacy_consents`, `data_subject_requests`, `dsr_compliance_archive`, `privacy_settings`) |
| `0007` | Moderation appeals, temporary bans, case voiding, internal case comments, and reason templates |
| `0008` | Custom Automod rules, advisory escalation ladder tiers, and Raid Mode state |
| `0009` | Goose Chaos Events (`goose_settings`, `goose_rampages`, `goose_actions`, `goose_arsenal`, `goose_activity`, `goose_rampage_webhooks`) |
| `0010` | Givebutter donations (`donation_settings`, `donation_records`, `donor_member_links`, `donation_webhook_events`, `donation_reconciliation_runs`, `donation_claim_challenges`, `donation_claim_audit_events`) |
| `0011`–`0013` | Security, privacy, session, moderation (temp-ban retry backoff, lock tokens), and community/games hardening |
| `0014` | Scheduled channel announcements (`scheduled_messages`), member profiles (`member_profiles`), and birthday settings/log |
| `0015` | XP System Upgrades: append-only `xp_ledger` with mutation-guard trigger, `xp_settings`, `xp_role_multipliers`, and `xp_guild_reset_tokens` |
| `0016` | Multi-guild foundation (`guilds`, `community_networks`, `session_guild_access`, `scope_key` partitioning) |
| `0017` | Audit hardening: XP reset ledger source, guild defaults, `session_guild_revocations`, atomic scheduled-message claims |
| `0018` | Per-guild bot nickname (`bot_nickname` in `guild_settings`) |
| `0019` | Onboarding & Welcome Wagon upgrades: self-assignable role groups/options, Onboarding Census categories/options/responses, Welcome Queue items, check-in DM settings/history |
| `0020` | Per-guild opt-in Public Web Leaderboard settings (`public_leaderboard_settings`) |
| `0021` | Wave 2 audit hardening: XP ledger GDPR redaction trigger update, GDPR/hot-path indexes, and index cleanup |
| `0022` | Safety Flag Advanced Abuse Controls: `warnings.resolution_outcome` + backfill/partial indexes, `safety_flag_settings`, `safety_flag_restrictions` (unique active-per-user index), and `safety_flag_abuse_events` |
| `0023` | Unified Admin Audit Log: append-only `admin_audit_logs` table, 8 filter/GDPR indexes, and `prevent_admin_audit_log_mutation()` immutability trigger |
| `0024`–`0029` | Audit remediation & parity hardening: audit-log GDPR summary redaction (`0024`), staff automod rule proposals (`0025`), hot-path/GDPR indexes (`0026`), expanded privacy consent scopes & withdrawn appeals (`0027`), persisted Tomato duel escrows & Goose recharge timestamps (`0028`), and onboarding/emoji/XP/announcement polish (`0029`) |
| `0030` | Existing-server onboarding mode (`onboarding_mode`, `existing_member_policy`, `approval_grandfathered_before`) |
| `0031` | Rehearsal Mode & Quiet Observation (`rehearsal_mode`, `rehearsal_shadow_events`, `rehearsal_staged_changes`) |
| `0032` | Step-Up Re-Confirmation tokens (`step_up_confirmation_tokens` storing SHA-256 digests with scoped single-use indexes; excluded from logical backups) |
| `0033` | Ask a Mod SLA breach reminders (`ask_mod_settings` SLA columns, `ask_mod_threads.sla_reminded_at`, and partial due-thread index) |
| `0034` | Rehearsal action claims, panel IDs and manual review of uncertain deliveries |
| `0035` | Ask a Mod reminder delivery state and retry timing |
| `0036` | Givebutter webhook ledger application tracking |
| `0037` | Census role ownership and removal retries |
| `0038` | Durable forum redaction, deleted transcript cleanup and reply receipts |
| `0039` | Pending onboarding backfill targets, worker leases and role delivery state |
| `0040` | Evidence for partial refunds alongside cumulative provider totals |
| `0041` | Session-bound erasure previews and durable Discord cleanup |
| `0042` | When staff were reminded of an appeal that is about to run out |

---

## 5. Background Workers & Graceful Shutdown

### Startup and gateway workers

`src/main.rs` starts daily database retention independently of Discord login. The first Discord `Ready` event starts the gateway workers in `src/bot/mod.rs`. A reconnect leaves the existing workers running.

- **Approval & Onboarding** includes `approval::spawn_onboarding_reconcile_task`, `approval::spawn_enforce_pronouns_task`, `approval::census::spawn_census_role_worker` and the onboarding backfill worker.
- **Welcome Wagon (4)**: `welcome_wagon::spawn_suggest_graduates_task`, `welcome_wagon::spawn_graduation_queue_task`, `welcome_wagon::spawn_checkin_dm_task`, `welcome_wagon::spawn_falling_off_task`
- **Moderation, Safety Flags & Automod (5)**: `moderation::spawn_auto_unlock_task`, `moderation::spawn_temp_ban_expiry_task`, `flag_abuse::spawn_flag_restriction_expiry_task` (`flag_restriction_expiry`, 60s auto-restore sweep), `moderation::spawn_appeal_timeout_task` (reminds staff once, 24 hours before an appeal runs out, and closes the ones nobody decided within 72 hours), `automod::spawn_raid_mode_expiry_task`
- **Ask a Mod (1)**: `ask_mod::spawn_ask_mod_sla_task` (60s unclaimed-thread SLA breach reminder sweep with Rehearsal Mode shadow logging)
- **Community Q&A (4)**: `qa::spawn_qa_xp_award_task`, `qa::spawn_qa_stale_escalation_task`, `qa::spawn_qa_counter_reconciliation_task`, `qa::spawn_qa_forum_reply_reconcile_task`
- **SAM Channel Health (1)**: `sam::spawn_daily_appraisal_task`
- **Privacy** uses `privacy::spawn_discord_cleanup_worker` for pending Discord work after erasure.
- **Tomato & Goose Games (3)**: `tomato_game::spawn_splatted_cleanup_task`, `goose::spawn_goose_rampage_task`, `goose::spawn_goose_arsenal_cleanup_task`
- **Givebutter Donations (1)**: `donations::spawn_donation_reconciliation_task`
- **Announcements & Birthdays (2)**: `announcements::spawn_scheduled_messages_task`, `announcements::spawn_birthday_announcements_task`
- **Levels & Voice XP (1)**: `levels::spawn_voice_xp_tick_task`

### Graceful Shutdown

A shared `tokio_util::sync::CancellationToken` (`state.shutdown`) coordinates shutdown across every subsystem (`src/main.rs`, `src/bot/mod.rs`):

1. Triggered by `SIGTERM`, `SIGINT` (`Ctrl+C`), or Bot Owner `/shutdown`.
2. Disconnects Discord gateway shards via `client.shard_manager.get_shutdown_trigger()`.
3. Stops accepting new HTTP requests and drains active Axum connections (`axum::serve(...).with_graceful_shutdown(...)`).
4. Exits background worker loops cleanly (`tokio::select!` on `shutdown.cancelled()`).
5. Waits up to 5 seconds for `bot_handle`, up to 5 seconds to save voice XP, and then up to 20 seconds for work that has already started, such as a form someone just sent (`bot::shutdown_runtime_gracefully`, `state.spawn_tracked`). Then it drops `_log_guard` to flush the non-blocking daily rolling log writer.
6. `docker-compose.yml` configures `stop_grace_period: 30s` on `wlm-bot` to allow clean shard disconnect and log flush.

---

## 6. Key Caches, Concurrency Controls & Security Invariants

- **Bounded Caches (`src/state.rs`)**:
  - `guild_config_cache`: `DashMap<u64, (Instant, Arc<ResolvedGuildConfig>)>` — 60s TTL, max **512** entries with TTL pruning + oldest-25% eviction, invalidated immediately on settings/network writes.
  - `member_not_found_cache`: 60s negative TTL, max **4,096** entries — prevents repeated sequential Discord REST `404` storms during multi-guild auth listing.
  - `recent_bot_nicknames`: 10s post-REST confirmation cache preventing UI flicker before `GUILD_MEMBER_UPDATE` arrives.
  - `public_qa_view_debounce`: per-instance debounce cache for public Q&A view increments.
  - Runtime cleanup hooks (`cleanup_guild_runtime_state`, `cleanup_guild_channel_runtime_state`) prune in-memory state when a guild disconnects or channels are deleted.
- **Bounded Rate-Limit Windows (`src/state.rs`)**: Amortized `O(1)` eviction across `oauth_rate_limits`, `webhook_rate_limits`, `public_dsr_rate_limits` (3/hr), `donation_claim_rate_limits`, `bot_nickname_rate_limits` (5/60s), `step_up_rate_limits` (15/5m), `automod_spam_windows` (max 8,192), and `invalid_webhook_signatures` (max 10,000/guild, preventing unauthenticated DB flooding).
- **Per-Guild & Global Serialization Locks (`src/state.rs`)**: Per-guild `Mutex` maps prevent overlapping sweeps in SAM (`sam_locks`), onboarding (`onboarding_reconcile_locks`), Q&A forum sync (`qa_forum_reconcile_locks`), voice XP (`voice_xp_locks`), Goose rampages (`goose_lifecycle_locks`), scheduled messages (`scheduled_messages_locks`), birthdays (`birthday_announce_locks`), Ask a Mod SLA reminders (`ask_mod_sla_locks`), flag abuse (`flag_abuse_locks`), and Splatted role creation (`splatted_role_locks`), alongside global `backup_lock` and `donation_reconcile_lock`.
- **Core Security Invariants**: See [`../SECURITY.md`](../SECURITY.md) for HTTPS/Givebutter transport security, two-tier CORS/CSRF boundaries, `ALLOWED_GUILD_IDS` fail-closed validation, `TRUSTED_PROXY_IPS` CIDR handling, compile-time `--release` auth-bypass removal, and GDPR data-hygiene guarantees.
