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
    subtitle:
      'Set how newcomers add pronouns in the waiting room, protect existing members, and preview rules safely.',
    whatItDoes:
      'When someone joins the server, the bot greets them in your waiting room channel and helps them add pronouns to their nickname. Once their name matches your format, the bot grants your Member role and optional newcomer role.',
    safetyNote:
      'For existing servers, keep Existing Member Policy set to New joins only or run Instant Grandfathering before enabling pronoun enforcement so current members are never locked out.',
  },
  {
    id: 'welcome',
    number: 2,
    shortTitle: 'Welcome Team',
    title: 'Welcome Team & Newcomer Graduations',
    subtitle:
      'Map your welcome helpers and newcomer role, set the graduation message goal, and pick report channels.',
    whatItDoes:
      'Every day, the bot checks which newcomers have chatted enough to feel at home and posts a friendly graduation list for your welcome helpers.',
    safetyNote:
      'Raising or lowering this message goal never removes anyone’s role automatically. Staff always decide who graduates.',
  },
  {
    id: 'moderation',
    number: 3,
    shortTitle: 'Moderation',
    title: 'Moderation Logs, Flags & Restricted Roles',
    subtitle:
      'Pick private staff channels for your mod log and flag alerts, moderator roles, and mute or quarantine roles.',
    whatItDoes:
      'Warnings, timeouts, kicks, bans, channel locks, and note deletions post tidy audit cards to your Moderation Log. Channel flags ping your configured Moderator roles and optional DM recipients.',
    safetyNote:
      'Pick private staff-only channels here, or choose "Let the bot set up..." inside a picker to create one with locked staff overwrites.',
  },
  {
    id: 'leveling',
    number: 4,
    shortTitle: 'Leveling & Flow',
    title: 'Leveling, Games & Busy-Awareness',
    subtitle:
      'Control level-up celebrations, opt-in Tomato Game features, and how the bot adapts when channels get busy.',
    whatItDoes:
      'Members earn XP as they chat and can optionally play the Tomato Game. Solo menus like /rank open privately with a Share button, and Busy-Awareness shrinks passive notifications when rooms move fast.',
    safetyNote:
      'Busy-Awareness never hides moderation flags, channel locks, or onboarding checks. Exempt channels stay in Full Mode at all times.',
  },
  {
    id: 'sam',
    number: 5,
    shortTitle: 'Channel Health',
    title: 'Channel Health (SAM) & Skip List',
    subtitle:
      'Opt into daily channel health appraisals and exclude archive, staff-only, or utility channels.',
    whatItDoes:
      'When enabled, Channel Health checks text channels daily for topics, pins, naming, permissions, and recent activity. Any channel or category listed here is skipped during checks.',
    safetyNote:
      'Excluding a channel only hides it from health reports. It never changes channel permissions or deletes messages.',
  },
  {
    id: 'modules',
    number: 6,
    shortTitle: 'Modules',
    title: 'Optional Feature Modules',
    subtitle:
      'Review readiness for Ask a Mod, Suggestion Box, Community Q&A, Supporters, Birthdays, Goose Events, and XP Rewards.',
    whatItDoes:
      'Every optional module stays independent so your server only turns on the tools it wants. Jump directly to any module to pick existing channels or let the bot create them inline.',
    safetyNote:
      'Optional modules remain safe and quiet until you enable and configure their channels or roles.',
  },
  {
    id: 'ops',
    number: 7,
    shortTitle: 'Review & Finish',
    title: 'Review, Staff Access & Activation',
    subtitle:
      'Verify mapped roles and channels, review signed-in sessions, sync commands, and complete setup.',
    whatItDoes:
      'Summarizes every Discord channel and role linked to this server, lets you sign out old staff sessions, refreshes slash commands, and marks onboarding complete when you are ready.',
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
