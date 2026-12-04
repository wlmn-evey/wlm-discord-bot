---
name: Wanna Learn More Network Console
description: Calm, autistic-friendly multi-server Discord staff console and member self-service portals with Warm Light and Calm Dark themes.
colors:
  paper-canvas: "#f6f4ef"
  paper-rail: "#efece5"
  paper-card: "#fcfbf8"
  paper-inset: "#ebe7df"
  paper-border: "#d4cfc4"
  paper-ink: "#1b2325"
  paper-ink-muted: "#586366"
  charcoal-canvas: "#161b1d"
  charcoal-rail: "#121618"
  charcoal-card: "#1e2427"
  charcoal-inset: "#191f22"
  charcoal-border: "#333d42"
  charcoal-ink: "#eae7e1"
  charcoal-ink-muted: "#98948d"
  study-teal: "#1f6873"
  study-teal-hover: "#17555f"
  study-teal-dark: "#317f8b"
  study-teal-ink-dark: "#8ac7d0"
  sage-success: "#1e6246"
  ochre-warning: "#85550c"
  terracotta-danger: "#9c3029"
  slate-info: "#27547d"
typography:
  headline:
    fontFamily: "Atkinson Hyperlegible Next, Inter, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "1.5rem"
    fontWeight: 700
    lineHeight: 1.25
    letterSpacing: "-0.015em"
  title:
    fontFamily: "Atkinson Hyperlegible Next, Inter, -apple-system, BlinkMacSystemFont, Segoe UI, system-ui, sans-serif"
    fontSize: "1.0625rem"
    fontWeight: 600
    lineHeight: 1.35
    letterSpacing: "-0.01em"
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
  sm: "6px"
  md: "10px"
  lg: "14px"
  xl: "18px"
  full: "9999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "16px"
  lg: "24px"
  xl: "32px"
components:
  button-primary:
    backgroundColor: "{colors.study-teal}"
    textColor: "{colors.paper-card}"
    rounded: "{rounded.md}"
    padding: "9px 16px"
  button-primary-hover:
    backgroundColor: "{colors.study-teal-hover}"
  surface-card-light:
    backgroundColor: "{colors.paper-card}"
    textColor: "{colors.paper-ink}"
    rounded: "{rounded.lg}"
    padding: "20px"
  surface-card-dark:
    backgroundColor: "{colors.charcoal-card}"
    textColor: "{colors.charcoal-ink}"
    rounded: "{rounded.lg}"
    padding: "20px"
---

# Design System: Wanna Learn More Network Console

## 1. Overview

**Creative North Star: "The Quiet Study Hall"**

The Wanna Learn More Network Console feels like stepping into a calm, sunlit study hall or a warmly lit library desk at night. Surfaces are soft warm paper in Light Mode and restful muted charcoal in Dark Mode, never stark `#fff` or `#000`, so long moderation shifts and member check-ins remain comfortable for autistic and sensory-sensitive users. Navigation is organized into clear, collapsible sections of 3 to 5 items instead of a flat 16-link wall, and overview screens lead with what needs attention right now rather than repeating identical metric boxes.

Every movement has a clear job: drawers slide smoothly from the edge they belong to, active tabs glide gently to their new selection, accordions open without layout jumps, and toast notifications show a calm countdown bar so nothing disappears unexpectedly. Every animation decelerates smoothly on exponential ease-out curves (150 to 280ms, zero bounce) and simplifies immediately when OS `prefers-reduced-motion` or the built-in Calm Motion toggle is active.

**Key Characteristics:**
- **Restrained dual-theme palette:** Warm parchment neutrals in light mode and 3-step charcoal surfaces in dark mode, unified by one calm Deep Study Teal accent.
- **Built-in sensory controls:** Top-bar Warm Light / Calm Dark / System switcher, Calm Motion toggle, and Comfortable / Compact density switcher across both Staff Console and Member Portals.
- **On-demand help:** Contextual Page Guides stay quietly collapsed by default and glide open when requested.
- **Unambiguous typography:** Atkinson Hyperlegible Next for clear character differentiation (`I/l/1`, `O/0`), paired with tabular numerals for counts and tables.

## 2. Colors: The Quiet Study Hall Palette

A Restrained OKLCH color system built around tinted neutrals and a single Deep Study Teal accent, calibrated separately for Warm Paper Light Mode and Calm Charcoal Dark Mode so neither feels inverted or harsh.

### Primary
- **Study Teal** (`#1f6873` / `oklch(0.45 0.085 196)` in light; `#317f8b` / `oklch(0.54 0.085 196)` fill and `#8ac7d0` / `oklch(0.79 0.075 196)` ink in dark): Reserved strictly for primary actions, active navigation states, focus indicators, and key links (under 10% of surface visual weight).

### Semantic Accents
- **Botanical Sage (Success)** (`#1e6246` / `oklch(0.44 0.085 155)` light ink; `#7fd0a9` / `oklch(0.80 0.080 155)` dark ink): Online status, completed setup, ready graduations, saved confirmations.
- **Warm Ochre (Warning)** (`#85550c` / `oklch(0.48 0.105 78)` light ink; `#ecc070` / `oklch(0.82 0.095 80)` dark ink): Pending flags, needs-setup reminders, unsaved edits, owner-only controls.
- **Terracotta Crimson (Danger)** (`#9c3029` / `oklch(0.47 0.125 24)` light ink; `#ef968f` / `oklch(0.76 0.105 22)` dark ink): Red flags, destructive confirmations, connection errors.
- **Slate Sky (Info)** (`#27547d` / `oklch(0.45 0.080 232)` light ink; `#8ebfe8` / `oklch(0.79 0.075 232)` dark ink): Ask a Mod active threads, informational callouts.

### Neutral (Warm Paper Light)
- **Paper Canvas** (`#f6f4ef` / `oklch(0.968 0.008 85)`): Primary page backdrop.
- **Paper Rail** (`#efece5` / `oklch(0.946 0.010 85)`): Sidebar and secondary chrome rail.
- **Paper Card** (`#fcfbf8` / `oklch(0.988 0.005 85)`): Elevated content containers and dialogs.
- **Paper Inset** (`#ebe7df` / `oklch(0.935 0.009 85)`): Form inputs, nested wells, and subtle pills.
- **Paper Border** (`#d4cfc4` / `oklch(0.865 0.010 85)`): Structural 1px dividers.
- **Study Ink** (`#1b2325` / `oklch(0.22 0.012 196)`): Primary headings and body copy.
- **Muted Study Ink** (`#586366` / `oklch(0.49 0.010 196)`): Metadata, subtitles, and WCAG AA compliant placeholders.

### Neutral (Calm Charcoal Dark)
- **Charcoal Rail** (`#121618` / `oklch(0.155 0.010 205)`): Recessed navigation rail.
- **Charcoal Canvas** (`#161b1d` / `oklch(0.175 0.010 205)`): Primary page backdrop.
- **Charcoal Card** (`#1e2427` / `oklch(0.215 0.011 205)`): Elevated content containers (depth through lightness, not shadows).
- **Charcoal Border** (`#333d42` / `oklch(0.305 0.012 205)`): Crisp structural boundaries.
- **Warm Chalk Ink** (`#eae7e1` / `oklch(0.935 0.007 85)`): Primary text with reduced halation glare.
- **Muted Chalk Ink** (`#98948d` / `oklch(0.665 0.008 85)`): Secondary metadata and placeholders.

## 3. Typography

One cohesive humanist sans-serif family (**Atkinson Hyperlegible Next**, falling back cleanly to `Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif`) carries every interface role, paired with **JetBrains Mono** for Discord IDs, slash commands, and timestamps.

- **Fixed rem scale (1.2x product ratio):** `0.75rem` (captions/eyebrows), `0.8125rem` (dense labels/controls), `0.9375rem` (primary body), `1.0625rem` (section titles), `1.5rem` (page headlines).
- **Measure & optical comfort:** Long prose and guides cap at `65ch`; headings apply `text-wrap: balance`; counts, metrics, and data tables enforce `font-variant-numeric: tabular-nums`.
- **Dark mode optical compensation:** Slightly increased tracking (`0.01em`) and generous line-height (`1.55`) in dark mode keep light text crisp and legible without visual bloom.

## 4. Elevation

Depth stays quiet and structural so surfaces remain calm:
- **Light Mode:** Subtle hairline borders (`1px solid var(--border-subtle)`) paired with whisper-soft warm ambient shadows on floating popovers, dialogs, and drawers.
- **Dark Mode:** Three-step tonal lightness hierarchy (Rail `15.5%` -> Canvas `17.5%` -> Card `21.5%` -> Floating Popover `24.5%`) with subtle crisp borders and minimal shadow.
- **Z-index scale:** Sticky bars (`20`) -> Popovers & dropdowns (`40`) -> Slide-over drawers & mobile nav (`50`) -> Confirm dialogs & Quick Jump (`60`) -> Toast notifications (`70`).

## 5. Components

**Component Philosophy: Tactile, calm, and unmistakably predictable.**

- **Navigation Rail (`Sidebar`):** Collapsible 4-group structure (*Now*, *Safety & Support*, *Community*, *Server Admin*), each holding 3 to 5 items. Smooth grid-row accordion expansion (`220ms ease-out-quart`), active pill with clear contrast, inline Quick Jump trigger (`Cmd/Ctrl+K`), and an animated Server Switcher popover.
- **Top Orientation Bar (`Header`):** Breadcrumb showing current server and active section, clear online/offline pill with icon + text, compact **Comfort & Appearance** control (Theme switcher + Calm Motion + Spacing Density), and user session controls.
- **Triage-First Overview (`Dashboard`):** Opens with a **Needs Attention Now** strip highlighting actionable counts (open flags, pending suggestions, active Ask a Mod threads, graduations, incomplete setup) or a peaceful "All caught up" reassurance state, followed by a clean asymmetric community pulse and recent activity feed.
- **On-Demand Page Guide (`PageGuideLayout`):** Collapsed by default to prevent sensory overload; opens smoothly on click with copy-to-clipboard Discord slash commands and safety reminders.
- **Member Portal Shell (`MemberPortalShell`):** Shared top navigation across Profile, Privacy, Appeals, and Support portals with the same Theme and Calm Motion controls and readable single-column measure.
- **Interactive Controls & Motion:** Buttons give crisp tactile press feedback (`scale(0.985)` over `100ms`), drawers and modals transition with exponential deceleration (`cubic-bezier(0.22, 1, 0.36, 1)`), and toasts display a smooth shrinking progress bar that pauses on hover. All spatial motion collapses to subtle fades or instant switches under `data-motion="calm"` or `prefers-reduced-motion: reduce`.

## 6. Do's and Don'ts

### Do
- **Do** lead every screen with clear hierarchy: what needs action now, followed by reference details.
- **Do** respect both `data-theme` (`light`/`dark`) and `data-motion` (`full`/`calm`) tokens on every new component.
- **Do** use icons + text labels together for status indicators, badges, and navigation triggers.
- **Do** show skeleton placeholders during initial fetches instead of blank flashes or floating spinners.
- **Do** keep copy plain, literal, and free of em dashes or vague buzzwords.

### Don't
- **Don't** use pure `#000000` or `#ffffff` anywhere in surfaces or primary text.
- **Don't** add side-stripe accent borders (`border-left` / `border-right` > 1px), gradient text, decorative glassmorphism, or bounce/elastic animations.
- **Don't** dump more than 5 ungrouped items in a navigation section or repeat identical KPI cards without clear priority.
- **Don't** auto-open help rails, popups, or modals without explicit user intent.
