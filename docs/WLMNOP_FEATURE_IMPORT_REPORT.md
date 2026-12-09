# WLMNOP Feature Import Roadmap

**Prepared:** 2026-12-01  
**Source Compared:** `WLMNOP DISCORD BOT` (TypeScript/Node.js monorepo) vs. `wlm-discord-bot` (Rust single-binary + React/Vite staff dashboard)

This report catalogs every valuable capability from the previous **WLMNOP** platform imported into `wlm-discord-bot`, organized by priority. All roadmap items (**#1–#11**) — plus Ask a Mod SLA Breach Reminders — have now shipped.

---

## Status Summary

| # | Feature | Priority | Status |
| - | ------- | -------- | ------ |
| 1 | Public Member Q&A REST API (+ Discord Member OAuth) | Tier 1 — High Impact | **Shipped (PR #14)** |
| 2 | GDPR & Member Privacy Suite (`/privacy`, Export, Erasure, DSRs, Retention) | Tier 1 — High Impact | **Shipped (PR #15)** |
| 3 | Moderation Appeals, Temp Bans, Case Voiding (`/modundo`) & Templates | Tier 1 — High Impact | **Shipped (PR #17)** |
| 4 | Custom Automod Engine, Advisory Escalation Ladder & Raid Mode (`/raidmode`) | Tier 1 — High Impact | **Shipped (PR #18)** |
| 5 | Givebutter Donor Integration (`/donate` + Supporter Role Linking) | Tier 2 — High Value | **Shipped** |
| 6 | Goose Chaos Events (`/goose`) | Tier 2 — High Value | **Shipped (PR #19)** |
| 7 | Onboarding & Welcome Wagon Upgrades (`/roles`, Census, Queue Claiming, Check-Ins, Falling-Off) | Tier 2 — High Value | **Shipped (PR #37)** |
| 8 | Scheduled Announcements & Member Profiles / Birthdays | Tier 2 — High Value | **Shipped (PR #27)** |
| 9 | XP System Upgrades (Voice/Reaction XP, Multipliers, Daily Caps, Time Windows, Immutable Ledger) | Tier 3 — Targeted Polish | **Shipped** |
| 10 | Unified Member Self-Service Portal (`/portal`) & Public Leaderboards (`/leaderboard`) | Tier 3 — Targeted Polish | **Shipped (PR #38)** |
| 11 | Safety Flag Hardening & Dashboard Security/UX Polish (`Cmd+K`, Daily Flag Caps, Safety Flag Abuse Controls, Unified Admin Audit Log, Step-Up Re-Confirmation, Slash Command Diff Preview, Portable JSON Config Export/Import, Non-Color Discord Glyphs & WCAG 2.1 AA CI Guardrails) | Tier 3 — Targeted Polish | **Shipped** |

---

## Tier 1 — High Impact (Core Mission, Safety & Compliance)

### 1. Public Member Q&A REST API (Reusable Across Projects)
- **WLMNOP Reference:** `docs/specs/q-and-a.md`
- **What it adds:**
  - Unauthenticated public read-only JSON API (`/api/public/qa/meta`, `/categories`, `/tags`, `/questions`, `/questions/:id`) designed to be consumed directly by external websites and apps (such as `wlmn-site`) rather than a built-in web view inside the staff dashboard.
  - Strict privacy boundary: never exposes raw `author_id`, staff notes, or pending/rejected content; respects anonymous-by-default (`show_author_name`) and approved-only counts.
  - Authenticated member write/personal API (`/api/public/qa/my-questions`, `POST /questions`, `PUT /questions/:id`, `POST /questions/:id/answers`, `POST /questions/:id/accept/:answer_id`, `POST /votes`) supporting **both** Discord Member OAuth sessions and server-to-server `Authorization: Bearer <PUBLIC_QA_API_KEY>` + `X-WLM-User-Id` for trusted project backends, plus configurable `PUBLIC_API_ORIGINS` CORS support.
  - Staff toggle (`public_web_enabled`) and quick API reference card in the Staff Dashboard Q&A Settings tab.

### 2. GDPR & Member Privacy Suite
- **WLMNOP Reference:** `docs/specs/privacy.md`, `docs/specs/background-jobs.md`
- **What it adds:**
  - **`/privacy` Discord command:** `info` (multi-card accessible summary showing active opt-outs & consents), `opt-out` / `opt-in` (processing restrictions for `xp_tracking`, `game_participation`, `qa_participation`, `birthday_announcements`, `profile_analytics`), `consent` / `revoke-consent` / `view-consent`.
  - **Enforcement across bot & web:** Fail-closed checks honoring active restrictions in XP earning, Tomato Game (actor and target), and Q&A participation.
  - **Self-Service Web Privacy Settings (`/privacy`) & Privacy Policy (`/legal/privacy`):** Download all held personal data as JSON or CSV, manage opt-outs & consents, or execute self-service erasure.
  - **Atomic Right to Erasure (GDPR Art. 17):** Transactional delete/anonymize across all user tables (hard-delete personal state, redact Q&A text and anonymize authors, retain legal-exempt moderation records, revoke active sessions).
  - **Public No-Login DSR Form (`/privacy/request`) + Moderation DM Privacy Pointer:** Allows kicked/banned/non-member users to submit Access, Erasure, Rectification, Portability, Restriction, or Objection requests with plain-English labels (rate-limited & idempotent to prevent enumeration), plus a plain-English *"Your data rights"* link appended to ban/kick/timeout DMs.
  - **Staff DSR Queue (`/privacy-admin`) & Daily Retention Job:** Review DSRs, verify identity, export data, preview/execute platform-wide erasure, view immutable compliance archive (hashed user IDs), and run automated daily retention cleanup/anonymization.

### 3. Moderation Appeals, Temp Bans, Case Voiding & Templates
- **WLMNOP Reference:** `docs/specs/moderation.md`, `apps/bot-service/src/commands/handlers/{appeal,modundo}.command.ts`
- **What it adds:**
  - **Moderation Appeals (`/appeal submit|status`, Member Web `/appeals`, Staff Appeals Queue):**
    - Members can appeal warnings, timeouts, kicks, and bans (1 per case, rate-limited).
    - 72-hour review window with hourly auto-timeout job (auto-upholds with clear DM explaining recourse & privacy pointer).
    - **Conflict-of-interest lock:** original moderator cannot resolve their own appeal.
    - Outcomes: `upheld`, `reduced`, `overturned` (with optional automatic unban/untimeout reversal and DM notification).
  - **Temporary Bans + Auto-Expiry Worker:** Optional `duration` on `/ban` and dashboard ban dialog; background 1-minute job marks expired temp bans and calls Discord unban API (DB-first, handles 404 gracefully).
  - **Case Voiding (`/modundo` + Dashboard Void) & Case Comments:** Void any moderation case with required reason and optional automatic reversal of active Discord side effects (unban/untimeout) while preserving the audit trail; internal staff comment threads on individual cases.
  - **Moderation Reason Templates:** Guild-managed canned templates (`name`, `action`, `track`, `reason`, optional default `duration_minutes`) usable from the dashboard and Discord moderation flows.

### 4. Custom Automod Engine, Advisory Escalation Ladder & Raid Mode
- **WLMNOP Reference:** `docs/specs/moderation.md`, `packages/moderation/src/{automod-*,escalation*,raid-mode.ts}`
- **What it adds:**
  - **Custom Automod Engine:**
    - Five rule types: `keyword`, `regex` (bounded length & linear-time Rust `regex` engine — immune to catastrophic backtracking!), `spam_rate` (N messages in T seconds), `mention_limit` (max mentions per message), and `link_filter` (allowed/blocked domains).
    - **Bypass-resistant content normalization:** strips zero-width & bidi chars, applies NFKD/Unicode confusable folding, and collapses spaced-out letters (`b a d` → `bad`).
    - **Staged rollout tiers (`shadow` → `soft` → `enforce`)** with one-click promotion:
      - `shadow`: mod-log alert only (safe rule testing)
      - `soft`: delete message + informative DM naming the violated rule
      - `enforce`: delete message + apply rule action (`warn`, `timeout`, `kick`, `ban`) + informative DM quoting the actual action, duration, next escalation tier, and `/appeal` hint (with mod-log fallback if DMs are closed)
    - Per-rule channel and role exemptions.
  - **Advisory Escalation Ladder:**
    - Time-decaying weighted severity scores across two tracks: **Content** (90-day window: 100% 0–30d, 50% 30–90d) and **Conduct** (180-day window: 100% 0–30d, 50% 30–180d).
    - Configurable tiers (up to 10 per track, strictly increasing thresholds) that surface non-overriding recommendations to moderators when taking action.
  - **Raid Mode (`/raidmode on|off|status` + Dashboard Toggle):**
    - Timed emergency switch with configurable duration & automatic expiry, mod-channel notification, and automatic raid protections (e.g., heightened verification/join alert & optional auto-hold/slowmode).

---

## Tier 2 — High Value (Shipped — Community Engagement & Staff Operations)

### 5. Givebutter Donor Integration (`/donate` + Supporter Role Linking)
- **WLMNOP Reference:** `docs/specs/donations.md`
- **Shipped scope:**
  - `/donate` slash command pointing to the organization's Givebutter URL.
  - Givebutter webhook ingestion (constant-time check of the raw signing secret Givebutter sends in the `Signature` header + idempotency table) and hourly reconciliation job.
  - Privacy-first donor email storage: normalize + HMAC-SHA256 hash; display masked emails (`j***n@e***.com`) in dashboard; never persist plaintext donor emails.
  - Admin donor-link management (list/create/verify/revoke) that auto-grants/revokes the Discord Supporter role, PLUS the completed OAuth-bound 6-digit email claim flow (`/donate`) that WLMNOP left incomplete.

### 6. Goose Chaos Events (`/goose`)
- **WLMNOP Reference:** `docs/specs/games.md`
- **Shipped scope:**
  - Rare spontaneous guild event (configurable spawn chance on Tomato/Basil/Caprese play, or staff force-spawn/force-end from dashboard) with generated royal names (*"Sir Bartholomew the Magnificent"*).
  - Active 2–6 hours; `/goose feed` extends duration with diminishing returns and escalates chaos (`Normal` → `Energized` → `Rampage` → `Legendary`), rewarding collaboration with higher gift & XP blessing odds.
  - 72-hour special ammo drops (`Splat Grenade`, `Golden Goose Tomato`, `Boomerang Tomato`, `Stealth Tomato`, `The Honkinator`) integrated with Tomato Game 2.0.
  - End-of-rampage **Goose Gazette** posted to a configured channel crowning the *Nemesis* and *Champion Feeder*.

### 7. Onboarding & Welcome Wagon Upgrades
- **WLMNOP Reference:** `docs/specs/onboarding.md`, `docs/specs/welcome-queue.md`
- **Shipped scope:**
  - **`/roles` self-assignable role picker & `/setup-roles-panel`:** Guild-configurable single-select and multi-select Discord dropdown groups (interests, ping roles, etc.).
  - **Onboarding Census (`/census` & `/setup-census-panel`):** Optional post-approval dropdown categories mapping selections to Discord roles, manageable from the dashboard.
  - **Welcome Queue Claiming & Escalation:** Lets Welcome Wagon volunteers `claim`, `unclaim`, `mark engaged` (with undo toast + persistent revert button), `escalate`, and add queue notes so volunteers never double-welcome a member.
  - **Automated Check-In DMs & Falling-Off Detection:** Up to 3 spaced check-in DMs after approval, plus a daily job flagging approved members with 0 messages/XP after 7 days.

### 8. Scheduled Announcements & Member Profiles / Birthdays
- **WLMNOP Reference:** `docs/specs/scheduled-messages.md`, `docs/specs/profiles.md`, `docs/specs/background-jobs.md`
- **Shipped scope:**
  - **Scheduled Messages:** Dashboard composer to schedule future Discord channel posts, backed directly by PostgreSQL with a 1-minute delivery loop and visible permanent-failure status (e.g., deleted channel `10003`).
  - **Member Profiles (`/profile`) & Daily Birthday Announcements:** Optional bio, location, timezone, and month/day birthday (hidden in admin list views for PII protection), plus a daily guild-timezone-aware birthday post honoring privacy opt-outs.

---

## Tier 3 — Targeted Polish

### 9. XP System Upgrades *(Shipped)*
- **WLMNOP Reference:** `docs/specs/xp-and-leveling.md`
- **Shipped scope:** Voice XP (interval-based, minimum 2 human members in channel to prevent solo farming), Reaction XP (excluding self-reactions), per-role XP multipliers, per-source daily caps, 7-day/30-day/all-time leaderboard windows, zero-XP leaderboard nudge, and an append-only `xp_ledger` with admin daily award cap and two-step guild XP reset.

### 10. Unified Member Self-Service Portal (`/portal`) & Public Leaderboards (`/leaderboard`) *(Shipped)*
- **WLMNOP Reference:** `apps/web-service/src/routes/member-portal.routes.ts`, `public-leaderboard.routes.ts`
- **Shipped scope:** Single member hub combining own XP summary, Tomato Game 2.0 stats, Q&A submissions, moderation history/appeals, and privacy settings, plus privacy-safe public XP/Tomato leaderboards (stripping raw Discord user snowflakes and snowflake-bearing avatar URLs).

### 11. Safety Flag Hardening & Dashboard Security/UX Polish *(Shipped)*
- **WLMNOP Reference:** `packages/moderation/src/safety-alert.service.ts`, `docs/specs/dashboard.md`, `docs/specs/bot.md`
- **Shipped:**
  - **`Cmd+K` / `Ctrl+K` Command Palette (`QuickJumpModal.jsx`):** Keyboard-first quick jump across staff dashboard sections, servers, and tools (`dashboard/frontend/src/App.jsx`, `dashboard/frontend/src/components/QuickJumpModal.jsx`).
  - **Safety Flag Per-User Daily Caps (`src/bot/flag.rs`):** Rolling 24-hour per-member cap (guild-configurable via `safety_flag_settings`, default `5` per server; staff moderators exempt) alongside per-user/per-channel cooldowns.
  - **Safety Flag Advanced Abuse Controls (`migrations/0022`, `src/bot/flag_abuse.rs`, `src/api/routes/flag_abuse.rs`, `FlagAbuseTab.jsx`):** Anonymous channel velocity auto-escalation, repeat-pattern detection (burst, cross-channel spread, false-alarm tracking via structured `warnings.resolution_outcome`), manual (`/flag-restrict` & Moderation `Flag Controls` tab) and automatic temporary flag restrictions with 60s auto-restore expiry worker and `/ask-a-mod open` fallback, plus explicit degraded copy on `/red` cards when moderator alert delivery fails.
  - **Unified Admin Audit Log (`migrations/0023`, `src/db/admin_audit.rs`, `src/api/routes/audit_log.rs`, `AuditLog.jsx`):** Append-only, trigger-protected `admin_audit_logs` ledger covering config, roles, XP, privacy, donations, moderation, automod, onboarding, announcements, community, security, and Bot Owner actions across Discord and the dashboard, with Admin-only `/audit-log` search/detail inspection, GDPR-compliant anonymization/retention, and formula-safe CSV export.
  - **Step-Up Re-Confirmation (`migrations/0032`, `src/db/step_up.rs`, `src/api/routes/step_up.rs`, `StepUpConfirmModal.jsx`):** Generalized single-use, 5-minute SHA-256-hashed confirmation token flow (`POST /api/admin/step-up/request`, `X-WLM-Step-Up-Token`) bound to `(guild_id, actor_user_id, action_type, target_id)` with 15/5m rate limiting, atomic single-use consumption, GDPR export/erasure/retention support, backup exclusion, and enforcement on destructive dashboard mutations (GDPR DSR erasure execution, guild session revocation, Role Studio delete & `ADMINISTRATOR` grants, and Channel Studio deletion) alongside two-step guild XP resets.
  - **Slash Command Dry-Run Diff Preview (`src/bot/command_diff.rs`, `/sync dry_run:true`, `GET /api/owner/commands/diff`, `OwnerNetworks.jsx`):** Zero-write comparison of compiled Poise slash commands against Discord's live global registry across descriptions, permissions, and recursive options/choices, available both in Discord (`/sync dry_run:true`) and in the Bot Owner Console.
  - **Portable Guild JSON Config Export & Import (`src/api/routes/config/portability.rs`, `ConfigPortabilityCard.jsx`, `sandboxPortability.js`):** Versioned `wlm-guild-config-v1` export (`GET /api/config/export`), zero-write dry-run validation & diff preview (`POST /api/config/import/preview`), and atomic transactional apply (`POST /api/config/import`) with secret/PII exclusion, live guild Discord reference & role-ceiling checks, `SEC-02` automod `enforce`-tier authority checks, `QA-05` text-only host validation, Ask-a-Mod SLA portability, and Rehearsal Mode zero-Discord-write safety.
  - **Accessibility Guardrails (`src/bot/ui/v2.rs`, `tests/discord_card_a11y.rs`, `dashboard/frontend/src/test/a11y.test.jsx`, `.github/workflows/ci.yml`):** Non-color state glyphs + literal labels audited across all semantic-accent Discord Components V2 cards, deterministic OKLCH Light/Dark WCAG 2.1 AA/AAA token contrast verification, and automated `axe-core` WCAG 2.1 AA checks across public, member, and staff console views/modals wired into CI (`npm run test:a11y`).

---

## Intentionally Skipped / Superseded

- **Generic Support Tickets (`/admin/tickets`):** Superseded by `wlm-discord-bot`'s **Ask a Mod** private-thread workflow — and **Ask a Mod SLA Breach Reminders** (`migrations/0033`, `src/bot/ask_mod/sla.rs`, 60s background sweep with Rehearsal Mode shadow logging, optional role ping with scoped `allowed_mentions`, and non-color `⏰ Over SLA` badges) have now **shipped**.
- **Tomato Gardening (plant/grow/harvest):** Superseded by Tomato Game 2.0 (economy, shop, lootboxes, Basil cozy mode, Caprese combo, Duels, Splatted role).
- **Basic `/poll` Command:** Superseded by Discord's native built-in Polls (and WLMNOP's `/poll` lacked vote tallying).
- **Multi-Service Cloud Run + Redis Architecture:** Unnecessary complexity—everything above fits cleanly in `wlm-discord-bot`'s single-binary Rust + PostgreSQL + Tokio architecture.
