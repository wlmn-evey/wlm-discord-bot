/**
 * Plain-English side-by-side page walkthroughs for WLM Staff Dashboard.
 * Kept warm, jargon-free, and focused on what actually happens in Discord.
 */
export const PAGE_GUIDES = {
  channels: {
    title: 'How Channels & Categories Studio Works',
    tagline: 'Organize Discord categories and channels, adjust topics, slowmode, voice limits, and forum tags, and keep permissions safely synced.',
    whatYouCanDo: [
      'Reorder categories and move channels between categories using either drag-and-drop or the keyboard-friendly Up, Down, and Category controls.',
      'Click any channel or category to edit its name, topic or forum guidelines, slowmode, auto-archive duration, voice bitrate and region, or up to 20 forum tags without untagging existing posts.',
      'Sync a channel with its parent category overwrites, clone a channel into any category, or select multiple channels to run previewed bulk updates.',
      'Jump straight to the Role Permissions Matrix for any selected channel with the Manage Role Overwrites link.',
    ],
    safetyNotes: [
      'Deleting a category never deletes its child channels: Discord moves those channels to Uncategorized and keeps their existing permission overwrites.',
      'Channels with an active /lock cannot have permissions synced or copied until unlocked so stored pre-lock snapshots are never bypassed.',
      'Discord Community Rules and Community Updates channels are protected and cannot be deleted; channels linked to bot features require typing the channel name before deletion.',
      'Every live change checks both your Discord permissions and the bot permissions and logs an entry to the Unified Admin Audit Log.',
    ],
    discordCommands: [
      { cmd: '/lock', desc: 'Temporarily lock a channel while saving pre-lock permission snapshots' },
      { cmd: '/unlock', desc: 'Restore pre-lock permissions and clear the active lock snapshot' },
      { cmd: '/locks', desc: 'List all channels currently locked in this server' },
    ],
  },
  announcements: {
    title: 'How Scheduled Announcements, Birthdays & Profiles Work',
    tagline: 'Compose scheduled Discord posts backed directly by PostgreSQL, run timezone-aware daily birthday wishes, and inspect member profiles with PII guardrails.',
    whatYouCanDo: [
      'Schedule Discord announcements for any Text or Announcement channel at least 1 minute in advance, with explicit mention controls and live character count.',
      'Track pending, posted, and permanently failed deliveries (such as deleted channel Discord error 10003) and reschedule or cancel pending/failed messages cleanly.',
      'Configure your server IANA timezone, daily birthday post hour, channel, and custom greeting template, or trigger today’s idempotent birthday check on demand.',
      'Search community profiles by display name or Discord user ID — sensitive profile fields stay hidden in list views and only reveal when you inspect one member.',
    ],
    safetyNotes: [
      'Scheduled announcements default to No Mentions so accidental @everyone pings never happen unless an admin explicitly chooses them.',
      'Daily birthday posts strictly honor each member’s GDPR birthday_announcements opt-out, verify current guild membership, celebrate Feb 29 birthdays on Feb 28 in non-leap years, and log each date so nobody is ever announced twice.',
      'Member profiles are private (ephemeral in Discord via /profile) and are fully included in GDPR self-service export and right-to-erasure.',
    ],
    discordCommands: [
      { cmd: '/profile view', desc: 'Privately view your saved community profile and birthday opt-out status' },
      { cmd: '/profile edit', desc: 'Open an interactive form to set display name, pronouns, bio, location, and MM/DD birthday' },
      { cmd: '/profile timezone [tz]', desc: 'Set or clear your IANA timezone with autocomplete' },
      { cmd: '/profile clear', desc: 'Remove your saved community profile' },
    ],
  },
  donations: {
    title: 'How Supporters & Givebutter Donations Work',
    tagline: 'Privacy-first donor verification that links Givebutter supporters to their Discord Supporter role without ever storing plaintext emails.',
    whatYouCanDo: [
      'Review verified, pending, revoked, and expired donor links with resolved Discord names, masked emails, and direct links to each member’s Staff Dossier.',
      'Manually link and verify a donor for members who need help, or revoke a link cleanly in one click — Discord Supporter role grants and removals sync automatically.',
      'Monitor signed Givebutter webhook deliveries, inspect the masked donation ledger, and run an on-demand Givebutter reconciliation sync anytime.',
      'Configure your Givebutter campaign URL, Discord Supporter role, optional sync/refund alert channel, and self-service 6-digit verification settings.',
    ],
    safetyNotes: [
      'Plaintext donor emails are never stored in PostgreSQL, backups, or audit logs — every address is immediately normalized, HMAC-SHA256 hashed, and masked.',
      'Self-service claims at /donate require Discord OAuth sign-in plus a 6-digit email verification code, preventing unauthorized role claims and email enumeration.',
      'When Auto-Revoke on Full Refund is enabled, Givebutter refund webhooks and hourly sync automatically revoke links and clear the Supporter role only if the member has no other active qualifying donations.',
    ],
    discordCommands: [
      { cmd: '/donate', desc: 'Shows the private Support WLMN card with Givebutter & Claim Supporter Role links' },
      { cmd: '/ask-a-mod open', desc: 'Fallback path for donors who want an admin to verify their link manually' },
    ],
  },
  goose: {
    title: 'How Goose Chaos Events Work',
    tagline: 'Rare, collaborative server-wide chaos events that tie straight into Tomato Game 2.0, XP blessings, and 72-hour special ammo.',
    whatYouCanDo: [
      'Watch live rampage progress, chaos tier escalations (Normal → Energized → Rampage → Legendary), and recent goose actions in real time.',
      'Admins can Force Spawn a goose for community events or Force End an active rampage (with or without posting The Goose Gazette).',
      'Click any row in Rampage History to open its full paginated action log, or use Member Arsenal & Stats to inspect any member’s 72-hour Goose Ammo and lifetime Nemesis/Champion crowns.',
      'Configure the Goose Chaos & Gazette channel, spawn chance %, rampage duration cap, feed cooldown, action cadence, chat footprints, and new-member welcome bonuses.',
    ],
    safetyNotes: [
      'Periodic chaos actions stay inside a dedicated public Goose Watch thread off the Spawn Alert card so main chat stays clean; Spawn Alerts and the final Goose Gazette post in your configured Goose channel.',
      'Basil-Only cozy players are automatically protected from Goose splats and offensive ammo while staying eligible for Gifts, XP Blessings, and Honks.',
      'Members with a GDPR game_participation opt-out are strictly excluded (fail-closed) from commands, targeting, chat activity tracking, and random goose actions.',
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
    tagline: 'Collect community ideas, let members vote publicly, and keep everyone updated with clear status badges.',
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
    tagline: 'Give members a low-friction way to ask moderators a question in a private Discord thread.',
    whatYouCanDo: [
      'See all active private threads at a glance, highlight questions waiting on a staff reply, and coordinate claims across moderators.',
      'Open any thread to read the live Discord transcript (including edits, attachments, and soft-deleted messages) and send replies directly from the dashboard.',
      'Mark threads Resolved or Closed (automatically locking and archiving the private thread in Discord) or reopen archived threads anytime.',
    ],
    safetyNotes: [
      'Ask a Mod threads are private between the member and server moderators — Welcome Wagon volunteers cannot view Ask a Mod threads.',
      'Staff-only internal notes stay strictly inside this dashboard and are never posted to the Discord thread or DMs.',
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
    tagline: 'A safe, moderated space for community questions — anonymous by default with instant Discord review.',
    whatYouCanDo: [
      'Review pending questions and answers in the Moderation Queue (or right inside your configured Discord staff alert channel).',
      'Inspect any question to add or update up to 5 tags, view all answers, or close answered threads with a public reason.',
      'Manage Categories & Tags, post the permanent Discord Q&A Hub panel, and configure optional XP rewards or stale-question helper alerts.',
    ],
    safetyNotes: [
      'Questions and answers stay anonymous publicly unless the author explicitly opts in to show their name.',
      'Self-review is blocked: staff members cannot approve or reject their own submissions.',
      'Approving or rejecting sends a polite best-effort DM to the author (and rejected questions can be edited and resubmitted via /qa mine).',
      'Categories with existing questions cannot be deleted — disable them instead so historical Q&A stays intact.',
    ],
    discordCommands: [
      { cmd: '/qa ask', desc: 'Open the private one-form Q&A submission modal' },
      { cmd: '/qa browse', desc: 'Browse approved questions by category' },
      { cmd: '/qa search', desc: 'Full-text search approved questions' },
      { cmd: '/qa mine', desc: 'Check your own submissions, edit, or toggle name visibility' },
      { cmd: '/setup-qa-panel', desc: 'Post the permanent Q&A Hub button panel (Admins)' },
    ],
  },
  members: {
    title: 'How Member Directory & Insights Work',
    tagline: 'One place to search everyone in the server, track community health, and take quick or bulk actions safely.',
    whatYouCanDo: [
      'Search across the entire server by display name, @username, server nickname, Discord user ID, or even role name.',
      'Click any KPI pill, Quick View chip, or Top Server Role bar to jump straight to that slice of the community (like Ready to Graduate, Missing Pronouns, New Accounts <14d, or Inactive 30d+).',
      'Click any member to open their full Staff Dossier for notes, warnings, roles, promotions, Tomato Game inventory, XP, timeouts, or removals.',
      'Select multiple members to add/remove a community role or batch-graduate New In Town members, or export the filtered table as an Excel-safe CSV.',
    ],
    safetyNotes: [
      'Searching, sorting, viewing charts, and exporting CSVs are 100% read-only and never notify anyone in Discord.',
      'Confidential warning and staff-note counts are automatically hidden from Welcome Wagon volunteers and only visible to Moderators and Admins.',
      'Bulk role updates enforce the same Discord role hierarchy and privileged-role guardrails on every single member and log a summary to your mod-log channel.',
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
    tagline: 'A quick pulse check on your community, waiting room, moderation queue, and background tasks.',
    whatYouCanDo: [
      'Spot members waiting to be approved or ready to graduate from New In Town at a glance.',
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
    tagline: 'Coordinate welcoming newcomers without double-welcoming, run check-ins, manage /roles & Onboarding Census, and graduate members smoothly.',
    whatYouCanDo: [
      'Use Welcome Queue to Claim newcomers so two volunteers never double-welcome the same person, leave handoff notes, Mark Engaged (with Undo + Revert), or Escalate to moderators.',
      'Configure Check-Ins & Quiet to send up to 3 gentle post-approval check-in DMs (honoring member opt-outs) and automatically spot quiet newcomers with 0 messages and 0 XP.',
      'Set up /roles self-assignable role groups and Onboarding Census dropdowns in Self-Roles & Census, post permanent panels to Discord, and inspect anonymized census counts.',
      'Use New In Town, Waiting Room, and History to track graduation progress, approve waiting newcomers, and batch-graduate ready members.',
    ],
    safetyNotes: [
      'Self-assignable roles and Census role mappings automatically block @everyone, managed roles, staff/system/supporter roles, privileged permissions, and roles above the bot.',
      'Check-In DMs include a one-click Pause button that records a GDPR checkin_dms opt-out restriction immediately, and handle closed DMs without retry storms.',
      'Individual Census responses are never displayed in staff analytics — only anonymized aggregate counts — and are fully included in member GDPR exports and deletion.',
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
    tagline: 'Review flags, resolve member appeals, track temporary bans, inspect or void cases, and manage reason templates.',
    whatYouCanDo: [
      'Filter flags and warnings by status, severity (Yellow or Red), target type, channel, or keyword.',
      'Review member appeals in the Appeals tab — conflict-of-interest locks automatically prevent moderators from resolving their own actions.',
      'Track scheduled auto-expiring Temporary Bans, inspect any Moderation Log case for internal staff comments or Case Voiding (/modundo), and maintain reusable Reason Templates.',
      'Click any member name (or use Member Lookup) to open their slide-over Staff Dossier with notes, warnings, timeout, kick, and temp/permanent ban controls.',
    ],
    safetyNotes: [
      'Issuing a Warning, Timeout, Kick, or Ban can optionally send the member a calm private DM and always posts an audit card in your mod-log channel.',
      'Staff Notes and Case Comments are 100% private to moderators and admins and never appear in member exports or DMs.',
      'Overturning an appeal or voiding a case preserves the immutable audit trail while optionally unbanning or lifting an active timeout in Discord.',
    ],
    discordCommands: [
      { cmd: '/yellow & /red', desc: 'Member-usable channel safety flags that anonymously nudge chat and alert moderators' },
      { cmd: '/flags & /resolve-flag', desc: 'Review and resolve open channel flags and member warnings' },
      { cmd: '/dossier @member', desc: 'Open a member profile with quick actions' },
      { cmd: '/warn & /ban [duration_hours]', desc: 'Issue warnings or permanent/temporary bans' },
      { cmd: '/modundo case_id reason', desc: 'Void a case and optionally reverse an active ban/timeout' },
      { cmd: '/appeal submit | status', desc: 'Lets members appeal a case or check appeal status' },
    ],
  },
  'sam-reports': {
    title: 'How Channel Health (SAM) Works',
    tagline: 'Every text channel starts at 100 points and highlights simple fixes that keep the server tidy and welcoming.',
    whatYouCanDo: [
      'Click any channel row to open its full checklist breakdown and see how its score changed over time.',
      'Use filter chips like "Needs Attention" or "Permission Issues" to focus on the few channels that actually need a tune-up.',
      'Export the full table as a CSV spreadsheet for staff meetings, or exclude archival channels in Setup.',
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
    tagline: 'Track All-Time, 7-Day, and 30-Day XP rankings, inspect the immutable XP ledger, tune multipliers & daily caps, and explore Tomato Game boards.',
    whatYouCanDo: [
      'Switch the Server XP Leaderboard between All Time, Last 7 Days, and Last 30 Days, or export the current view as a formula-safe CSV spreadsheet.',
      'Audit every Message, Voice, Reaction, Admin, and System XP change in the append-only XP Audit Ledger (and inside every Member Dossier).',
      'Admins can configure Message, Voice, and Reaction XP rates, per-source UTC daily caps, excluded roles, per-role XP multipliers (highest matching role wins), and two-step seasonal guild resets.',
      'Switch between all 11 Tomato Game leaderboards, including Coins, Perfect Catches, Hit Streaks, and Duel Wins.',
    ],
    safetyNotes: [
      'The XP ledger is append-only at the database level; only GDPR erasure and 90+ day retention sweeps can purge historical rows.',
      'Voice XP skips AFK channels, excluded channels/categories, and channels with fewer than the configured minimum non-bot members to prevent solo farming.',
      'Positive admin XP grants are guarded by a configurable per-member UTC daily award cap (HTTP 429 when exceeded); deductions and resets remain unrestricted.',
    ],
    discordCommands: [
      { cmd: '/rank & /leaderboard [window]', desc: 'Check XP rank, active role multiplier, and All-Time / 7d / 30d rankings' },
      { cmd: '/xp add | set | set-level | reset', desc: 'Adjust server XP with immutable ledger auditing (Admins)' },
      { cmd: '/xp multipliers | ledger | settings', desc: 'Manage role multipliers, inspect member XP ledger, and view active sources (Admins)' },
      { cmd: '/tomato & /tomatoleaderboard', desc: 'Play the Tomato Game and view food-fight rankings in Discord' },
    ],
  },
  'roles-permissions': {
    title: 'How Role Studio & Permissions Work',
    tagline: 'Create, edit, clone, delete, and reorder Discord roles, inspect bot-module links, audit permission conflicts, and manage channel overwrites in one studio.',
    whatYouCanDo: [
      'Use Role Studio (Inventory & Edit) to search and filter live roles, check which bot modules rely on each role, create new roles with WCAG contrast previews, edit base permissions across all 52 Discord flags, clone roles with optional channel overwrite copying, and safely delete unused roles.',
      'Switch to Reorder & Priority inside Role Studio to drag, nudge, jump to top or bottom, normalize tied Discord positions, or apply the Recommended Order so staff rank and cosmetic colors like 🍅 Splatted work cleanly.',
      'Scan the Channel Access Matrix to spot which roles can chat, read-only, or cannot see each channel across every category, or jump straight to a single channel from Channels Studio.',
      'Open Conflict Check to catch Allow-vs-Deny role clashes, Waiting Room leaks, exposed staff log channels, missing prerequisites, and hierarchy issues with one-click fix guidance.',
      'Use the Rules Cascade Visualizer and User Debugger to test multi-role stacks or inspect any member’s live channel permissions, direct member overwrites, and active timeouts safely.',
    ],
    safetyNotes: [
      'Role creation, editing, cloning, and deletion require both Admin dashboard access and live Discord Manage Roles or Administrator permissions. Manage Server alone cannot bypass Discord role ceilings.',
      'In Discord, role hierarchy order controls username color and moderation rank, NOT channel permissions. For channel overwrites, an explicit Allow on any role always overrides an explicit Deny on another role.',
      'Discord prevents the bot and non-owner admins from editing, moving, or deleting roles at or above their own highest role (shown by the Bot Hierarchy Ceiling divider), and locks permission bits outside your combined permission ceiling.',
      'Deleting roles that are linked to bot settings, held by members, or granted high-privilege flags requires exact role-name confirmation and explicit bot-usage acknowledgement. Every change is recorded in the Unified Admin Audit Log and moderation log.',
    ],
    discordCommands: [
      { cmd: '/role hierarchy', desc: 'Inspect live role priority order, tied positions, and Bot Hierarchy Ceiling' },
      { cmd: '/role move <role> <placement>', desc: 'Move a role above/below another role or to top/bottom (Admins)' },
      { cmd: '/role organize [apply]', desc: 'Preview and apply the recommended server role order (Admins)' },
      { cmd: '/splatted', desc: 'See who currently wears the temporary 🍅 Splatted role' },
      { cmd: '/lock & /unlock', desc: 'Temporarily lock or restore a channel in Discord' },
      { cmd: '/xp rewards', desc: 'Review milestone level reward roles' },
    ],
  },
  automod: {
    title: 'How Automod & Raid Shield Work',
    tagline: 'Test anti-evasion automod rules safely in shadow mode, queue rule suggestions for admin review, tune advisory escalation ladders, and activate timed Raid Mode.',
    whatYouCanDo: [
      'Moderators can create, edit, and test Shadow (log-only) rules directly, and both Moderators and Welcome Wagon staff can suggest new Soft or Enforce rules or promotions for Admin review.',
      'Administrators review pending Rule Suggestions to approve and enact live Soft (delete + DM) or Enforce rules, or reject them with feedback.',
      'Define Content (90-day decay) and Conduct (180-day decay) escalation ladders that surface non-overriding recommendations right inside Member Dossiers.',
      'Turn on timed Raid Mode during spam raids to alert staff on new joins and automatically expire after your chosen window.',
    ],
    safetyNotes: [
      'Server staff, administrators, and bot owners are automatically exempt from automod enforcement.',
      'Live Soft and Enforce rule changes require Administrator approval. Enforcing timeout, kick, or ban rules also requires matching Discord permissions.',
      'Regex rules run on Rust’s linear-time finite-automaton engine with a 200-character limit so regexes can never hang the bot.',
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
    tagline: 'Verify member data requests, export member-safe copies, run atomic erasures, and oversee retention sweeps.',
    whatYouCanDo: [
      'Inspect pending data requests (requester IDs are masked in the queue list and revealed only when you inspect a specific request).',
      'Verify the requester’s identity before unlocking Subject Data Exports (JSON/CSV) or running the two-step Preview + Execute Erasure workflow.',
      'Review the salted SHA-256 Compliance Archive of finalized requests and configure the Public Data Request URL shown in timeout, kick, and ban DMs.',
    ],
    safetyNotes: [
      'Subject exports automatically omit internal moderator notes, staff-only fields, and admin DSR notes.',
      'Erasure requests cannot be marked Completed manually — they must run through Execute Permanent Erasure so personal records are actually deleted/anonymized.',
      'Safety warnings and moderation audit logs are retained as legally exempt safety records even after personal data erasure.',
      'Daily retention sweeps verify archive row integrity byte-for-byte before deleting any live finalized DSR row.',
    ],
    discordCommands: [
      { cmd: '/privacy info', desc: 'Shows members what data is stored, their choices, and their rights' },
      { cmd: '/privacy opt-out | opt-in', desc: 'Lets members pause or resume XP, Tomato Game, Q&A, birthday_announcements, or checkin_dms opt-outs' },
      { cmd: '/privacy consent | revoke-consent', desc: 'Lets members manage optional feature consents' },
    ],
  },
  auditLog: {
    title: 'How the Unified Admin Audit Log Works',
    tagline:
      'Review an append-only accountability ledger of administrative actions across server settings, roles, XP, privacy, donations, moderation, automod, onboarding, announcements, community, security, and bot owner controls.',
    whatYouCanDo: [
      'Filter events by category, exact action, source (Dashboard, Discord, System, or API), actor or target Discord user ID, keyword search, and UTC date range.',
      'Click any row or its Details button to open the full event inspector with actor and target identity cards, sanitized structured metadata, and one-click filter pivots.',
      'Click any resolved member name to jump straight into their Staff Dossier without losing your current filters.',
      'Export the currently filtered audit trail as a formula-safe CSV spreadsheet (up to 5,000 rows per download) for reviews and compliance checks.',
    ],
    safetyNotes: [
      'Audit log rows are append-only in PostgreSQL and cannot be edited or deleted by staff. Retention cleanup keeps at least 365 days of history.',
      'Sensitive secrets, tokens, plaintext emails, and private staff note bodies are never recorded in this ledger.',
      'This view is strictly limited to server administrators. Platform-global Bot Owner events only appear when a Bot Owner enables Include Global Owner Events.',
      'Exporting a CSV is itself recorded in the Security category as security.audit_log_exported.',
    ],
    discordCommands: [
      { cmd: '/modlogs', desc: 'Browse moderation cases directly inside Discord' },
      { cmd: '/dossier @member', desc: 'Open a member profile and moderation history in Discord' },
      { cmd: '/xp ledger @member', desc: 'Inspect a member XP ledger right inside Discord (Admins)' },
    ],
  },
  configuration: {
    title: 'Guided Setup Configurator',
    tagline: 'Configure WLMNOP per server — customize the bot nickname, roles, channels, and modules with live Discord previews.',
    whatYouCanDo: [
      'Customize WLMNOP’s Discord server nickname (or reset it back to WLMNOP) independently for each server right from the top card.',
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
};
