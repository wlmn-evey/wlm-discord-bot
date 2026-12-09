import { isRoleManageableByBot } from '../pickers';
import { normalizeModules, normalizePreflight } from './discoveryUtils';

export const PRONOUN_PRESETS = [
  {
    id: 'parens_or_brackets',
    label: 'Parentheses or brackets (Recommended)',
    example: 'Alex (she/her), Sam [they/them], Kai (she/her, they/them), or Jo (none)',
    regex:
      '(?i)[(\\[]\\s*[a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+(?:(?:\\s*(?:[,&|;+·•](?:\\s*\\b(?:and|or)\\b)?|[-–—]|\\b(?:and|or)\\b)\\s*|\\s+)[a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+)*\\s*[)\\]]',
    legacyRegex: '[(\\[][a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+[)\\]]',
    hint: 'Name (pronoun/pronoun), Name (any) / Name (none), or Name (she/her, they/them). Brackets [ ] also work.',
  },
  {
    id: 'parens_only',
    label: 'Parentheses only',
    example: 'Alex (she/her), Jordan (he/they), Kai (she/her, they/them), or Jo (none)',
    regex:
      '(?i)\\(\\s*[a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+(?:(?:\\s*(?:[,&|;+·•](?:\\s*\\b(?:and|or)\\b)?|[-–—]|\\b(?:and|or)\\b)\\s*|\\s+)[a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+)*\\s*\\)',
    legacyRegex: '\\([a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+\\)',
    hint: 'Name (pronoun/pronoun), Name (any) / Name (none), or Name (she/her, they/them)',
  },
  {
    id: 'any_in_parens',
    label: 'Flexible pronouns in parentheses (allows "any" & "none")',
    example: 'Alex (she/her), Kai (any), Jo (none), Riley (she/her, any)',
    regex:
      '(?i)\\(\\s*[a-zA-Z]{2,15}(?:\\s*/\\s*[a-zA-Z]{1,15})*(?:(?:\\s*(?:[,&|;+·•](?:\\s*\\b(?:and|or)\\b)?|[-–—]|\\b(?:and|or)\\b)\\s*|\\s+)[a-zA-Z]{2,15}(?:\\s*/\\s*[a-zA-Z]{1,15})*)*\\s*\\)',
    legacyRegex: '\\([a-zA-Z]{2,15}(?:\\s*/\\s*[a-zA-Z]{1,15})*\\)',
    hint: 'Name (she/her), Name (any), Name (none), or Name (she/her, they/them)',
  },
];

export const SETUP_STEPS = [
  {
    id: 'onboarding',
    number: 1,
    shortTitle: 'Onboarding',
    title: 'Onboarding & Pronouns',
    requirementLabel: 'Optional, safe to skip',
    requirementTone: 'optional',
    subtitle:
      'Set how newcomers add pronouns in the waiting room, protect existing members, and preview rules safely.',
    whatItDoes:
      'Greets brand-new members in a waiting room channel and gives them quick buttons to add pronouns to their server nickname before entering the rest of the server.',
    howItWorks: [
      'New joins receive your Waiting Room role and see an interactive pronoun button card in your waiting room channel.',
      'Once their nickname matches your chosen format (like Alex (she/her) or Jo (none)), the bot swaps the Waiting Room role for your Approved Member role automatically.',
      'Optional hourly checks catch later nickname edits and stay bounded by your Existing Member Policy plus a built-in circuit breaker.',
    ],
    existingServerTip:
      'Map your existing Member and Waiting Room roles first, leave Existing Member Policy on New joins only, and run Instant Grandfathering (0 Discord calls) so current members stay undisturbed.',
    newServerTip:
      'Leave this off if you do not want a pronoun waiting room, or pick "+ Let the bot set up..." inside any blank dropdown to create #waiting-room and both roles with locked permissions.',
    whatItDoesNotTouch:
      'Never kicks members, never edits staff nicknames, and never demotes existing members while Existing Member Policy is set to New joins only or Audit only.',
    safetyNote:
      'For existing servers, keep Existing Member Policy set to New joins only or run Instant Grandfathering before enabling pronoun enforcement so current members are never locked out.',
  },
  {
    id: 'welcome',
    number: 2,
    shortTitle: 'Welcome Team',
    title: 'Welcome Team & Newcomer Graduations',
    requirementLabel: 'Optional, safe to skip',
    requirementTone: 'optional',
    subtitle:
      'Map your welcome helpers and newcomer role, set the graduation message goal, and pick report channels.',
    whatItDoes:
      'Gives newly approved members a temporary newcomer tag so your welcome helpers can spot them easily, check in, and celebrate when they settle into the community.',
    howItWorks: [
      'Approved newcomers temporarily receive your Newcomer role so welcome helpers know who just arrived.',
      'The bot quietly counts their messages until they reach your graduation message goal (typically 30 to 75 messages).',
      'Once a day, the bot posts a tidy list of ready-to-graduate newcomers in your private helper channel so staff can graduate them with one click.',
    ],
    existingServerTip:
      'Map your existing greeter or welcome team role and newcomer role here. If your server does not use a separate newcomer role, you can safely leave this step turned off.',
    newServerTip:
      'Pick or let the bot create a Welcome Team staff role and a temporary Newcomer role, then assign a private staff channel for daily graduation lists.',
    whatItDoesNotTouch:
      'Raising or lowering the message goal never removes anyone’s role automatically. Staff always decide who graduates and when.',
    safetyNote:
      'Raising or lowering this message goal never removes anyone’s role automatically. Staff always decide who graduates.',
  },
  {
    id: 'moderation',
    number: 3,
    shortTitle: 'Moderation',
    title: 'Moderation Logs, Flags & Restricted Roles',
    requirementLabel: 'Recommended',
    requirementTone: 'recommended',
    subtitle:
      'Pick private staff channels for your mod log and flag alerts, moderator roles, and mute or quarantine roles.',
    whatItDoes:
      'Gives staff actions a tidy private audit trail, routes member /yellow and /red channel safety flags to moderators, and explicitly tracks any mute or quarantine roles.',
    howItWorks: [
      'Warnings, timeouts, kicks, bans, channel locks, and staff note deletions post structured cards to your Moderation Log channel.',
      'When someone raises a /yellow or /red channel safety flag, the bot alerts your Flag Alerts channel, pings Moderator roles, and optionally DMs chosen staff.',
      'Members holding any Restricted, Mute, or Quarantine role you list here are excluded from auto-approval without relying on fragile role-name guessing.',
    ],
    existingServerTip:
      'Bind your existing private #mod-log, staff roles, and any mute or timeout roles already on your server. Missing a flag-alerts room? Create or stage #flag-alerts inline with private staff-only permissions.',
    newServerTip:
      'Choose "+ Let the bot set up..." inside the Moderation Log and Flag Alerts pickers to create private staff-only channels that stay hidden from @everyone from creation.',
    whatItDoesNotTouch:
      'Never exposes private staff channels publicly, never deletes messages automatically, and never locks Server Administrators out of the dashboard.',
    safetyNote:
      'Pick private staff-only channels here, or choose "Let the bot set up..." inside a picker to create one with locked staff overwrites.',
  },
  {
    id: 'leveling',
    number: 4,
    shortTitle: 'Leveling & Flow',
    title: 'Leveling, Games & Busy-Awareness',
    requirementLabel: 'Optional, safe to skip',
    requirementTone: 'optional',
    subtitle:
      'Control level-up celebrations, opt-in Tomato Game features, and how the bot adapts when channels get busy.',
    whatItDoes:
      'Controls optional community engagement: chat XP celebrations, the opt-in Tomato Game, and Busy-Awareness so bot replies shrink calmly during fast-moving conversations.',
    howItWorks: [
      'Chat XP runs quietly in the background unless you turn on public Level-Up Celebrations (which can also be routed to one dedicated channel).',
      'The Tomato Game (/tomato, /basil, /caprese) starts off on newly connected servers until you explicitly opt in here.',
      'Busy-Awareness watches channel speed and automatically switches passive bot cards to compact mode so fast rooms stay easy to read.',
    ],
    existingServerTip:
      'Leave Level-Up Celebrations and Tomato Game off if you want a completely quiet rollout on your established server. XP channel exclusions and role rewards can be tuned later under Community.',
    newServerTip:
      'Start quiet or point Level-Up Celebrations to a dedicated #level-ups channel so chat stays uncluttered.',
    whatItDoesNotTouch:
      'Busy-Awareness never hides moderation flags, channel locks, or onboarding checks. Exempt channels and categories stay in Full Mode at all times.',
    safetyNote:
      'Busy-Awareness never hides moderation flags, channel locks, or onboarding checks. Exempt channels stay in Full Mode at all times.',
  },
  {
    id: 'sam',
    number: 5,
    shortTitle: 'Channel Health',
    title: 'Channel Health (SAM) & Skip List',
    requirementLabel: 'Optional, safe to skip',
    requirementTone: 'optional',
    subtitle:
      'Opt into daily channel health appraisals and exclude archive, staff-only, or utility channels.',
    whatItDoes:
      'Runs an optional daily read-only check across your community text channels (topics, pins, clarity, and recent activity) and can post a periodic digest for staff.',
    howItWorks: [
      'When enabled, SAM checks non-excluded text channels once a day and displays trends in your Channel Health page.',
      'Emoji-prefixed channel names (like 💬-general) and announcement channels are handled cleanly without false penalties.',
      'Any channel or entire category placed in your Skip List is ignored so archive, staff, or bot-log rooms never skew health scores.',
    ],
    existingServerTip:
      'Add your Archives, Staff, and utility categories to the Skip List before enabling SAM so daily digests focus strictly on active community rooms.',
    newServerTip:
      'Leave SAM off while your server is still small, or enable Weekly digests once you have active community channels.',
    whatItDoesNotTouch:
      'Strictly read-only on Discord channels. Excluding a channel only hides it from health reports and never changes permissions or deletes messages.',
    safetyNote:
      'Excluding a channel only hides it from health reports. It never changes channel permissions or deletes messages.',
  },
  {
    id: 'modules',
    number: 6,
    shortTitle: 'Modules',
    title: 'Optional Feature Modules',
    requirementLabel: 'Optional, safe to skip',
    requirementTone: 'optional',
    subtitle:
      'Review readiness for Ask a Mod, Suggestion Box, Community Q&A, Supporters, Birthdays, Goose Events, and XP Rewards.',
    whatItDoes:
      'Your directory for independent community tools like Ask a Mod private threads, Suggestion Box, Community Q&A forums, Supporters, Birthdays, Goose Events, and XP Role Rewards.',
    howItWorks: [
      'Every module starts off until you open its settings page and map (or let the bot create) its dedicated channels and roles.',
      'Each module page uses the same searchable pickers with inline bot setup and respects Rehearsal Mode automatically.',
      'Configure only the modules your community wants right now, or skip this step and turn them on later whenever needed.',
    ],
    existingServerTip:
      'Ideal for phased rollouts on an established server: finish core safety and onboarding first, then turn on Ask a Mod, Q&A, or Suggestions one at a time.',
    newServerTip:
      'Every module picker can create its own Forum channel, private thread host, or supporter role with one click when you are ready.',
    whatItDoesNotTouch:
      'Unused modules stay hidden from /help and completely silent in Discord until you enable and configure them.',
    safetyNote:
      'Optional modules remain safe and quiet until you enable and configure their channels or roles.',
  },
  {
    id: 'ops',
    number: 7,
    shortTitle: 'Review & Finish',
    title: 'Review, Staff Access & Activation',
    requirementLabel: 'Final review',
    requirementTone: 'final',
    subtitle:
      'Verify mapped roles and channels, review signed-in sessions, sync commands, and complete setup.',
    whatItDoes:
      'Shows a complete summary of every mapped channel and role on your server, lets you check active staff dashboard sessions or refresh slash commands, and marks initial setup done.',
    howItWorks: [
      'Scan the Mapped Channels & Roles summary below to verify every slot points to the right Discord channel, role, or staged Rehearsal item.',
      'Use Sync Slash Commands if Discord has not refreshed newly enabled commands yet, or review active staff sessions.',
      'Click Complete Setup & Open Dashboard (or open Rehearsal Studio to run a final 2,500-member simulation and Go Live when ready).',
    ],
    existingServerTip:
      'If Rehearsal Mode is active, completing setup keeps automated bot actions quiet until you confirm Go Live in Rehearsal Studio.',
    newServerTip:
      'After completing setup, you can return to Setup & Settings anytime from the sidebar to add modules or adjust channels and roles.',
    whatItDoesNotTouch:
      'Completing setup only unlocks your default dashboard landing view. It never deletes data or prevents future edits.',
    safetyNote:
      'Completing setup only marks this server as ready on the dashboard. You can return here anytime to adjust channels, roles, or modules.',
  },
];

function checkRoleIssue(roleId, guildMeta, { mustBeManageable = false } = {}) {
  if (!roleId) return null;
  if (!guildMeta?.botConnected) return null;
  const role = guildMeta.getRole?.(roleId);
  if (!role) return 'Role missing in Discord';
  if (mustBeManageable && !isRoleManageableByBot(role, guildMeta.botTopPosition)) {
    return 'Role sits above bot';
  }
  return null;
}

export function evaluateStepReadiness(
  stepId,
  form,
  config,
  guildMeta,
  discovery = null,
  activeGuild = null
) {
  const perm = (cid, reqs = ['view', 'send']) =>
    guildMeta?.channelPermissionStatus
      ? guildMeta.channelPermissionStatus(cid, reqs)
      : 'unassigned';

  if (stepId === 'onboarding') {
    if (!form.approval_enabled) {
      return { status: 'optional', label: 'Off (opt-in)' };
    }
    if (
      !form.approval_waiting_room_channel_id ||
      !form.approval_unapproved_role_id ||
      !form.approval_member_role_id
    ) {
      return { status: 'attention', label: 'Finish role/channel' };
    }
    if (form.approval_unapproved_role_id === form.approval_member_role_id) {
      return { status: 'attention', label: 'Role collision' };
    }
    const p = perm(form.approval_waiting_room_channel_id, ['view', 'send', 'embed_links']);
    if (p !== 'ok' && p !== 'offline' && p !== 'unassigned') {
      return { status: 'attention', label: 'Check channel perms' };
    }
    const unapprovedIssue = checkRoleIssue(form.approval_unapproved_role_id, guildMeta, {
      mustBeManageable: true,
    });
    const memberIssue = checkRoleIssue(form.approval_member_role_id, guildMeta, {
      mustBeManageable: true,
    });
    if (unapprovedIssue || memberIssue) {
      return { status: 'attention', label: unapprovedIssue || memberIssue };
    }
    const preflight = normalizePreflight(discovery, guildMeta);
    if (
      form.approval_existing_member_policy === 'enforce_all' &&
      !form.approval_grandfathered_before &&
      preflight.humanMembers >= 25
    ) {
      return { status: 'attention', label: 'Review existing members' };
    }
    return { status: 'ready', label: 'Ready' };
  }

  if (stepId === 'welcome') {
    if (!form.welcome_wagon_enabled) {
      return { status: 'optional', label: 'Off (opt-in)' };
    }
    if (!form.welcome_wagon_role_id || !form.welcome_new_in_town_role_id) {
      return { status: 'attention', label: 'Pick welcome roles' };
    }
    if (form.welcome_wagon_role_id === form.welcome_new_in_town_role_id) {
      return { status: 'attention', label: 'Role collision' };
    }
    const newcomerIssue = checkRoleIssue(form.welcome_new_in_town_role_id, guildMeta, {
      mustBeManageable: true,
    });
    const teamIssue = checkRoleIssue(form.welcome_wagon_role_id, guildMeta, {
      mustBeManageable: false,
    });
    if (newcomerIssue || teamIssue) {
      return { status: 'attention', label: newcomerIssue || teamIssue };
    }
    const reportPerm = perm(form.welcome_wagon_report_channel_id);
    const celebPerm = perm(form.welcome_celebration_channel_id);
    if (
      ['missing', 'missing_view', 'missing_send'].includes(reportPerm) ||
      ['missing', 'missing_view', 'missing_send'].includes(celebPerm)
    ) {
      return { status: 'attention', label: 'Permission needed' };
    }
    if (!form.welcome_wagon_report_channel_id) {
      return { status: 'optional', label: 'Optional channel' };
    }
    return { status: 'ready', label: 'Ready' };
  }

  if (stepId === 'moderation') {
    const modPerm = perm(form.mod_log_channel_id);
    const flagPerm = perm(form.flag_alert_channel_id);
    if (
      ['missing', 'missing_view', 'missing_send'].includes(modPerm) ||
      ['missing', 'missing_view', 'missing_send'].includes(flagPerm)
    ) {
      return { status: 'attention', label: 'Permission needed' };
    }
    const hasModChannel = Boolean(form.mod_log_channel_id || form.flag_alert_channel_id);
    const hasModRoles = Array.isArray(form.flag_moderator_role_ids) && form.flag_moderator_role_ids.length > 0;
    if (!hasModChannel && !hasModRoles) {
      return { status: 'optional', label: 'Not configured' };
    }
    return { status: 'ready', label: 'Ready' };
  }

  if (stepId === 'leveling') {
    if (form.level_up_announcements && form.level_up_channel_id) {
      const p = perm(form.level_up_channel_id);
      if (['missing', 'missing_view', 'missing_send'].includes(p)) {
        return { status: 'attention', label: 'Permission needed' };
      }
    }
    if (
      form.tomato_enabled &&
      form.tomato_splatted_role_id &&
      form.tomato_splatted_role_id !== 'auto' &&
      form.tomato_splatted_role_id !== '__disabled__'
    ) {
      const splatIssue = checkRoleIssue(form.tomato_splatted_role_id, guildMeta, {
        mustBeManageable: true,
      });
      if (splatIssue) {
        return { status: 'attention', label: splatIssue };
      }
    }
    if (!form.level_up_announcements && !form.tomato_enabled) {
      return { status: 'optional', label: 'Quiet defaults' };
    }
    return { status: 'ready', label: 'Configured' };
  }

  if (stepId === 'sam') {
    if (!form.sam_enabled) {
      return { status: 'optional', label: 'Off (opt-in)' };
    }
    const cadenceEnabled = Boolean(form.sam_digest_cadence && form.sam_digest_cadence !== 'off');
    if (form.sam_report_channel_id) {
      const digestPerm = perm(form.sam_report_channel_id);
      if (['missing', 'missing_view', 'missing_send'].includes(digestPerm)) {
        return { status: 'attention', label: 'Digest permission needed' };
      }
    } else if (cadenceEnabled) {
      return { status: 'attention', label: 'Digest channel needed' };
    }
    const skipped =
      (form.sam_excluded_channel_ids?.length || 0) + (form.sam_excluded_category_ids?.length || 0);
    return {
      status: 'ready',
      label: skipped > 0 ? `${skipped} skipped` : 'Active',
    };
  }

  if (stepId === 'modules') {
    const mods = normalizeModules(discovery, guildMeta?.guildId, activeGuild);
    const needsSetup = mods.filter((m) => m.status === 'needs_setup').length;
    const configured = mods.filter((m) => m.status === 'configured').length;
    if (needsSetup > 0) {
      return { status: 'attention', label: `${needsSetup} need setup` };
    }
    if (configured > 0) {
      return { status: 'ready', label: `${configured} active` };
    }
    return { status: 'optional', label: 'Optional' };
  }

  if (stepId === 'ops') {
    if (config?.session_secret_ephemeral) {
      return { status: 'attention', label: 'Temp secret active' };
    }
    if (activeGuild && !activeGuild.setup_completed && !config?.updated_at) {
      return { status: 'optional', label: 'Review & finish' };
    }
    if (!activeGuild && !config?.updated_at) {
      return { status: 'optional', label: 'Review & finish' };
    }
    return { status: 'ready', label: 'Ready' };
  }

  return { status: 'optional', label: 'Optional' };
}
