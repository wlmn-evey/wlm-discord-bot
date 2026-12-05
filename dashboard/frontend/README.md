# WLM Network Staff Console & Member Portals (Frontend)

React 19 + Vite 6 + Tailwind CSS v4 single-page application powering the **Wanna Learn More Network** multi-server Staff Console (`/g/:guildId/*`, `/servers`, `/owner/networks`) and unified Member Self-Service Portals (`/portal`, `/leaderboard`, `/profile`, `/privacy`, `/appeals`, `/donate`, `/legal/privacy`, `/privacy/request`).

For visual tokens, interaction principles, and accessibility requirements, see [`../../DESIGN.md`](../../DESIGN.md) and [`../../PRODUCT.md`](../../PRODUCT.md).

---

## Sunlit Atelier Design System

The interface is built around **The Sunlit Atelier**, designed to stay calm, scannable, and sensory-friendly for neurodivergent and autistic volunteers and community members:

- **Dual Themes (`PreferencesProvider.jsx`)**: Opens in **Sunlit Daylight** (`light`) by default and switches cleanly to **Twilight Observatory** (`dark`) or `system` via a circular View-Transition wipe (`document.startViewTransition`), falling back to an instant swap when Calm Motion is active.
- **Calm Motion**: Respects OS `prefers-reduced-motion: reduce` automatically and exposes an on-demand **Calm Motion** toggle (`[data-motion="calm"]` + `<MotionConfig reducedMotion="always">`) across all `motion/react` animations and the ambient `MolecularField` canvas.
- **Spacing Density**: Toggle between `comfortable` (default, 44px-equivalent interactive targets) and `compact` (`[data-density="compact"]`).
- **Typography**: `Plus Jakarta Sans` (display/headings), `Atkinson Hyperlegible Next` (body/forms/tables), and `JetBrains Mono` (commands and Discord snowflakes).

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

# Run ESLint across all JS/JSX files
npm run lint

# Build production bundle into ./dist (served by Axum via STATIC_FRONTEND_DIR)
npm run build

# Preview the production bundle locally
npm run preview
```

---

## Configuration (`VITE_API_BASE_URL`)

| Variable | Default | Purpose |
| -------- | ------- | ------- |
| `VITE_API_BASE_URL` | *(empty — same-origin)* | Optional API origin prefix read in [`src/api.js`](src/api.js) (e.g. `https://bot.wlmn.org`). Trailing slashes are stripped automatically. Leave unset when using the Vite dev proxy (`npm run dev`) or when Axum serves `dist/` directly via `STATIC_FRONTEND_DIR`. |

---

## Frontend Architecture

- **Route-Level Code Splitting (`src/App.jsx`)**: Every page view (26 lazy page modules), navigation shell (`Sidebar`, `Header`), `QuickJumpModal` (`Cmd+K` / `Ctrl+K`), `MemberDossierDrawer`, and `MySessionsModal` is loaded via `React.lazy` + `<Suspense>` with section-level `<ErrorBoundary>` isolation.
- **Manual Vendor Chunks (`vite.config.js`)**: Separates `react-vendor` (`react`, `react-dom`, `react-router-dom`), `motion-vendor` (`motion`), and `icons-vendor` (`@heroicons/react`) for long-term browser caching.
- **Multi-Guild API Client (`src/api.js`)**: `apiFetch` and `apiDownload` automatically attach `credentials: 'include'`, CSRF header `X-Requested-With: fetch`, and guild context (`/api/guilds/{guildId}/...` + `X-WLM-Guild-Id` for staff routes; `?guild_id=` for member/public portals), and translate reverse-proxy HTML errors into clean `ApiError` messages.
- **Testing (`vitest` + `@testing-library/react` + `jsdom`)**: Configured in [`vite.config.js`](vite.config.js) with [`src/test/setup.js`](src/test/setup.js) (`@testing-library/jest-dom` matchers and `restoreMocks: true`). Test suites live alongside source files (`*.test.js` / `*.test.jsx`).
