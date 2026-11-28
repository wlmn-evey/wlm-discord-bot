# WLM Network Discord Bot & Staff Dashboard

A single-binary Rust Discord bot and web staff dashboard for the **Wanna Learn More Network**, powered by `poise` / `serenity`, `axum`, `sqlx` (async SQLite), and a React + Vite + Tailwind CSS v4 frontend.

## Features

- **Core Utilities**: `/ping`, `/about`, `/serverinfo`, and owner-only graceful `/shutdown`
- **Member Approval & Pronoun Policy**: Assigns the unapproved role on join, greets new members with persistent pronoun buttons (`she/her`, `he/him`, `they/them`, `Custom` modal), approves automatically on nickname update, and runs a safe hourly compliance check (skipping bots, server owner, and higher roles)
- **Welcome Wagon**: Tracks non-bot server message activity, `/newmembers`, `/graduate`, daily graduation suggestions to a configured report channel, and one-click graduation from the staff dashboard
- **Two-Tier Channel Flagging**: `/yellow` (gentle de-escalation) and `/red` (urgent warning + instant staff DMs + SQLite audit log)
- **SAM Channel Health Appraisal**: Daily channel health scoring (topic, pins, naming convention, announcement permissions, 14-day utilization, and moderation flags) saved to SQLite for the dashboard, with optional async Google Sheets REST v4 sync and `/sam-update`
- **Tomato Throwing Game**: `/claim`, `/daily` (22-hour cooldown), `/balance`, `/lootbox` (atomic coin deduction), `/inventory`, `/tomato` (interactive 8-second `Dodge!` button + Rotten/Golden effects), `/tomatoleaderboard`, and persistent chat activity milestones
- **Authenticated Staff Dashboard**: Discord OAuth2 login verified against configured server staff roles (or Server Admin / Bot Owner), with Overview, Welcome Wagon, SAM Reports, and live Configuration views

---

## Prerequisites

- **Rust** 1.94+ (`rustup` / `cargo`)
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
   Fill in your `DISCORD_BOT_TOKEN`, `GUILD_ID`, role/channel IDs, and OAuth2 settings in `.env`.
   - For quick local testing on `127.0.0.1` without OAuth2 configured yet, you may temporarily set `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL=true` (ignored automatically if `API_BIND_ADDR` is not a loopback address).

2. **Start the Rust bot & Axum API server:**
   ```bash
   cargo run
   ```
   - SQLite migrations in `migrations/` run automatically on startup.
   - If required `.env` keys are missing, the Discord client skips login while the Axum server stays online so the dashboard displays the `ConfigError` screen.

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

## Optional: Google Sheets Sync for SAM

SAM reports are always persisted to SQLite and viewable in the dashboard's **SAM Reports** page. To also mirror reports to a Google Sheet:

1. Create a Google Cloud service account with the Google Sheets API enabled and download its JSON key to `data/gcp_service_account.json`.
2. Share your target Google Sheet with the service account's `client_email` (Editor permission).
3. Set `GSHEET_SPREADSHEET_ID` (from the sheet URL) and `GSHEET_WORKSHEET_NAME` in `.env` or via the dashboard's **Configuration** page.

---

## Docker Deployment

```bash
cp .env.example .env
# Edit .env with your production credentials and OAuth2 settings
docker compose up -d --build
```

The container builds both the React bundle and the Rust release binary into a minimal `debian:bookworm-slim` runtime image serving the dashboard and API on port `8080` while persisting `data/bot.db` and logs on the host `./data` volume.

---

## Testing & Quality Checks

```bash
# Rust formatting, lints, unit & integration tests
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test

# Frontend lint & production build
cd dashboard/frontend && npm run lint && npm run build
```
