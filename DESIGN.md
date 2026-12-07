---
name: Wanna Learn More Network Synthesis Console
description: High-velocity, autistic-friendly 2026 WLMN Synthesis multi-server Discord staff console and Printshop Atlas member portals with Recursive + Atkinson Hyperlegible typography, art-directed OKLCH bands, and View-Transition theme reveals.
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

# Design System: Wanna Learn More Network Synthesis Architecture

## 1. Overview

**Creative North Star: "WLMN Synthesis"**

The Wanna Learn More Network web app combines three high-velocity scrollytelling topologies under one calm, autistic-friendly typography and OKLCH color system:

1. **Kinetic Departure Board (Wide Staff Operations):** Visible `1px` architectural hairline grids (zero nested cards, zero drop-shadow mud) paired with a scroll-linked **Telescoping Telemetry Ribbon** (`TelescopingRibbon.jsx`) so vital server counters stay pinned while scrolling dense queues and tables.
2. **Field-Guide Observatory (Analytical Inspection):** A 60/40 split pairing an open rag-paper hairline channel ledger with a full-bleed drenched **Deep Lagoon Slate Sticky Observatory** (`ObservatoryStage.jsx`) that narrates whichever Discord category is in view or locks onto a clicked channel with its live historical trajectory.
3. **Living Printshop Atlas (Member Portals & Sign-In Landing):** A persistent **Chapter Spine** (`ChapterSpine.jsx`) paired with art-directed color territories (Deep Lagoon Slate for Standing & 14-Day XP Scrubber, Sunlit Apricot Paper for Tomato Game 2.0 & bespoke monochrome botanical pouch tokens, Botanical Sage Mist for Community Q&A & Privacy).

First-time visitors open into **Daylight Rag-Paper** (never sterile `#ffffff` glare), and a single click radiates a circular `document.startViewTransition()` wipe into **Twilight Dark Mode**. Every motion primitive honors the top-bar **Calm Motion** toggle and OS `prefers-reduced-motion` immediately via `<MotionConfig>`.

## 2. Colors: Calibrated OKLCH Neutrals & Art-Directed Bands

### Core Neutrals
* **Daylight Ground:** Warm unbleached rag-paper (`oklch(0.980 0.006 95)`), stone navigation rail (`oklch(0.964 0.006 96)`), hairline border (`oklch(0.890 0.008 108)`), and deep ink (`oklch(0.205 0.016 205)`).
* **Twilight Dark Ground:** Deep obsidian-lagoon (`oklch(0.160 0.013 208)`), stepped rail (`oklch(0.140 0.012 208)`), and chalk ink (`oklch(0.945 0.006 95)`).

### Art-Directed Band Territories
* **Deep Lagoon Slate (`--band-lagoon-*`):** `oklch(0.285 0.066 196)` in Daylight and `oklch(0.215 0.044 198)` in Twilight Dark with chalk ink (`>= 11:1` contrast) and seafoam data lines (`oklch(0.835 0.088 192)`). Used on Sticky Observatory panels, Member Standing & XP, and the Sign-In primary panel.
* **Sunlit Apricot Paper (`--band-apricot-*`):** `oklch(0.962 0.025 64)` in Daylight and Smoked Terracotta-Umber (`oklch(0.205 0.024 38)`) in Twilight Dark, accented with terracotta-crimson (`oklch(0.475 0.155 25)`). Used for Tomato Game 2.0 & Goose Arsenal.
* **Botanical Sage Mist (`--band-sage-*`):** `oklch(0.956 0.020 156)` in Daylight and Deep Pine-Slate (`oklch(0.195 0.022 162)`) in Twilight Dark. Used for Community Q&A and public Privacy/Trust bands.

### Semantic Status Accents
* **Botanical Sage (Success):** Online status, completed setup, ready graduations.
* **Saffron Ochre (Warning):** Open yellow flags, pending review, setup prompts.
* **Terracotta Crimson (Danger):** Red flags, locked channels, destructive confirmations.
* **Slate Sky (Info):** Active Ask a Mod threads and informational notices.

## 3. Typography

Zero reflex-reject fonts (`Plus Jakarta Sans`, `Inter`, `JetBrains Mono` removed). Every font earns its role:

* **Display (`Recursive` variable `wght` 500 to 900, `CASL` 0 to 1):** Linear precision (`font-display`, `CASL: 0`) on Staff Console headers and metrics; warm printshop personality (`font-atlas`, `CASL: 0.72`) on Member Hub, Games, and Sign-In Landing.
* **Body & Controls (`Atkinson Hyperlegible Next` variable 300 to 700):** `1rem` (16px) body floor with Braille Institute character distinction (`I/l/1`, `O/0`). Twilight Dark applies 3-axis optical compensation (`line-height: 1.62`, `letter-spacing: 0.012em`, `font-weight: 370`).
* **Telemetry, IDs & Commands (`Atkinson Hyperlegible Mono` variable 400 to 700):** Unified homoglyph-safe monospace with `tabular-nums` across scores, timestamps, and slash commands.

## 4. Core Synthesis Components

* **`TelescopingRibbon.jsx`:** Sticky `48px` staff telemetry ribbon with live status counters, chapter jumps, and a `2px` Lagoon Teal scroll-progress hairline.
* **`ObservatoryStage.jsx`:** Sticky Deep Lagoon diagnostic stage with Lagoon-variant `RadialHealthGauge`, live SVG trajectory sparkline, and actionable rubric checklist; collapses to a compact sticky summary bar below `lg`.
* **`ChapterSpine.jsx`:** Sticky left `WLMN / ATLAS` chapter index rail with continuous progress track; collapses to a sticky horizontal pill bar below `lg`.
* **`BotanicalPouchIcons.jsx`:** 7 bespoke monochrome woodcut/botanical inline SVG illustrations for the real Tomato Game 2.0 pouch items.
* **`useScrollSpy.js`:** Scroll-position chapter tracker supporting both `window` and `#main-content` containers with Calm Motion instant-scroll support.

## 5. Do's and Don'ts

### Do
* **Do** structure dense data with `1px` hairlines, open rag-paper ground, and committed color bands instead of nesting boxes inside boxes.
* **Do** mount Staff Console task views immediately with zero decorative entrance stagger delays.
* **Do** verify every animated transition collapses smoothly under `<MotionConfig reducedMotion="always">` and `[data-motion="calm"]`.
* **Do** pair semantic color tints with clear text labels and icons.

### Don't
* **Don't** use pure `#000000` or `#ffffff`, side-stripe accent borders (`border-left > 1px`), gradient text, neon glows, glassmorphism cards, or bounce/elastic springs.
* **Don't** repeat identical KPI card grids or decorative rounded icon boxes above every section heading.
* **Don't** use em dashes in UI copy.
