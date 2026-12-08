---
name: Wanna Learn More Network Synthesis Console
description: Multi-server Discord staff console and member portals designed for clarity and sensory comfort, built with WLMN Synthesis OKLCH palettes, Recursive + Atkinson Hyperlegible typography, and Calm Motion support.
colors:
  rag-paper-canvas: "#f8f7f2"
  stone-rail: "#f1efe9"
  pearl-ledger: "#fdfcf9"
  hairline-border: "#d9dad3"
  atelier-ink: "#162024"
  atelier-ink-muted: "#58686e"
  twilight-canvas: "#12181b"
  twilight-rail: "#0e1316"
  twilight-card: "#192226"
  twilight-border: "#2d3a40"
  twilight-ink: "#efede7"
  lagoon-teal: "#0f7681"
  lagoon-teal-dark-cta: "#55c2c0"
  dark-cta-ink: "#091417"
  lagoon-band-light: "#153f46"
  lagoon-band-dark: "#13292e"
  apricot-band-light: "#fbf2e4"
  apricot-band-dark: "#261c17"
  sage-band-light: "#eef5f0"
  sage-band-dark: "#17231e"
  sage-success: "#1c6b4b"
  ochre-warning: "#8e580a"
  terracotta-danger: "#a12f27"
  slate-info: "#255885"
typography:
  display-staff:
    fontFamily: "Recursive, Atkinson Hyperlegible Next, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontVariationSettings: "'CASL' 0"
    fontSize: "2rem"
    fontWeight: 800
    lineHeight: 1.12
    letterSpacing: "-0.025em"
  display-atlas:
    fontFamily: "Recursive, Atkinson Hyperlegible Next, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontVariationSettings: "'CASL' 0.72"
    fontSize: "1.875rem"
    fontWeight: 800
    lineHeight: 1.15
    letterSpacing: "-0.02em"
  body:
    fontFamily: "Atkinson Hyperlegible Next, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "1rem"
    fontWeight: 400
    lineHeight: 1.56
    letterSpacing: "0em"
  label:
    fontFamily: "Atkinson Hyperlegible Next, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 600
    lineHeight: 1.35
    letterSpacing: "0.01em"
  mono:
    fontFamily: "Atkinson Hyperlegible Mono, ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
    fontSize: "0.8125rem"
    fontWeight: 500
    lineHeight: 1.45
rounded:
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "20px"
  full: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "16px"
  lg: "24px"
  xl: "32px"
components:
  button-primary:
    backgroundColor: "{colors.lagoon-teal}"
    textColor: "{colors.pearl-ledger}"
    rounded: "{rounded.md}"
    padding: "10px 18px"
  ledger-surface:
    backgroundColor: "{colors.pearl-ledger}"
    textColor: "{colors.atelier-ink}"
    borderColor: "{colors.hairline-border}"
  observatory-band:
    backgroundColor: "{colors.lagoon-band-light}"
    textColor: "{colors.rag-paper-canvas}"
---

# Design System: WLMN Synthesis

## 1. Overview

**WLMN Synthesis** unifies the Wanna Learn More Network (WLMN) Staff Console and Member Hub under one calm, sensory-friendly typography and OKLCH color system built around three practical layout patterns:

1. **Staff Operations Layout (Wide Staff Views):** Visible `1px` hairline borders on flat surfaces (avoiding nested boxed cards and heavy drop shadows) paired with a sticky summary bar (`TelescopingRibbon.jsx`) so live server counts and quick jumps stay accessible while scrolling queues and tables.
2. **Split Inspection Layout (Channel Health):** A 60/40 split pairing a flat hairline channel table with a sticky detail panel (`ObservatoryStage.jsx`) showing the active category summary or a **Pinned Channel** checklist and historical trend.
3. **Member Hub Layout (Member & Public Portals):** A unified `1320px` flat shell (`MemberAtlasShell.jsx`) with a hairline `MemberPortalHeader`, a sticky section index rail (`ChapterSpine.jsx`) on wide hub views, and distinct tinted surface bands for Level & XP, Tomato Game & Goose drops, and Q&A / Privacy.

First-time visitors open in **Light** (**Warm Paper Light**, avoiding sterile `#ffffff` glare) and can switch to **Dark** (**Twilight Dark Mode**) or **Auto** in Comfort Controls. Theme switches use `document.startViewTransition()` when available and fall back to an instant swap under **Calm Motion** or OS `prefers-reduced-motion`.

## 2. Locked-In Layout & Contrast Conventions

1. **Eyebrow-Free Staff Headers (Decision 1C):** Every staff console page uses a clean `<h1>` title and plain-language subtitle (matching `ChannelsStudio.jsx`). Do not add uppercase `STAFF OPERATIONS / ...` monospace eyebrows above staff headings.
2. **Unified `1320px` Flat Member Portal Shell (Decision 2A):** All 8 Member Hub and Public pages (`MemberPortal`, `PublicLeaderboard`, `MemberProfile`, `MemberAppeals`, `MemberDonateClaim`, `MemberPrivacySettings`, `PublicPrivacyPolicy`, `PublicPrivacyRequest`) render inside `<MemberAtlasShell>` on flat `bg-canvas` with a `max-w-[1320px]` hairline `MemberPortalHeader` so navigation width never snaps between tabs. Long-form reading and form pages center their inner body in a `max-w-4xl` column while grid pages use the full `1320px` width.
3. **Twilight Dark Mode High-Contrast CTAs (Decision 3A):** Dark mode uses bright semantic CTA fills paired with dark lagoon ink (`--ink-on-accent: oklch(0.14 0.014 208)`) so every action button clears WCAG AAA contrast (`> 7:1` / `> 9.5:1`):
   * Primary (`--accent`): `oklch(0.76 0.105 192)` (hover `oklch(0.82 0.102 192)`)
   * Warning (`--warning-fill`): `oklch(0.78 0.125 76)` (hover `oklch(0.83 0.120 76)`)
   * Success (`--success-fill`): `oklch(0.76 0.110 156)`
   * Danger (`--danger-fill`): `oklch(0.74 0.145 24)`
4. **Viewport-Level Modal Layering:** All dialogs, confirmation sheets, and slide-over drawers portal to `document.body` via `ModalPortal.jsx` with LIFO focus trapping (`useFocusTrap`) and Escape stack handling (`modalStack.js`) so fixed overlays are never clipped by scrolled containers.

## 3. Colors: Calibrated OKLCH Neutrals & Surface Bands

### Core Neutrals
* **Warm Paper Light:** Warm unbleached paper canvas (`oklch(0.980 0.006 95)`), stone navigation rail (`oklch(0.964 0.006 96)`), hairline border (`oklch(0.890 0.008 108)`), and deep ink (`oklch(0.205 0.016 205)`).
* **Twilight Dark Mode:** Deep slate-lagoon ground (`oklch(0.160 0.013 208)`), stepped rail (`oklch(0.140 0.012 208)`), card surface (`oklch(0.200 0.015 208)`), and soft chalk ink (`oklch(0.945 0.006 95)`).

### Section Surface Bands
* **Deep Lagoon Slate (`--band-lagoon-*`):** `oklch(0.285 0.066 196)` in Light and `oklch(0.215 0.044 198)` in Dark with chalk ink (`>= 11:1` contrast) and seafoam data accents (`oklch(0.835 0.088 192)`). Used for Channel Health detail panels, Member Standing & XP, and the Sign-In primary panel.
* **Warm Apricot (`--band-apricot-*`):** `oklch(0.962 0.025 64)` in Light and Smoked Terracotta-Umber (`oklch(0.205 0.024 38)`) in Dark, accented with terracotta-crimson (`oklch(0.475 0.155 25)`). Used for Tomato Game and Goose Arsenal sections.
* **Soft Sage (`--band-sage-*`):** `oklch(0.956 0.020 156)` in Light and Deep Pine-Slate (`oklch(0.195 0.022 162)`) in Dark. Used for Community Q&A and public Privacy bands.

### Semantic Status Accents
* **Botanical Sage (Success):** Online status, completed setup, ready graduations.
* **Saffron Ochre (Warning):** Open yellow flags, pending review, setup prompts.
* **Terracotta Crimson (Danger):** Red flags, locked channels, destructive confirmations.
* **Slate Sky (Info):** Active Ask a Mod threads and informational notices.

## 4. Typography

Font roles (replacing the earlier `Plus Jakarta Sans` and `JetBrains Mono` setup):

* **Display (`Recursive` variable `wght` 500 to 900, `CASL` 0 to 1):** Linear precision (`font-display`, `CASL: 0`) on Staff Console headers and metrics; warmer casual styling (`font-atlas`, `CASL: 0.72`) on Member Hub, Games, and Sign-In headings.
* **Body & Controls (`Atkinson Hyperlegible Next` variable 300 to 700):** `1rem` (16px) body floor with Braille Institute character distinction (`I/l/1`, `O/0`). Twilight Dark applies subtle optical compensation (`line-height: 1.62`, `letter-spacing: 0.012em`, `font-weight: 370`).
* **Numbers, IDs & Commands (`Atkinson Hyperlegible Mono` variable 400 to 700):** Homoglyph-safe monospace with `tabular-nums` across scores, timestamps, Discord IDs, and slash commands.

## 5. Core Synthesis Components

* **`MemberAtlasShell.jsx`:** Shared `1320px` flat shell and hairline header wrapper for all 8 Member Hub and Public pages.
* **`TelescopingRibbon.jsx`:** Sticky `48px` staff summary bar with live status counters, section jumps, and a `2px` Lagoon Teal scroll-progress hairline.
* **`ObservatoryStage.jsx`:** Sticky Channel Health detail panel with `RadialHealthGauge`, SVG trend sparkline, and actionable checklist; collapses to a compact sticky bar below `lg`. Uses **Selected Channel** / **Pinned Channel** wording (never **Locked Channel**, which is reserved strictly for moderation `/lock`).
* **`ChapterSpine.jsx`:** Sticky left section index rail with continuous progress track; collapses to a horizontal pill bar below `lg`.
* **`BotanicalPouchIcons.jsx`:** 7 monochrome inline SVG icons for Tomato Game bag items.
* **`ModalPortal.jsx`:** `document.body` portal primitive ensuring fixed modals, drawers, and bulk action bars stay anchored to the viewport.
* **`useScrollSpy.js`:** Scroll-position section tracker supporting both `window` and `#main-content` containers with Calm Motion instant-scroll support.

## 6. Do's and Don'ts

### Do
* **Do** structure dense data with `1px` hairlines, flat paper/slate surfaces, and clear section bands instead of nesting shadowed cards inside cards.
* **Do** mount Staff Console task views immediately with zero decorative entrance stagger delays.
* **Do** verify every animated transition and spinner stops or softens cleanly under `<MotionConfig reducedMotion="always">` and `[data-motion="calm"]`.
* **Do** pair semantic color tints with clear text labels and icons, and use plain user-facing language instead of raw database enums, SQL/crypto internals, or staff diagnostics.

### Don't
* **Don't** use pure `#000000` or `#ffffff`, side-stripe accent borders (`border-left > 1px`), gradient text, neon glows, glassmorphism cards, or bounce/elastic springs.
* **Don't** add `STAFF OPERATIONS / ...` eyebrows above staff headers or repeat identical KPI grids above every section.
* **Don't** use em dashes (`—`) in UI copy or member-facing bot notices. Use periods, colons, or parentheses instead.
