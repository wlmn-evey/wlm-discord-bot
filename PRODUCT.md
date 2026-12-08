# Product

## Register

product

## Users

Volunteer Discord staff (admins, moderators, Welcome Wagon hosts, and bot owners) and everyday community members across the **Wanna Learn More Network (WLMN)** and connected sister Discord servers. Staff use the **Staff Console** throughout the day and evening to triage member flags, welcome newcomers, review suggestions and Q&A, check channel health, manage roles and channels, and configure **Setup & Settings** (`/configuration`). Community members visit 6 unified **Member Hub** self-service pages (**My Hub** `/portal`, **Leaderboards** `/leaderboard`, **Profile** `/profile`, **Privacy** `/privacy`, **Appeals** `/appeals`, and **Supporter** `/donate`), plus the public **Privacy Policy** (`/legal/privacy`) and **No-Login Data Request** form (`/privacy/request`). Many staff and community members are autistic or sensory-sensitive and benefit strongly from low-glare surfaces, predictable layout structure, clear chunking, and gentle, purposeful movement.

## Product Purpose

Provide a calm, understandable, multi-server **Staff Console** and **Member Hub** built with the **WLMN Synthesis** design system. Success means a staff member can immediately see what needs attention right now without scanning a flat wall of ungrouped links or competing boxes, complete any task with clear visual continuity and safe confirmation, and adjust visual and motion comfort (**Light** / Warm Paper Light, **Dark** / Twilight Dark, **Auto**, **Calm Motion**, and **Comfortable / Compact** density) to suit their sensory environment.

## Brand Personality

Calm, clear, and gently engaging: quiet study-hall warmth paired with purposeful, reassuring motion. Literal, plain-language copy that says exactly what happens before you click, never corporate hype, internal database jargon, or cryptic Discord error strings.

## Anti-references

- No flat walls of ungrouped navigation links forcing visual hunting.
- No identical KPI card grids where urgent items and passive reference stats carry the same visual weight.
- No harsh dark-only glare, pure `#000`/`#fff` extremes, electric neon accents, or crowded gaming-dashboard clutter.
- No surprise auto-opening panels, jarring instant layout snaps, decorative bouncing/elastic animations, redundant `STAFF OPERATIONS / ...` header eyebrows, or vague copy.

## Design Principles

1. **Triage first, reference second:** Always separate what needs attention right now from passive background context so next steps are unmistakable.
2. **Respect working memory:** Chunk sidebar navigation, forms, and actions into clear groups of **3 to 5 items** each (splitting larger sections such as Server Admin into focused 3 to 4 item groups like Server Structure and Admin & Compliance) so no screen feels like a wall of choices.
3. **Sensory comfort is a core feature:** Offer **Light** (Warm Paper Light), **Dark** (Twilight Dark), and **Auto** themes, a built-in **Calm Motion** toggle (paired with OS reduced motion), collapsed-by-default guides, and **Comfortable / Compact** density controls across both the Staff Console and Member Hub.
4. **Motion explains state:** Use smooth, decelerating transitions (150 to 300ms, never bouncy) to show where drawers, panels, tabs, and feedback came from and went, making cause and effect effortless to follow.
5. **Predictable, honest patterns:** Keep button hierarchy, eyebrow-free staff headers, unified `1320px` member portal framing, status indicators, and plain-English copy consistent from screen to screen so once a user learns a pattern, it works everywhere.

## Accessibility & Inclusion

- Target WCAG AA minimum across all text, inputs, placeholders, and controls, aiming for AAA-leaning body and CTA contrast (`> 7:1` in Light and Dark modes, using bright dark-mode CTA fills with dark lagoon ink) without pure black/white halation glare.
- Never convey state through color alone; pair semantic tints with clear icons and literal text labels.
- Full keyboard accessibility with unmistakable focus rings (`:focus-visible`), logical tab order, portaled modal focus traps, Escape handling, and 44px-equivalent interactive comfort targets in Comfortable mode.
- Built-in Calm Motion mode honoring `prefers-reduced-motion: reduce` by default and toggleable on demand from any page.
