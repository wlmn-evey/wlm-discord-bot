/**
 * Plain-English side-by-side page walkthroughs for the WLMN Staff Console.
 * Kept warm, jargon-free, and focused on what actually happens in Discord.
 */
export const PAGE_GUIDES = {
  channels: {
    title: 'How Channels & Categories Studio Works',
    tagline:
      'Organize Discord categories and channels, adjust topics, slowmode, voice limits, and forum tags, and keep permissions safely synced.',
    whatYouCanDo: [
      'Reorder categories and move channels between categories using drag-and-drop or the keyboard-friendly Up, Down, and Category controls.',
      'Click any channel or category to edit its name, topic or forum guidelines, slowmode, auto-archive duration, voice bitrate and region, or up to 20 forum tags without untagging existing posts.',
      'Sync a channel with its parent category permissions, clone a channel into any category, or select multiple channels to run previewed bulk updates.',
      'Jump straight to the Role Permissions Matrix for any selected channel with the Manage Role Overwrites link.',
    ],
    safetyNotes: [
      'Deleting a category never deletes its child channels: Discord moves those channels to Uncategorized and keeps their existing channel permissions.',
      'Channels with an active /lock cannot have permissions synced or copied until unlocked so saved pre-lock permissions stay protected.',
      'Discord Community Rules and Community Updates channels are protected and cannot be deleted; channels linked to bot features require typing the channel name before deletion.',
      'Every live change checks both your Discord permissions and the bot permissions and records an entry in the Admin Audit Log.',
    ],
    discordCommands: [
      { cmd: '/lock', desc: 'Temporarily lock a channel while saving pre-lock permissions' },
      { cmd: '/unlock', desc: 'Restore pre-lock permissions and clear the active lock' },
      { cmd: '/locks', desc: 'List all channels currently locked in this server' },
    ],
  },
  announcements: {
    title: 'How Scheduled Announcements, Birthdays & Profiles Work',
    tagline:
      'Schedule Discord posts in advance, send daily birthday wishes in your server timezone, and view member profiles while keeping personal details private.',
    whatYouCanDo: [
      'Schedule Discord announcements for any Text or Announcement channel at least 1 minute in advance, with explicit mention controls and a live character count.',
      'Check delivery status and edit or cancel pending posts before delivery starts.',
      'Set the time zone, posting hour, destination channel and greeting. Posting manually can mention members immediately, even in Rehearsal Mode.',
      'Search member profiles by display name or Discord user ID. Personal details stay hidden in the list and only appear when you inspect one member.',
    ],
    safetyNotes: [
      'Scheduled announcements default to No Mentions so accidental @everyone pings never happen unless an admin explicitly chooses them.',
      'Daily birthday posts honor each member’s birthday opt-out, verify current server membership, celebrate Feb 29 birthdays on Feb 28 in non-leap years, and ensure nobody is announced twice on the same day.',
      'Only the member can edit their profile. Moderators and admins can inspect saved personal details, including birthdays, unless the member has paused profile sharing.',
    ],
    discordCommands: [
      { cmd: '/profile view', desc: 'Privately view your saved community profile and birthday opt-out status' },
      { cmd: '/profile edit', desc: 'Open a form to set display name, pronouns, bio, location, and MM/DD birthday' },
      { cmd: '/profile timezone [tz]', desc: 'Set or clear your timezone with autocomplete' },
      { cmd: '/profile clear', desc: 'Remove your saved community profile' },
    ],
  },
  donations: {
    title: 'How Supporters & Givebutter Donations Work',
    tagline:
      'Privacy-first donor verification that links Givebutter supporters to their Discord Supporter role without saving real email addresses.',
    whatYouCanDo: [
      'Review verified, pending, revoked, and expired donor links with resolved Discord names, masked emails, and direct links to each member’s Staff Dossier.',
      'Manually link and verify a donor for members who need help, or revoke a link in one click. Discord Supporter role grants and removals sync automatically.',
      'Monitor signed Givebutter webhook deliveries, review the masked donation ledger with per-currency totals, and run an on-demand Givebutter sync anytime.',
      'Configure your Givebutter campaign URL, Discord Supporter role, optional sync and refund alert channel, and self-service 6-digit verification settings.',
    ],
    safetyNotes: [
      'Real donor email addresses are never stored in the database, backups, or audit logs. Every address is converted into a one-way verification fingerprint and a masked preview.',
      'Self-service claims at /donate require Discord sign-in plus a 6-digit email verification code, preventing unauthorized role claims.',
      'When Auto-Revoke on Full Refund is enabled, Givebutter refund webhooks and hourly sync automatically revoke links and remove the Supporter role if the member has no other active qualifying donations.',
    ],
    discordCommands: [
      { cmd: '/donate', desc: 'Shows the private Supporter card with Givebutter and Claim Supporter Role links' },
      { cmd: '/ask-a-mod open', desc: 'Fallback path for donors who want an admin to verify their link manually' },
    ],
  },
  goose: {
    title: 'How Goose Chaos Events Work',
    tagline:
      'Rare, collaborative server-wide chaos events that tie straight into Tomato Game 2.0, XP blessings, and 72-hour special ammo.',
    whatYouCanDo: [
      'Watch live rampage progress, chaos tier escalations (Normal -> Energized -> Rampage -> Legendary), and recent goose actions in real time.',
      'Admins can Force Spawn a goose for community events or Force End an active rampage (with or without posting The Goose Gazette).',
      'Click any row in Rampage History to open its full action log, or use Member Arsenal & Stats to inspect any member’s 72-hour Goose Ammo and lifetime Nemesis and Champion crowns.',
      'Configure the Goose Chaos & Gazette channel, spawn chance %, rampage duration cap, feed cooldown, action cadence, chat footprints, and new-member welcome bonuses.',
    ],
    safetyNotes: [
      'Periodic chaos actions stay inside a dedicated public Goose Watch thread off the Spawn Alert card so main chat stays tidy; Spawn Alerts and the final Goose Gazette post in your configured Goose channel.',
      'Basil-Only cozy players are automatically protected from Goose splats and offensive ammo while staying eligible for Gifts, XP Blessings, and Honks.',
      'Members who opt out of Game participation in Privacy Settings are completely excluded from commands, targeting, chat activity tracking, and random goose actions.',
    ],
    discordCommands: [
      { cmd: '/goose status', desc: 'Check the active goose, chaos progress, and Watch Thread link' },
      { cmd: '/goose feed', desc: 'Extend the rampage, escalate chaos, and join the Goose Crew' },
      { cmd: '/goose use', desc: 'Fire 72-hour special ammo (Splat Grenade, Golden Goose Tomato, Boomerang, Stealth, Honkinator)' },
      { cmd: '/goose arsenal', desc: 'View your active 72-hour special ammo stash and expiry timers' },
      { cmd: '/goose me', desc: 'Check your personal Goose stats, Nemesis count, and Champion crowns' },
      { cmd: '/goose history', desc: 'Browse the last 10 server rampages' },
    ],
  },
  suggestions: {
    title: 'How the Suggestion Box Works',
    tagline:
      'Collect community ideas, let members vote publicly, and keep everyone updated with clear status badges.',
    whatYouCanDo: [
      'Review newly submitted suggestions in Pending Review (or right inside your Discord staff alert channel) before they go public.',
      'Update any suggestion to Open, Under Review, Planned, Implemented, or Declined with a public staff response synced straight to Discord.',
      'Use Settings & Panel to pick a Text or Forum channel for the voting board, toggle pre-approval or anonymity, and post the permanent Discord panel.',
    ],
    safetyNotes: [
      'Suggestions stay anonymous publicly by default unless the submitter opts in to show their name, while moderators always see the author for accountability.',
      'Self-review and self-voting are blocked automatically so reviews and scores stay fair.',
      'Private internal staff notes are only visible to Moderators and Admins and are never shown in Discord or DMs.',
    ],
    discordCommands: [
      { cmd: '/suggest submit', desc: 'Open the private suggestion form' },
      { cmd: '/suggest browse', desc: 'Browse and vote on public suggestions' },
      { cmd: '/suggest mine', desc: 'Check your suggestions, status updates, and name visibility' },
      { cmd: '/setup-suggestion-panel', desc: 'Post the permanent Suggestion Box panel (Admins)' },
    ],
  },
  'ask-a-mod': {
    title: 'How Ask a Mod Works',
    tagline: 'Give members a simple way to ask moderators a question in a private Discord thread.',
    whatYouCanDo: [
      'View all active private threads in one list, spot questions waiting on a staff reply, and coordinate claims across moderators.',
      'Read transcripts and reply from the dashboard. Once the bot receives a Discord deletion, only a deletion marker remains in place of the message text and attachment links.',
      'Mark threads Resolved or Closed (automatically locking and archiving the private thread in Discord) or reopen archived threads that have not been erased.',
    ],
    safetyNotes: [
      'Ask a Mod threads are private between the member and server moderators. Welcome Wagon volunteers cannot view Ask a Mod threads.',
      'Internal notes stay out of Discord. Replies and panel posts can reach Discord even in Rehearsal Mode.',
      'Remember to choose a Private Thread Host Channel in Settings & Panel and confirm the bot has Create Private Threads and Manage Threads permissions there.',
    ],
    discordCommands: [
      { cmd: '/ask-a-mod open', desc: 'Open a private question thread with moderators' },
      { cmd: '/ask-a-mod mine', desc: 'View your open and recent Ask a Mod threads' },
      { cmd: '/setup-ask-mod-panel', desc: 'Post the permanent Ask a Mod button panel (Admins)' },
    ],
  },
  qa: {
    title: 'How Community Q&A Works',
    tagline:
      'A moderated space for community questions, anonymous by default with quick Discord review.',
    whatYouCanDo: [
      'Review pending questions and answers in the Moderation Queue (or right inside your configured Discord staff alert channel).',
      'Inspect any question to add or update up to 5 tags, view all answers, or close answered threads with a public reason.',
      'Manage Categories & Tags, post the permanent Discord Q&A Hub panel, and configure optional XP rewards or stale-question helper alerts.',
    ],
    safetyNotes: [
      'Questions and answers stay anonymous publicly unless the author explicitly opts in to show their name.',
      'Self-review is blocked: staff members cannot approve or reject their own submissions.',
      'Approving or rejecting sends a polite best-effort DM to the author (and rejected questions can be edited and resubmitted via /qa mine).',
      'Categories with existing questions cannot be deleted. Disable them instead so past Q&A posts stay intact.',
    ],
    discordCommands: [
      { cmd: '/qa ask', desc: 'Open the private Q&A submission form' },
      { cmd: '/qa browse', desc: 'Browse approved questions by category' },
      { cmd: '/qa search', desc: 'Search approved questions by keyword' },
      { cmd: '/qa mine', desc: 'Check your own submissions, edit, or toggle name visibility' },
      { cmd: '/setup-qa-panel', desc: 'Post the permanent Q&A Hub button panel (Admins)' },
    ],
  },
  members: {
    title: 'How Member Directory & Insights Work',
    tagline:
      'One place to search everyone in the server, track community health, and take quick or bulk actions safely.',
    whatYouCanDo: [
      'Search across the entire server by display name, @username, server nickname, Discord user ID, or role name.',
      'Click any summary pill, Quick View chip, or Top Server Role bar to jump straight to that slice of the community (like Ready to Graduate, Missing Pronouns, New Accounts <14d, or Inactive 30d+).',
      'Click any member to open their full Staff Dossier for notes, warnings, roles, promotions, Tomato Game inventory, XP, timeouts, or removals.',
      'Select multiple members to add or remove a community role or batch-graduate New In Town members, or export the filtered table as an Excel-safe CSV.',
    ],
    safetyNotes: [
      'Searching, sorting, viewing charts, and exporting CSVs are read-only and never notify anyone in Discord.',
      'Confidential warning and staff-note counts are automatically hidden from Welcome Wagon volunteers and only visible to Moderators and Admins.',
      'Bulk role updates enforce the same Discord role hierarchy and privileged-role guardrails on every member and log a summary to your mod-log channel.',
    ],
    discordCommands: [
      { cmd: '/dossier @member', desc: 'Open a member profile with quick actions in Discord' },
      { cmd: '/serverinfo', desc: 'View live server population and online status breakdown' },
      { cmd: '/newmembers', desc: 'List New In Town members and message progress' },
      { cmd: '/warn @member', desc: 'Issue a Yellow or Red warning to a member' },
    ],
  },
  dashboard: {
    title: 'How the Overview Works',
    tagline:
      'Everything that is waiting for you, with a quick summary of your community and scheduled background tasks.',
    whatYouCanDo: [
      'See what is waiting for you, most urgent first. This page only says that nothing is waiting once it has checked everything.',
      'Check whether automated checks (hourly pronoun checks, daily suggestions, and channel health checks) ran recently.',
      'Click any member name in Recent Flags to open their full Staff Dossier without leaving this page.',
    ],
    safetyNotes: [
      'Viewing this page never changes roles or sends messages in Discord.',
      'Your navigation menu automatically adapts to your Discord staff roles.',
    ],
    discordCommands: [
      { cmd: '/help', desc: 'See every command your role can use in Discord' },
      { cmd: '/newmembers', desc: 'Browse New In Town members and message counts' },
      { cmd: '/flags', desc: 'Review open channel flags and member warnings' },
    ],
  },
  'welcome-wagon': {
    title: 'How Welcome Wagon & Onboarding Work',
    tagline:
      'Coordinate welcoming newcomers without double-welcoming, run check-ins, manage /roles and Onboarding Census, and graduate active members.',
    whatYouCanDo: [
      'Use Welcome Queue to Claim newcomers so two volunteers never double-welcome the same person, leave handoff notes, Mark Engaged (with Undo + Revert), or Escalate to moderators.',
      'Configure Check-Ins & Quiet to send up to 3 post-approval check-in DMs (honoring member opt-outs) and highlight quiet newcomers with 0 messages and 0 XP.',
      'Set up /roles self-assignable role groups and Onboarding Census dropdowns in Self-Roles & Census, post permanent panels to Discord, and review anonymous census totals.',
      'Use New In Town, Waiting Room, and History to track graduation progress, approve waiting newcomers, and batch-graduate ready members.',
      'Moderators without the welcome role see only the Welcome Queue and the Waiting Room, to let people in and to resolve what the welcome team escalated.',
    ],
    safetyNotes: [
      'Self-assignable roles and Census role mappings automatically block @everyone, managed roles, staff, system, and supporter roles, privileged permissions, and roles above the bot.',
      'Check-In DMs include a one-click Pause button that immediately opts the member out of check-ins, and closed DMs are skipped cleanly without repeated retries.',
      'Staff analytics only show anonymous totals, never individual Census answers. Members can still export or delete their own answers anytime.',
    ],
    discordCommands: [
      { cmd: '/roles', desc: 'Members pick optional ping, topic, and interest roles privately' },
      { cmd: '/census', desc: 'Members complete or update their optional Onboarding Census' },
      { cmd: '/newmembers', desc: 'New In Town list with Welcome Queue actions and Quick Graduate' },
      { cmd: '/graduate & /ungraduate', desc: 'Graduate a member from New In Town or restore the role' },
      { cmd: '/setup-roles-panel & /setup-census-panel', desc: 'Post permanent Discord button panels (Admins)' },
    ],
  },
  moderation: {
    title: 'How Flags & Moderation Work',
    tagline:
      'Review flags, manage safety flag abuse controls, resolve member appeals, track temporary bans, inspect or void cases, and maintain reason templates.',
    whatYouCanDo: [
      'Filter flags and warnings by status, severity (Yellow or Red), target type, channel, or keyword, and record resolution outcomes (including false alarms).',
      'Use Flag Controls to tune daily per-member flag limits, rapid multi-reporter velocity alerts, repeat-pattern detection, and temporary channel-flag restrictions.',
      'Decide about appeals in the Appeals tab within 72 hours. After that, an appeal closes and the penalty stands. Whoever gave the penalty can’t decide. If an admin or the server owner gave it, moderators can turn the appeal down, but not accept it. Each appeal says beforehand what you can do.',
      'Track scheduled auto-expiring Temporary Bans, inspect any Moderation Log case for private staff comments or Case Voiding (/modundo), and maintain reusable Reason Templates.',
      'Click any member name (or use Member Lookup) to open their slide-over Staff Dossier with notes, warnings, timeout, kick, and temporary or permanent ban controls.',
    ],
    safetyNotes: [
      'Issuing a Warning, Timeout, Kick, or Ban can optionally send the member a private DM and always posts an audit card in your mod-log channel.',
      'Temporarily pausing a member’s /yellow and /red channel-flag access never blocks them from reaching moderators through /ask-a-mod open.',
      'Staff Notes and Case Comments are private to moderators and admins and never appear in member exports or DMs.',
      'Accepting an appeal or voiding a case keeps it in the history, but it no longer counts against the member. You can lift a ban or timeout on Discord at the same time.',
    ],
    discordCommands: [
      { cmd: '/yellow & /red', desc: 'Member-usable channel safety flags that anonymously nudge chat and alert moderators' },
      { cmd: '/flags & /resolve-flag', desc: 'Review and resolve open channel flags and member warnings' },
      { cmd: '/flag-restrict impose | lift | status | list', desc: 'Temporarily pause or restore a member’s /yellow and /red flag access' },
      { cmd: '/dossier @member', desc: 'Open a member profile with quick actions' },
      { cmd: '/warn & /ban [duration_hours]', desc: 'Issue warnings or permanent/temporary bans' },
      { cmd: '/modundo case_id reason', desc: 'Void a case and optionally reverse an active ban or timeout' },
      { cmd: '/appeal submit | status', desc: 'Members appeal a case or check on it. On the website, people who are timed out, kicked, or banned can too' },
    ],
  },
  'sam-reports': {
    title: 'How Channel Health (SAM) Works',
    tagline:
      'Every text channel starts at 100 points and highlights simple fixes that keep the server tidy and welcoming.',
    whatYouCanDo: [
      'Click any channel row to pin its full checklist breakdown and see how its score changed over time.',
      'Use filter chips like "Needs Attention" or "Permission Issues" to focus on the few channels that actually need a tune-up.',
      'Export the full table as a CSV spreadsheet for staff meetings, or exclude archival channels in Setup & Settings.',
    ],
    safetyNotes: [
      'Running a fresh health check only reads channel settings and recent message counts. It never edits channels or messages.',
      'Score breakdown: missing topic (-10), no pinned messages (-5), naming style (-5), unlocked announcement channel (-20), and fewer than 10 human messages in 14 days (-15).',
    ],
    discordCommands: [
      { cmd: '/sam-report', desc: 'Browse all channel scores right inside Discord' },
      { cmd: '/sam-channel #channel', desc: 'See one channel checklist and history' },
      { cmd: '/sam-exclude', desc: 'Add or remove channels on the skip list' },
      { cmd: '/sam-update', desc: 'Run a fresh health check now (Admins)' },
    ],
  },
  community: {
    title: 'How Community, XP Engine & Games Work',
    tagline:
      'Track All-Time, 7-Day, and 30-Day XP rankings, review XP history, tune multipliers and daily caps, and explore Tomato Game boards.',
    whatYouCanDo: [
      'Switch the Server XP Leaderboard between All Time, Last 7 Days, and Last 30 Days, or export the current view as a formula-safe CSV spreadsheet.',
      'Review every Message, Voice, Reaction, Admin, and System XP change in the XP Audit Ledger (and inside every Member Dossier).',
      'Admins can configure Message, Voice, and Reaction XP rates, daily caps, excluded roles and channels, per-role XP multipliers (highest matching role wins), and two-step seasonal server resets.',
      'Switch between all 11 Tomato Game leaderboards, including Coins, Perfect Catches, Hit Streaks, and Duel Wins.',
    ],
    safetyNotes: [
      'XP history rows cannot be edited after the fact; only member data erasure and 90+ day retention cleanup can remove old entries.',
      'Voice XP skips AFK channels, excluded channels and categories, and channels with fewer than the configured minimum non-bot members to prevent solo farming.',
      'Positive admin XP grants are guarded by a configurable per-member daily award limit (extra grants are blocked until the next UTC day); deductions and resets remain unrestricted.',
    ],
    discordCommands: [
      { cmd: '/rank & /leaderboard [window]', desc: 'Check XP rank, active role multiplier, and All-Time / 7d / 30d rankings' },
      { cmd: '/xp add | set | set-level | reset', desc: 'Adjust server XP with full history auditing (Admins)' },
      { cmd: '/xp multipliers | ledger | settings', desc: 'Manage role multipliers, inspect member XP history, and view active sources (Admins)' },
      { cmd: '/tomato & /tomatoleaderboard', desc: 'Play the Tomato Game and view food-fight rankings in Discord' },
    ],
  },
  'roles-permissions': {
    title: 'How Role Studio & Permissions Work',
    tagline:
      'Create, edit, clone, delete, and reorder Discord roles, inspect bot-module links, audit permission conflicts, and manage channel overwrites in one studio.',
    whatYouCanDo: [
      'Use Role Studio (Inventory & Edit) to search and filter live roles, check which bot modules rely on each role, create new roles with contrast previews, edit base permissions across all 52 Discord flags, clone roles with optional channel overwrite copying, and safely delete unused roles.',
      'Switch to Reorder & Priority inside Role Studio to drag, nudge, jump to top or bottom, normalize tied Discord positions, or apply the Recommended Order so staff rank and cosmetic colors like 🍅 Splatted work cleanly.',
      'Scan the Channel Access Matrix to spot which roles can chat, read-only, or cannot see each channel across every category, or jump straight to a single channel from Channels & Categories Studio.',
      'Open Conflict Check to catch Allow-vs-Deny role clashes, Waiting Room leaks, exposed staff log channels, missing prerequisites, and hierarchy issues with one-click fix guidance.',
      'Use the Rules Cascade Visualizer and User Debugger to test multi-role stacks or inspect any member’s live channel permissions, direct member overwrites, and active timeouts safely.',
    ],
    safetyNotes: [
      'Role creation, editing, cloning, and deletion require both Admin dashboard access and live Discord Manage Roles or Administrator permissions. Manage Server alone cannot bypass Discord role ceilings.',
      'In Discord, role hierarchy order controls username color and moderation rank, NOT channel permissions. For channel overwrites, an explicit Allow on any role always overrides an explicit Deny on another role.',
      'Discord prevents the bot and non-owner admins from editing, moving, or deleting roles at or above their own highest role (shown by the Bot Hierarchy Ceiling divider), and locks permission bits outside your combined permission ceiling.',
      'Deleting roles that are linked to bot settings, held by members, or granted high-privilege flags requires exact role-name confirmation and explicit bot-usage acknowledgement. Every change is recorded in the Admin Audit Log and moderation log.',
    ],
    discordCommands: [
      { cmd: '/role hierarchy', desc: 'Inspect live role priority order, tied positions, and Bot Hierarchy Ceiling' },
      { cmd: '/role move <role> <placement>', desc: 'Move a role above or below another role or to top/bottom (Admins)' },
      { cmd: '/role organize [apply]', desc: 'Preview and apply the recommended server role order (Admins)' },
      { cmd: '/splatted', desc: 'See who currently wears the temporary 🍅 Splatted role' },
      { cmd: '/lock & /unlock', desc: 'Temporarily lock or restore a channel in Discord' },
      { cmd: '/xp rewards', desc: 'Review milestone level reward roles' },
    ],
  },
  automod: {
    title: 'How Automod & Raid Shield Work',
    tagline:
      'Test anti-evasion automod rules safely in shadow mode, submit rule proposals for admin review, tune advisory escalation ladders, and activate timed Raid Mode.',
    whatYouCanDo: [
      'Moderators can create, edit, and test Shadow (log-only) rules directly, and both Moderators and Welcome Wagon staff can suggest new Soft or Enforce rules or promotions in the Rule Proposals queue for Admin review.',
      'Administrators review pending Rule Proposals to approve and enact live Soft (delete + DM) or Enforce rules, or reject them with feedback.',
      'Define Content (90-day decay) and Conduct (180-day decay) escalation ladders that surface non-overriding recommendations right inside Member Dossiers.',
      'Turn on timed Raid Mode during spam raids to alert staff on new joins and automatically expire after your chosen window.',
    ],
    safetyNotes: [
      'Server staff, administrators, and bot owners are automatically exempt from automod enforcement.',
      'Live Soft and Enforce rule changes require Administrator approval. Enforcing timeout, kick, or ban rules also requires matching Discord permissions.',
      'Regex rules are capped at 200 characters and run safely so a complex pattern can never slow down or freeze the bot.',
      'Escalation scores are advisory only. Voided cases are excluded, and moderators always make the final call.',
    ],
    discordCommands: [
      { cmd: '/raidmode on [duration_minutes] [reason]', desc: 'Activate timed emergency Raid Mode with join alerts' },
      { cmd: '/raidmode off [reason]', desc: 'End Raid Mode early' },
      { cmd: '/raidmode status', desc: 'Check whether Raid Mode is active and when it expires' },
    ],
  },
  'privacy-admin': {
    title: 'How Privacy & Data Requests Work',
    tagline:
      'Verify member data requests, export member-safe copies, run complete erasures, and oversee daily retention cleanup.',
    whatYouCanDo: [
      'Inspect pending data requests. Requester IDs stay masked in the queue list and only reveal when you inspect a specific request.',
      'Verify the requester’s identity before unlocking Subject Data Exports (JSON/CSV) or running the two-step Preview + Execute Erasure workflow.',
      'Review the Hashed IDs (HMAC) Compliance Archive of finalized requests and configure the Public Data Request URL shown in timeout, kick, and ban DMs.',
    ],
    safetyNotes: [
      'Subject exports automatically omit internal moderator notes, staff-only fields, and admin review notes.',
      'Erasure requests cannot be marked Completed manually. They must run through Execute Permanent Erasure so personal records are actually deleted or anonymized.',
      'Safety warnings and moderation audit logs are retained as legally exempt safety records even after personal data erasure.',
      'Daily cleanup verifies each archived record before removing the original completed request, and continues cleaning operational tables even if the archive hash secret is not yet configured.',
    ],
    discordCommands: [
      { cmd: '/privacy info', desc: 'Shows members what data is stored, their choices, and their rights' },
      { cmd: '/privacy opt-out | opt-in', desc: 'Lets members pause or resume XP, games, Q&A, birthday posts, or check-in DMs' },
      { cmd: '/privacy consent | revoke-consent', desc: 'Lets members manage optional profile and census consents' },
    ],
  },
  auditLog: {
    title: 'How the Unified Admin Audit Log Works',
    tagline:
      'Review a permanent accountability log of administrative changes across server settings, roles, channels, XP, privacy, donations, moderation, automod, onboarding, announcements, community, security, and bot owner controls.',
    whatYouCanDo: [
      'Filter events by category, exact action, source (Dashboard, Discord, System, or API), actor or target Discord user ID, keyword search, and UTC date range.',
      'Click any row or its Details button to open the full event inspector with actor and target identity cards, sanitized structured metadata, and one-click filter pivots.',
      'Click any resolved member name to jump straight into their Staff Dossier without losing your current filters.',
      'Export the currently filtered audit trail as a formula-safe CSV spreadsheet (up to 5,000 rows per download) for reviews and compliance checks.',
    ],
    safetyNotes: [
      'Audit log entries cannot be edited or deleted by staff. Retention cleanup keeps at least 365 days of history.',
      'Sensitive secrets, tokens, real email addresses, and private staff note bodies are never recorded in this ledger.',
      'This view is strictly limited to server administrators. Platform-wide Bot Owner events only appear when a Bot Owner enables Include Global Owner Events.',
      'Every CSV export is itself logged in the Security category for accountability.',
    ],
    discordCommands: [
      { cmd: '/modlogs', desc: 'Browse moderation cases directly inside Discord' },
      { cmd: '/dossier @member', desc: 'Open a member profile and moderation history in Discord' },
      { cmd: '/xp ledger @member', desc: 'Inspect a member XP history right inside Discord (Admins)' },
    ],
  },
  configuration: {
    title: 'How Setup & Settings Work',
    tagline:
      'Configure your server nickname, roles, channels, and modules with live Discord previews and permission checks.',
    whatYouCanDo: [
      'Customize the bot’s Discord server nickname (or reset it back to default) independently for each server right from the top card.',
      'Walk through all 6 steps in order, or switch to "Show All Settings" anytime if you already know what you want.',
      'Watch the live Discord preview on the right update as you change the bot name, channels, messages, or pronoun patterns.',
      'Test a new pronoun pattern against real server members before saving so nobody gets accidentally reverted.',
    ],
    safetyNotes: [
      'Bot nickname changes apply immediately in Discord (and require the Change Nickname permission). All other settings stay draft until you click Save Changes at the bottom.',
      'Green "Ready" badges mean the bot can both see and post in that channel. Amber badges tell you which Discord permission to grant first.',
    ],
    discordCommands: [
      { cmd: '/setup-waiting-room', desc: 'Post the pronoun selection card in Discord' },
      { cmd: '/sam-exclude', desc: 'Manage skipped SAM channels and categories' },
      { cmd: '/sync', desc: 'Refresh slash commands in Discord' },
    ],
  },
  rehearsal: {
    title: 'How Rehearsal Studio & Go Live Work',
    tagline:
      'Stage categories, roles, channels, and starter panels, simulate member sweeps and individual personas, and watch live traffic quietly before touching Discord.',
    whatYouCanDo: [
      'Review every staged category, role, channel, and starter panel in Staged Plan, inspect its planned permission overwrites, and remove or clear items anytime.',
      'Use Simulator to dry-run server-wide Pronoun Enforcement, Missed-Join Reconciliation, and Welcome Wagon sweeps, or test individual personas and real members across five scenarios.',
      'Open Shadow Log to review the automatic actions that Rehearsal Mode simulated during live activity.',
      'Check preflight readiness in Go Live, choose which staged items and grandfathering options to apply, and confirm once to execute everything in dependency order.',
    ],
    safetyNotes: [
      'Rehearsal simulates automatic onboarding checks and AutoMod. Dashboard member removals, timeouts, warnings and direct role edits are paused. Slash commands and other staff tools can still act on Discord. Use the sandbox for fully simulated staff actions.',
      'Go Live executes staged resources in strict order (categories, roles, channels, then panels), reuses matching existing channels or roles cleanly instead of duplicating them, and leaves Rehearsal Mode active if any step fails.',
      'Turning on the Instant Grandfathering Cutoff protects all existing non-staff members in the database with zero Discord API calls.',
    ],
    discordCommands: [
      { cmd: '/status', desc: 'Check live bot connection, permissions, and Rehearsal Mode state' },
      { cmd: '/setup-waiting-room', desc: 'Post the pronoun onboarding panel after Go Live' },
    ],
  },
  ownerNetworks: {
    title: 'How Community Networks & Platform Servers Work',
    tagline:
      'Link related Discord servers into shared networks for Tomato Game wallets, privacy preferences, or Supporter perks while keeping moderation and XP isolated.',
    whatYouCanDo: [
      'Create, edit, or remove Community Networks and choose which features (Tomato Game economy, privacy opt-outs, or Givebutter Supporters) are shared across linked servers.',
      'Assign servers to a network, move a server back to standalone, or choose which server acts as the Primary Server for webhooks and default portal links.',
      'Run global slash-command syncs, download a full platform database backup, or preview and execute network-wide GDPR erasures.',
    ],
    safetyNotes: [
      'Moderation logs, warnings, XP, roles, and channels always remain strictly isolated per server.',
      'Unlinking a server or deleting a network preserves every member’s active privacy opt-outs and consents on each server.',
      'Merging standalone Tomato Game balances into a shared network wallet is permanent and requires explicit confirmation.',
    ],
    discordCommands: [
      { cmd: '/sync', desc: 'Refresh slash commands in Discord (Admins / Bot Owners)' },
      { cmd: '/status', desc: 'Check live bot health and server connection status' },
    ],
  },
  servers: {
    title: 'How Your Discord Server Directory Works',
    tagline:
      'Switch between connected Discord servers where you have staff access, or add the bot to a new server you manage.',
    whatYouCanDo: [
      'Open the Staff Console or jump directly into Setup & Settings for any connected server where you hold Admin, Moderator, or Welcome Wagon access.',
      'Check each server’s setup readiness, Community Network membership, and shared features before opening it.',
      'Invite the bot to another Discord server where you hold Manage Server or Administrator permission, then click Refresh List.',
    ],
    safetyNotes: [
      'Only servers where your Discord account holds eligible staff roles or Admin permissions appear in your Connected Servers list.',
      'If server allowlist mode is enabled on this deployment, only pre-approved servers accept bot commands and dashboard sign-ins.',
    ],
    discordCommands: [
      { cmd: '/status', desc: 'Check live bot status and permissions in a server' },
      { cmd: '/help', desc: 'View all commands available for your role in Discord' },
    ],
  },
};
