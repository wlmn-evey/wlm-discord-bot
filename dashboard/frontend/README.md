# WLMN Staff Console & Member Hub (Frontend)

React 19 + Vite 6 + Tailwind CSS v4 single-page application powering the **Wanna Learn More Network (WLMN)** multi-server **Staff Console** (`/g/:guildId/*`, `/servers`, `/owner/networks`) and unified **Member Hub** & Public Portals (`/portal`, `/leaderboard`, `/profile`, `/privacy`, `/appeals`, `/donate`, `/legal/privacy`, `/privacy/request`).

For visual tokens, locked-in layout decisions, and accessibility requirements, see [`../../DESIGN.md`](../../DESIGN.md) and [`../../PRODUCT.md`](../../PRODUCT.md).

---

## WLMN Synthesis Design System

The interface is built around **WLMN Synthesis**, designed to stay calm, scannable, and sensory-friendly for autistic and neurodivergent volunteers and community members:

- **Dual Themes (`PreferencesProvider.jsx`)**: Opens in **Light** (**Warm Paper Light**, `light`) by default and switches cleanly to **Dark** (**Twilight Dark Mode**, `dark`) or **Auto** (`system`) via `document.startViewTransition`, falling back to an instant swap when Calm Motion is active. Twilight Dark uses bright semantic CTA fills paired with dark lagoon ink (`--ink-on-accent`) for WCAG AAA contrast (Decision **3A**).
- **Consistent Layout Shells**: Staff Console views use eyebrow-free `<h1>` + plain subtitle headers (Decision **1C**) with flat `1px` hairline surfaces and sidebar groups chunked to 3 to 5 items. All 8 Member Hub and Public pages share the unified `1320px` flat `<MemberAtlasShell>` with a hairline `MemberPortalHeader` (Decision **2A**).
- **Calm Motion**: Respects OS `prefers-reduced-motion: reduce` automatically and exposes an on-demand **Calm Motion** toggle (`[data-motion="calm"]` + `<MotionConfig reducedMotion="always">`) across all `motion/react` animations, loading spinners, and CSS hover motion.
- **Spacing Density**: Toggle between `comfortable` (default, 44px-equivalent interactive targets) and `compact` (`[data-density="compact"]`, wired through CSS custom properties across ledgers, tables, and cards).
- **Typography**: `Recursive` (variable `wght` 500 to 900, `CASL` 0 to 1 for Staff Console and Member Hub headings), `Atkinson Hyperlegible Next` (body, forms, and tables), and `Atkinson Hyperlegible Mono` (commands, metrics, timestamps, and Discord IDs).
- **Copy Standard**: Plain user-outcome language with zero em dashes (`—`) in UI copy.

---

## Commands

Requires **Node.js 22+** and `npm`.

```bash
# Install dependencies (matches CI)
npm ci

# Start Vite dev server at http://localhost:5173
# Proxies /api/* requests to http://127.0.0.1:8080 (see vite.config.js)
npm run dev

# Run Vitest + React Testing Library unit/component tests
npm test

# Run ESLint across all JS/JSX files (zero warnings allowed)
npm run lint

# Check production dependencies for known vulnerabilities
npm audit --omit=dev --audit-level=high

# Build production bundle into ./dist (served by Axum via STATIC_FRONTEND_DIR)
npm run build

# Preview the production bundle locally
npm run preview
```

---

## Configuration (`VITE_API_BASE_URL`)

| Variable | Default | Purpose |
| -------- | ------- | ------- |
| `VITE_API_BASE_URL` | *(empty, same-origin)* | Optional API origin prefix read in [`src/api.js`](src/api.js) (e.g. `https://bot.wlmn.org`). Trailing slashes are stripped automatically. Leave unset when using the Vite dev proxy (`npm run dev`) or when Axum serves `dist/` directly via `STATIC_FRONTEND_DIR`. |

---

## Frontend Architecture

- **Route-Level Code Splitting (`src/App.jsx`)**: Every page view (**28 lazy page modules**), navigation shell (`Sidebar`, `Header`), `QuickJumpModal` (`Cmd+K` / `Ctrl+K`), `MemberDossierDrawer`, and `MySessionsModal` is loaded via `React.lazy` + `<Suspense>` with section-level `<ErrorBoundary>` isolation.
- **Viewport Modal Layering (`src/components/ModalPortal.jsx`)**: All modals, confirmation dialogs, and slide-over drawers portal to `document.body` with LIFO focus trapping (`useFocusTrap`) and Escape stack coordination (`modalStack.js`).
- **Manual Vendor Chunks (`vite.config.js`)**: Separates `react-vendor` (`react`, `react-dom`, `react-router-dom`), `motion-vendor` (`motion`), and `icons-vendor` (`@heroicons/react`) for long-term browser caching.
- **Multi-Guild API Client (`src/api.js`)**: `apiFetch` and `apiDownload` automatically attach `credentials: 'include'`, CSRF header `X-Requested-With: fetch`, and guild context (`/api/guilds/{guildId}/...` + `X-WLM-Guild-Id` for staff routes; `?guild_id=` for member/public portals), and normalize network and reverse-proxy HTML errors into clean `ApiError` messages.
- **Testing (`vitest` + `@testing-library/react` + `jsdom`)**: Configured in [`vite.config.js`](vite.config.js) with [`src/test/setup.js`](src/test/setup.js) (`@testing-library/jest-dom` matchers and `restoreMocks: true`). Test suites live alongside source files (`*.test.js` / `*.test.jsx`).
