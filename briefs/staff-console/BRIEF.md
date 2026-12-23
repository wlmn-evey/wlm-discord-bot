# Staff Console, "Ask first" layout: brief v2 (draft, 22 December 2026)

Lines marked **(assumed)** were not in the pictures the owner chose from. They are the best guess so far and are what the owner should check first on the practice server.

## What it is

A new front door for the Staff Console. It opens on one question, "What do you need?", with a search box and the few jobs waiting for you. It should feel like asking a calm colleague who knows where everything is.

It fixes the two things that slow the team down: finding the right place, and too much on screen. Moderators and welcome hosts come first. Admin work may take one more click.

## Where it lives

- The existing React app in `dashboard/frontend`. No new libraries.
- Computer (1440 wide), small laptop (1024), phone (390). Light and dark, comfortable and compact, calm motion on and off.
- It replaces the frame only: `Sidebar`, `Header`, `QuickJumpModal` and the `Dashboard` page. The pages inside keep working as they are.

## References

All are drawings made for this project with invented people. Free to use.

| File | Take | Ignore |
|---|---|---|
| `refs/01-home-computer.png` | **The target.** Layout, words, spacing, one button per row | |
| `refs/02-search.png` | **The target.** Results in groups, first one selected, actions for the best match | The command hints at the right (see Constraints) |
| `refs/03-home-phone.png` | **The target** for phones and for welcome hosts | |
| `refs/04-home-dark.png` | The same screen in dark | |
| `refs/05-one-job.png` | Part 2: how one job is told, as a short story with its actions | The frame around it, and the "1 of 4" steps |
| `refs/06-one-person.png` | Part 2: what belongs on a person's page, and in what order | The frame around it |
| `refs/07-member-page.png` | Part 2: the calmer member hub | |
| `refs/08-discord-flag.png`, `refs/09-discord-queue.png` | Later: how staff messages in Discord should read | |

## Style

- **Today's look stays.** Same colours, type and components (`DESIGN.md`, with decisions 1C, 2A and 3A). What changes is what is on screen and how people get to it.
- One question at a time. One main button per row, named for what it does ("Answer Casey", never "View").
- Flat, with hairlines. The search box is the only raised thing on the page.
- Facts are written as sentences ("Waiting 40 minutes"), not as numbers in boxes.

## Part 1: what to build

### The bar (every page)
Left: the server's initials or picture and its name; opens the list of servers. Right: "All places" and the person's name. Under the name: display settings, sessions, sign out and, for admins, the admin pages.
- On every page except the home page, the search box also sits in the bar **(assumed)**.
- "All places" shows a number when jobs are waiting and you are not on the home page **(assumed)**.

### Home
1. "What do you need, {first word of display name}?"
2. The search box. Placeholder: "Type a person, a place or a job".
3. "Try …": up to three examples built from things that are true right now (a person who is waiting, a channel that is locked), so a click always finds something. With nothing to build from, use the names of places. **(assumed)**
4. "Waiting for you": the first three jobs, then "Show 1 more and 3 that can wait".

The jobs come from `GET /api/waiting`, which is built (`src/waiting/mod.rs`; today's home page already uses it, `src/pages/Dashboard.jsx`). The browser never works out what is waiting, or who may do it. It only words it:

| Kind | Line 1 | Line 2 | Button |
|---|---|---|---|
| `flag` | Yellow flag in #craft-chat | Jordan asked the chat to slow down 12 minutes ago (red: "to stop") | Open the flag |
| `ask_mod` | Casey asked the mods a question | Waiting 40 minutes | Answer Casey |
| `appeal` | Devon appealed a timeout | Decide by 9:40 pm, or the timeout stands | Read the appeal |
| `waiting_room` | Rowan is waiting to be let in | Joined 2 hours ago | Let Rowan in |
| `welcome_help` | Alex asked for help with Quinn | Waiting since this morning | See what Alex wrote |
| `newcomer` | Priya, she/her | Let in 9 days ago, 58 messages. Nobody has welcomed Priya yet. | I'll welcome Priya |
| `graduation` | Priya is ready to graduate | 58 messages since joining | Look at Priya's progress |
| `question`, `answer` | A question is waiting to be checked | Morgan asked it 3 hours ago | Check the question |
| `suggestion` | Morgan suggested "A craft swap" | 2 days ago | Read the suggestion |
| `privacy_request` | Someone asked for a copy of their data | Answer by 14 January | Open the request |
| `announcement` | An announcement didn't go out | "Craft night", due this morning | See what went wrong |
| `automod_suggestion` | Taylor suggested an automod rule | 2 days ago | Look at the rule |
| `lock` | #help-desk is still locked | Taylor locked it 5 hours ago, with no end time | Open the channel |

`who_can` says whose job it is. For `you` there is a button. For `a_moderator` and `another_moderator` there is none, and line 2 says who can ("A moderator can let Rowan in", "You gave this timeout, so another moderator has to decide"). `held_by` is whoever is already on it. `now` is false for what can wait.

`kinds` has the totals, also for "Show more" and the numbers in All places. `items` has only the most urgent few of each kind. `incomplete` lists what couldn't be checked, each with a reason: `connecting` (the bot is offline or still loading the member list), `not_set_up` (a role or channel is missing; admins get a link to the settings) or `failed`. "Nothing is waiting" may only be said when `incomplete` is empty.

### Search
- Groups in this order: People, "Do something for {best match}", Places. At most 3, 3 and 3, then "Show more".
- **People** come from `GET /api/members/directory`, which works for hosts and moderators and hides warnings from hosts. It needs a best-match order: names that start with what was typed, then names that contain it.
- **Actions** are worked out in the browser from a list of verbs and everyday words for them ("let in", "approve"; "time out", "mute"; "unlock", "open"). What is left over is matched to a person or a channel. Only actions the person's role allows are listed.
- **Places** are pages and channels. Keep every keyword from `navigation.js`.
- Choosing an action opens its existing form, already filled in. **Nothing is ever done from the search box itself.**
- A pasted Discord ID offers "Open the record for this person", which also works for people who have left (moderators only).

### All places
A panel under the bar on a computer, a full-height sheet on a phone **(assumed)**. Every page, in groups of 3 to 5, with a number where something is waiting. Pages a role can't open are not listed.

- **People:** Members, Welcome Wagon, Profiles and birthdays, Bans and restrictions
- **Community:** Community Q&A, Suggestion Box, Announcements, Community and games, Goose Events
- **Server:** Channel Health, Channels and categories, Locked channels, Roles and permissions, Automod and raid shield
- **History:** Flags and cases, Questions to the mods, Saved replies
- **Under your name, for admins:** Setup and settings, Privacy requests, Supporters, Audit log, Rehearsal

## States

| Where | State | What it shows |
|---|---|---|
| Home | Loading | The question and the search box at once, and three quiet placeholder rows. Never "nothing is waiting" before it is known |
| Home | Nothing waiting | "Nothing is waiting for you." and when it last checked |
| Home | Some of it couldn't be checked | The rows that loaded, then what is missing and why, by the reason in `incomplete` ("Couldn't check suggestions. Try again"). Never the "nothing" message |
| Home | All of it failed | "Couldn't check what's waiting. Try again", and that search and places still work |
| Home | Someone else took it | The row says "Taylor has this" and the button goes |
| Search | Nothing found | "No person, place or job matches "{typed}". Try part of a name, or open All places." |
| Search | People failed | Places and actions still show, with "Couldn't look up people. Try again" |
| Everything | Hover, focus, pressed, disabled | As the app does now. The focus ring is always visible |

## Tokens

Use the app's own colour names from `src/index.css`. Add none.

| Part | Computer | Phone |
|---|---|---|
| Bar | 72px tall, `rail`, hairline below | 62px |
| Home column | 780px wide, 84px from the bar, 46px between parts | 20px sides, 34px from the bar, 28px between |
| Question | Recursive, 44px | 34px |
| Search box | 72px tall, 21px text, 16px corners, `card`, `line-strong` | 60px, 18px text |
| Row | 42px picture, text, button. 17px above and below, hairline between | The button goes under the text, full width |
| Row text | Line 1: 17px, 600. Line 2: 16px, `ink-secondary` | The same |
| Results | `card`, hairline, 16px corners. Selected row: `accent-soft` | The same |
| Main button | `accent` with `on-accent`. Only the first row has one | Welcome hosts: every row |

## Motion

The results and the places panel fade in over 150ms. Rows don't move when the list refreshes. With calm motion, nothing moves. No typing effects, and no placeholder text that changes by itself.

## Banned outcomes

- A tick or "all clear" when any part of the check failed or was skipped.
- A row whose button opens a page's front, not the item itself.
- Number tiles, a second menu, or an explanation above the search box.
- Uppercase labels above headings, em dashes, side stripes, glass, glow, gradients, pure black or white.
- "Dossier", "queue", "triage", "pulse" or the word "real" on screen.
- A person's pronouns guessed or left out when the bot knows them.
- Anything done to a person by pressing Return once.

## Acceptance checks

1. Side by side with `refs/01` to `refs/04` at the same size, light and dark: same order, words and spacing.
2. At first sight on a computer: at most 12 things to click and 90 words. On a phone, the first job's button is visible without scrolling.
3. "sam" lists Sam before Samira and before Balsam. "let rowan in", "unlock help-desk" and "suggestions" each put the right result first.
4. Every kind of job above opens at that exact item, and its page says so if the item has gone.
5. A moderator, a welcome host and an admin each see only jobs and places their role can use.
6. The whole of Part 1 works with a keyboard alone. `/` and `Cmd+K` go to the search box. A screen reader hears how many results there are.
7. Every state in the table was seen on the practice server.
8. Every target is at least 44px, all text at least 16px except hints, contrast at least AA.
9. `npm run lint`, `npm test`, `npm run test:a11y` and `npm run build` pass.
10. With the switch off, the app is exactly as before.

## Constraints

- **A push to `main` goes live.** Everything here sits behind one switch that is off. The practice server shows the new layout at `/sandbox?layout=new`, remembered for that browser tab. Launch day is a one-line pull request that turns the switch on; undoing it is a revert.
- The whole team changes over on one day, which the owner names.
- Every new server call needs an answer in `src/sandbox/`, or the practice server shows an empty page. The waiting list and the appeals have theirs (`sandboxWaiting.js`, `sandboxAppeals.js`).
- Links keep working: pages that take a filter or a tab from the address (`useLinkedFilter`) are what the buttons lead to.
- Unsaved changes on inner pages must still be protected (`handleGuardedNavigate`).
- Slash commands are being regrouped in a later step, so command hints beside actions wait for that.
- Update `DESIGN.md`, `docs/ARCHITECTURE.md` and the page guides in the same pull request.

## Part 2: after the owner has seen Part 1

One job on its own page; a person's page in place of the side panel (hosts need it too, and today only moderators can open the panel); settings in the new frame; then the eight member pages. Each gets its own pull request behind the same switch.

## Open questions

- Should a host see the names of people in the waiting room on the home page, when only a moderator can let them in? **(assumed: yes)**
- Should a host see a newcomer's own call for help? Today only moderators see it, although the newcomer is told that the hosts know (#114). **(assumed: yes)**
- Is three jobs before "Show more" right for a busy evening?
