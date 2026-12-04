---
name: Wanna Learn More Network Console
description: Luminous, autistic-friendly 2026 Sunlit Atelier multi-server Discord staff console and member self-service portals with spring physics and View-Transition theme reveals.
colors:
  alabaster-canvas: "#fafaf7"
  alabaster-rail: "#f3f7f6"
  pearl-card: "#fefefd"
  mist-inset: "#eef3f3"
  gossamer-border: "#d9e2e3"
  atelier-ink: "#162024"
  atelier-ink-muted: "#58686e"
  twilight-canvas: "#12181b"
  twilight-rail: "#0e1316"
  twilight-card: "#192226"
  twilight-border: "#2d3a40"
  twilight-ink: "#efede7"
  lagoon-teal: "#0f7681"
  lagoon-teal-hover: "#0a616b"
  lagoon-teal-dark: "#2d8e99"
  lagoon-teal-ink-dark: "#7ad3dc"
  sunbeam-apricot: "#faf0db"
  sage-success: "#1c6b4b"
  ochre-warning: "#8e580a"
  terracotta-danger: "#a12f27"
  slate-info: "#255885"
typography:
  headline:
    fontFamily: "Plus Jakarta Sans, Atkinson Hyperlegible Next, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "1.75rem"
    fontWeight: 700
    lineHeight: 1.18
    letterSpacing: "-0.025em"
  title:
    fontFamily: "Plus Jakarta Sans, Atkinson Hyperlegible Next, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "1.0625rem"
    fontWeight: 700
    lineHeight: 1.3
    letterSpacing: "-0.015em"
  body:
    fontFamily: "Atkinson Hyperlegible Next, Inter, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "0.9375rem"
    fontWeight: 400
    lineHeight: 1.55
    letterSpacing: "0em"
  label:
    fontFamily: "Atkinson Hyperlegible Next, Inter, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 600
    lineHeight: 1.35
    letterSpacing: "0.01em"
  mono:
    fontFamily: "JetBrains Mono, ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace"
    fontSize: "0.8125rem"
    fontWeight: 500
    lineHeight: 1.45
rounded:
  sm: "8px"
  md: "12px"
  lg: "18px"
  xl: "22px"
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
    textColor: "{colors.pearl-card}"
    rounded: "{rounded.md}"
    padding: "10px 18px"
  button-primary-hover:
    backgroundColor: "{colors.lagoon-teal-hover}"
  surface-card-light:
    backgroundColor: "{colors.pearl-card}"
    textColor: "{colors.atelier-ink}"
    rounded: "{rounded.lg}"
    padding: "22px"
  surface-card-dark:
    backgroundColor: "{colors.twilight-card}"
    textColor: "{colors.twilight-ink}"
    rounded: "{rounded.lg}"
    padding: "22px"
---

# Design System: Wanna Learn More Network Console

## 1. Overview

**Creative North Star: "The Sunlit Atelier"**

The Wanna Learn More Network Console feels like stepping into a bright, sunlit architectural studio where every surface is airy alabaster and pearl, light moves softly across edges, and every control responds with calm physical poise. First-time visitors open directly into **Sunlit Daylight** (never harsh `#ffffff` glare, never heavy tan beige), and a single click radiates a circular View-Transition wipe into **Twilight Observatory** dark mode.

Kinetic choreography makes the interface clearer, never louder: Framer Motion (`motion`) damped springs glide active indicators seamlessly across sidebar groups and tabs (`layoutId`), an interactive WLMN connected-node molecular canvas breathes softly behind welcome surfaces, counts smoothly roll into place, and Channel Health draws as a luminous radial gauge. Every kinetic detail honors the top-bar **Calm Motion** switch and OS `prefers-reduced-motion` immediately via `<MotionConfig>`.

**Key Characteristics:**
- **Airy Sunlit Daylight default:** Luminous alabaster canvas, whisper-lifted pearl cards with diffused ambient shadows, Botanical Lagoon Teal primary, and delicate Morning Sunbeam atmospheric wash.
- **Spring-driven shared-element choreography:** `layoutId` gliding sidebar & tab pills, `AnimatePresence` dialogs/drawers/toasts, and staggered card cascades with damped zero-bounce physics.
- **Circular View-Transition theme reveal:** Native `document.startViewTransition()` iris wipe radiating from the clicked Light/Dark control.
- **WLMN molecular light art:** Lightweight pointer-reactive connected-node canvas inspired directly by the W-L-M-N brand mark on Sign-In, Overview header, and Member Portal hero bands.

## 2. Colors: The Sunlit Atelier Palette

A Restrained OKLCH dual-theme system pairing luminous alabaster daylight with deep twilight observatory surfaces, unified by a crisp Botanical Lagoon Teal accent and a whisper of Morning Sunbeam warmth.

### Primary
- **Lagoon Teal** (`#0f7681` / `oklch(0.485 0.112 192)` in daylight; `#2d8e99` / `oklch(0.56 0.105 192)` fill and `#7ad3dc` / `oklch(0.83 0.088 192)` ink in dark): Reserved for primary CTAs, gliding active indicators, radial gauges, and unmistakable focus rings.

### Semantic Accents
- **Botanical Sage (Success)** (`oklch(0.37 0.095 156)` light ink / `oklch(0.83 0.090 156)` dark ink): Online status, completed setup, ready graduations, drawn checkmark confirmations.
- **Morning Sunbeam / Ochre (Warning)** (`oklch(0.44 0.112 64)` light ink / `oklch(0.86 0.102 80)` dark ink): Open flags, setup prompts, owner network controls, gentle daylight wash.
- **Terracotta Crimson (Danger)** (`oklch(0.44 0.135 24)` light ink / `oklch(0.82 0.102 22)` dark ink): Red flags, destructive confirmations, connection errors.
- **Slate Sky (Info)** (`oklch(0.39 0.092 232)` light ink / `oklch(0.83 0.086 232)` dark ink): Active Ask a Mod threads, informational notices.

### Neutral (Sunlit Daylight)
- **Alabaster Canvas** (`#fafaf7` / `oklch(0.986 0.003 105)`): Airy daylight page backdrop.
- **Sunlit Mist Rail** (`#f3f7f6` / `oklch(0.974 0.005 186)`): Softly tinted navigation rail.
- **Pearl Card** (`#fefefd` / `oklch(0.997 0.002 105)`): Lifted content cards with soft ambient daylight shadow.
- **Frosted Mist Inset** (`#eef3f3` / `oklch(0.956 0.006 188)`): Inputs, subtle wells, and pill controls.
- **Gossamer Border** (`#d9e2e3` / `oklch(0.902 0.007 192)`): Hairline structural dividers.
- **Atelier Ink** (`#162024` / `oklch(0.205 0.016 205)`): Crisp primary text without pure `#000` harshness.

### Neutral (Twilight Observatory Dark)
- **Twilight Rail** (`#0e1316` / `oklch(0.140 0.012 208)`): Recessed navigation rail.
- **Twilight Canvas** (`#12181b` / `oklch(0.160 0.013 208)`): Deep obsidian-lagoon backdrop with soft skylight aura.
- **Twilight Card** (`#192226` / `oklch(0.205 0.014 206)`): Stepped elevation with whisper specular top rim (`inset 0 1px 0 oklch(1 0 0 / 0.055)`).
- **Chalk Ink** (`#efede7` / `oklch(0.945 0.006 95)`): Restful high-contrast reading text.

## 3. Typography

**Plus Jakarta Sans** (600–800) gives headlines, server titles, and primary figures crisp 2026 editorial poise, while **Atkinson Hyperlegible Next** carries every body sentence, label, form input, and table cell for unmistakable character clarity (`I/l/1`, `O/0`), paired with **JetBrains Mono** for slash commands and Discord IDs.

- **Fixed rem product scale:** `0.75rem` (eyebrows/captions), `0.8125rem` (controls/metadata), `0.9375rem` (body), `1.125rem` (section titles), `1.75rem` (display page titles).
- **Optical polish:** `text-wrap: balance` on headings, `tabular-nums` on every metric and table, `65ch` max prose measure, and dark-mode tracking compensation.

## 4. Elevation

- **Sunlit Daylight:** Whisper-soft multi-layered ambient shadows paired with gossamer borders and delicate pointer-following daylight sheen on interactive rows.
- **Twilight Observatory:** Stepped tonal lightness elevation plus a crisp `1px` specular top highlight (`--surface-rim`) so surfaces feel gently lit from above.
- **Z-index scale:** Sticky bars (`20`) -> Popovers (`40`) -> Drawers & Mobile Nav (`50`) -> Modals & Quick Jump (`60–65`) -> Toasts (`70`) -> View-Transition root reveal (`9999`).

## 5. Components

**Component Philosophy: Weightless, tactile, and physically continuous.**

- **MolecularField Canvas (`MolecularField.jsx`):** Lightweight 60fps connected-node ambient light art inspired by the W-L-M-N bubble mark, gently breathing and responding to pointer proximity; renders as a still constellation under Calm Motion.
- **Spring Navigation Rail (`Sidebar.jsx`):** 4 collapsible sections with shared-element `layoutId` gliding active pill, spring-animated Server Switcher popover, and Quick Jump trigger.
- **Top Bar & Comfort Controls (`Header.jsx`, `ComfortControls.jsx`):** Breadcrumbs, breathing online status dot, circular View-Transition Light/Dark button, and spring popover for Appearance, Calm Motion, and Spacing Density.
- **Living Overview (`Dashboard.jsx`):** Atmospheric MolecularField hero banner, pointer-sheen **Needs Attention Now** triage rows with staggered spring entry, `AnimatedNumber` counts, animated SVG `RadialHealthGauge`, and drawn checkmark "All caught up" reassurance state.
- **Unified Member Portals (`MemberPortalHeader.jsx`):** Shared luminous header band with gliding `layoutId` portal tabs across all 6 member portals — **My Hub** (`/portal`), **Leaderboards** (`/leaderboard`), **Profile** (`/profile`), **Privacy** (`/privacy`), **Appeals** (`/appeals`), and **Supporter** (`/donate`) — alongside quick links to the public **Privacy Policy** (`/legal/privacy`) and **No-Login Data Request** form (`/privacy/request`).

## 6. Do's and Don'ts

### Do
- **Do** use damped springs (`stiffness: 380–440, damping: 32–36`, zero bounce) and exponential curves for all state transitions.
- **Do** verify every animated component collapses smoothly under `<MotionConfig reducedMotion="always">` and `[data-motion="calm"]`.
- **Do** preserve high-legibility `Atkinson Hyperlegible Next` for all body copy, forms, and tables.
- **Do** use icons + text labels together for status indicators and controls.

### Don't
- **Don't** use pure `#000000` or `#ffffff`, side-stripe accent borders, gradient text, neon glows, or tacky bounce/elastic springs.
- **Don't** run heavy continuous animations inside dense tables or forms where staff are reading or editing.
- **Don't** auto-open Page Guides or interruptive modals without user intent.
