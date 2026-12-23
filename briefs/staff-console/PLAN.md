# New Staff Console: where the work stands

23 December 2026. The design is in `BRIEF.md`. Issue #108 tracks it.

## Decided by the owner

- Layout "Ask first": one search box, with the waiting jobs under it.
- Today's colours, fonts and components stay.
- Built out of sight, checked on the practice server, and then everyone changes over on one day that the owner names.
- Slash commands are grouped in a step of their own, after the console (#107).
- Fixes to today's console and bot don't wait for that day.
- The brief itself isn't confirmed yet. The owner has to see it, above all the lines marked (assumed), before anything is built.

## Steps, each its own pull request

| | What | Goes live when merged | State |
|---|---|---|---|
| A | One list of everything that waits for someone (#79, #83, #110) | Yes | #113, open |
| B | Forms are never lost (#78) | Yes | #109, open |
| C | Appeals people can use and understand (#80, #81, #82) | Yes | #121, open, builds on #113 |
| C2 | Moderators can accept each other's appeals (#111) | Yes | #122, open, builds on #121 |
| D | **Part 1 of the brief:** new frame, home page and search | No, switched off | next |
| E | **Part 2 of the brief:** inside pages, then the member pages | No, switched off | |
| F | Launch: switch it on, remove the old frame, reword the staff messages in Discord, update the guides | On the day | |
| G | Slash commands grouped, `/mod queue` from the list in A, and an announcement for the owner to post | On its own day | |

A, B and C are stacked: B first, then A, then C, then C2. Each needs its base changed to `main` once the one below it is merged. A push to `main` goes live.

## The switch

One constant in the website, off. The practice server shows the new layout at `/sandbox?layout=new`, remembered for that browser tab. Launch is a one-line pull request, and undoing it is a revert. It isn't a setting, so there is nothing for the team to find early.

## What Part 1 can build on

- `GET /api/waiting` (`src/waiting/`) and its answers on the practice server (`sandbox/sandboxWaiting.js`). Today's home page shows how to word most of it (`pages/Dashboard.jsx`).
- `hooks/useLinkedFilter.js`: a page keeps its filter in the address, so a button can lead to the right list.
- The frame to replace is in `App.jsx`: `Sidebar`, `Header`, `QuickJumpModal`.
- **Finding people:** `GET /api/members/directory` is for everyone on the team, but it matches anywhere in the name and sorts by name. The best match has to come first, and that has to be added on the server. `GET /api/members` is for moderators only.
- **A person's page:** `MemberDossierDrawer.jsx` opens for moderators only. Welcome hosts need a page too (Part 2).

## Problems to fix along the way

- With the new frame and home page: #88 (a failed load looks empty), #101 (numbers and dates that differ), #112 (says it's connected when it isn't), #114 (hosts aren't shown a newcomer's call for help).
- With the inside pages: #85, #86, #87, #89, #92, #102. On the moderation page the number tiles overlap at about 1200px wide.
- With the practice server: #106.

## Answered since

#111: moderators can accept appeals about each other's penalties, but not about one that an admin or the server owner gave. Voiding a case keeps the stricter rule.
