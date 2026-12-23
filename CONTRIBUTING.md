# Contributing to WLM Network Discord Bot & Staff Dashboard

Thank you for contributing to the **Wanna Learn More Network** Discord bot and web console!

## Prerequisites

- **Rust 1.95+** (`rust-version = "1.95"`, Edition 2024 in [`Cargo.toml`](Cargo.toml)) with `rustfmt` and `clippy`:
  ```bash
  rustup toolchain install stable
  rustup component add rustfmt clippy
  ```
- **Node.js 22+** and `npm` (for [`dashboard/frontend/`](dashboard/frontend/README.md))
- **PostgreSQL 17** (CI runs `postgres:17-alpine`; PostgreSQL 14+ works locally for development)

---

## Local Development Setup

1. **Copy the environment template:**
   ```bash
   cp .env.example .env
   ```
   Configure `DATABASE_URL` (pointing to your local PostgreSQL database) and `DISCORD_BOT_TOKEN` (if testing Discord gateway features).

2. **Understand `--debug` vs `--release` authentication behavior:**
   - **Debug builds (`cargo run`)**: You may optionally set `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL=true` in `.env` while `API_BIND_ADDR=127.0.0.1:8080` to test the Staff Dashboard locally without setting up Discord OAuth2.
   - **Release builds (`cargo run --release`)**: `DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL` is **unconditionally disabled at compile time** (`cfg!(debug_assertions)` in [`src/config.rs`](src/config.rs)). Release builds always require Discord OAuth2 (`DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`, `DISCORD_REDIRECT_URI`).

3. **Run the backend and frontend:**
   ```bash
   # Terminal 1 — Rust Discord bot + Axum API (http://127.0.0.1:8080)
   cargo run

   # Terminal 2 — React + Vite dev server (http://localhost:5173, proxies /api/*)
   cd dashboard/frontend
   npm ci
   npm run dev
   ```
   To test the single-server SPA bundle locally, build the frontend first and set `STATIC_FRONTEND_DIR=dashboard/frontend/dist` (note that `cargo run --release` requires Discord OAuth2):
   ```bash
   (cd dashboard/frontend && npm run build)
   STATIC_FRONTEND_DIR=dashboard/frontend/dist cargo run
   ```

---

## Running Tests Locally

Integration tests create and drop isolated temporary PostgreSQL databases (`wlm_test_*`). Always point `TEST_DATABASE_URL` at a **local** PostgreSQL instance — never at a production or shared staging database:

```bash
# Example using local peer/role auth on macOS/Linux:
export TEST_DATABASE_URL="postgres://$(whoami)@127.0.0.1:5432/postgres"

# Or matching the CI Postgres container credentials:
export TEST_DATABASE_URL="postgres://wlm:wlm@127.0.0.1:5432/postgres"
```

### Full Pre-PR Verification Checklist

Run every check below before opening a Pull Request:

```bash
# 1. Rust formatting
cargo fmt --all -- --check

# 2. Rust lints (zero warnings allowed across dev and production feature sets)
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --no-default-features -- -D warnings

# 3. Rust unit + PostgreSQL integration tests
cargo test --locked
cargo test --locked --no-default-features --lib

# 4. Frontend unit/component tests, ESLint (--max-warnings=0), dependency audit, and production build
cd dashboard/frontend
npm test
npm run lint
npm audit --omit=dev --audit-level=high
npm run build
```

*(CI runs `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`, so commit any updated `Cargo.lock` whenever `Cargo.toml` changes.)*

---

## Database Migrations

- Run `bash scripts/migration-manifest.sh --next` from the project root to get the next unused four-digit prefix in the current checkout. Use `migrations/NNNN_descriptive_name.sql`. Recheck after rebasing. Leave historical gaps alone and never reuse a published number.
- Run `bash scripts/migration-manifest.sh` to validate the filenames and list each version with its SHA-384 checksum. CI rejects empty directories, duplicate prefixes, invalid filenames and symlinks. Run `bash scripts/test-deploy.sh` to exercise deployment failures against local fakes.
- For a locally built image, `bash scripts/check-image-migrations.sh IMAGE_TAG` runs the isolated PostgreSQL startup check used by CI. It compares the source manifest, packaged manifest and actual database ledger. This requires Docker and the PostgreSQL 17 Alpine image.
- Before release, inspect `git status --short --untracked-files=all`. Include intended migrations, new modules and tests in the commit. Compare the manifest from the working tree with one from a clean checkout of the proposed commit. Build and test both the bot and dashboard from that checkout.
- SQLx embeds the migrations via `sqlx::migrate!("./migrations")` in `src/db/mod.rs`. Startup validates the applied versions and checksums, then applies pending files. See [the deployment runbook](docs/DEPLOYMENT_RUNBOOK.md) for the backup and compatibility checks required on upgrades.
- **Rules for migrations:**
  - **Never modify an already-merged migration file** — `sqlx` verifies migration checksums and will refuse to start against existing databases if a historical migration changes.
  - Store timestamps as UTC RFC3339 `TEXT` strings (`YYYY-MM-DDTHH:MM:SSZ`) to match existing tables and API payloads.
  - Whenever you add a new persistent table:
    - Register it in `BACKUP_TABLES` (or `BACKUP_EXCLUDED_TABLES` if it stores live tokens/secrets) in [`src/db/mod.rs`](src/db/mod.rs).
    - Update GDPR export (`src/db/privacy/export.rs`), erasure (`src/db/privacy/erasure.rs`), and retention (`src/db/privacy/retention.rs`) if the table stores member personal data.
    - Scope per-server tables by `guild_id` (or `scope_key` for Community Network-shareable features).

---

## Discord Forms

Someone can take a long time over a form (a Discord modal), and the bot may restart meanwhile. A form opened through [`src/bot/forms/`](src/bot/forms/mod.rs) still works whenever it arrives. The top of that file lists the steps for adding one. Also:

- Check everything again when the form is sent: that the person may still do this, and that the member, channel or message is still there and belongs to this server. A form's ID comes from outside, like any other input. `ctx.live_member` and `ctx.find_place` ([`src/bot/lookup.rs`](src/bot/lookup.rs)) do the looking up.
- Return `Err` whenever something the person typed wasn't saved. They then get all of it back.
- Don't change how an existing form's ID is written, because people may have that form open during an update. If it needs to hold something new, keep reading the old version too.
- Add the form to [`tests/forms_never_lost.rs`](tests/forms_never_lost.rs), which sends each form to a bot that has only just started.

`clippy.toml` rejects the library functions that wait for a form in memory.

---

## Frontend & Accessibility Standards

Before modifying UI components or styles, read [`DESIGN.md`](DESIGN.md) and [`PRODUCT.md`](PRODUCT.md):

- Preserve the **WLMN Synthesis** token system (Warm Paper Light and Twilight Dark modes defined in [`DESIGN.md`](DESIGN.md)), avoiding pure `#000000` or `#ffffff` glare, keeping bright dark-mode CTA fills with dark lagoon ink (`--ink-on-accent`) for WCAG AAA contrast, and using `Recursive`, `Atkinson Hyperlegible Next`, and `Atkinson Hyperlegible Mono`.
- Keep staff headers eyebrow-free (clean `<h1>` + subtitle matching `ChannelsStudio.jsx`), mount Member/Public pages inside `<MemberAtlasShell>` (`1320px` flat shell), portal all modals/drawers to `document.body` via `ModalPortal`, and avoid em dashes (`—`) in UI copy.
- Ensure every animated element and loading spinner honors Calm Motion (`[data-motion="calm"]` and `<MotionConfig reducedMotion="always">`).
- Never rely on color alone for status cues; pair semantic tints with clear icons and literal text labels.
- Add Vitest + React Testing Library tests (`*.test.js` / `*.test.jsx`) for new shared hooks, API helpers, and interactive components.

---

## Pull Request Workflow

1. Create a descriptive branch from `main` (e.g. `feat/short-topic`, `fix/bug-description`, `docs/update-runbook`). Never commit directly to `main`.
2. Keep changes focused and well-tested; update [`README.md`](README.md), [`.env.example`](.env.example), or [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) when adding commands, environment variables, routes, or workers.
3. Open a Pull Request against `main` with a concise summary and the exact verification commands you ran.
4. Wait for all CI checks (Rust tests/clippy, Frontend tests/lint/build, and Docker build verification) to pass before merging.
5. For security-sensitive issues, follow [`SECURITY.md`](SECURITY.md) instead of opening a public issue or PR.
