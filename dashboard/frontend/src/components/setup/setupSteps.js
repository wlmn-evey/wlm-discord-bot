export const PRONOUN_PRESETS = [
  {
    id: 'parens_or_brackets',
    label: 'Parentheses or brackets (Recommended)',
    example: 'Alex (she/her), Sam [they/them], Kai (she/her, they/them), or Jo (none)',
    regex:
      '(?i)[(\\[]\\s*[a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+(?:(?:\\s*(?:[,&|;+·•](?:\\s*\\b(?:and|or)\\b)?|[-–—]|\\b(?:and|or)\\b)\\s*|\\s+)[a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+)*\\s*[)\\]]',
    legacyRegex: '[(\\[][a-zA-Z]{1,10}(?:\\s*/\\s*[a-zA-Z]{1,10})+[)\\]]',
    hint: 'Name (pronoun/pronoun), Name (any) / Name (none), or Name (she/her, they/them) — brackets [ ] also work',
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
      '(?i)\\(\\s*[a-zA-Z]{2,15}(?:\\s*/\\s*[a-zA-Z]{1,15})*(?:\\s*(?:[,&|;+·•](?:\\s*\\b(?:and|or)\\b)?|[-–—]|\\b(?:and|or)\\b)\\s*[a-zA-Z]{2,15}(?:\\s*/\\s*[a-zA-Z]{1,15})*)*\\s*\\)',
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
    subtitle: 'Set how newcomers add pronouns in the waiting room and test rules safely before saving.',
    whatItDoes:
      'When someone joins the server, the bot greets them in the waiting room and helps them add pronouns to their nickname. Once their name matches your format, the bot automatically grants the Member role and welcomes them to New In Town.',
    safetyNote:
      'Always click "Test Against Real Members" before tightening your pronoun format so existing members are not accidentally sent back to the waiting room during hourly checks.',
  },
  {
    id: 'welcome',
    number: 2,
    shortTitle: 'Welcome Wagon',
    title: 'Welcome Wagon & Graduations',
    subtitle: 'Choose how many messages make someone ready to graduate and where daily suggestions go.',
    whatItDoes:
      'Every day, the bot checks who in New In Town has chatted enough to feel at home and posts a friendly graduation list for your Welcome Wagon helpers.',
    safetyNote:
      'Raising or lowering this message goal never removes anyone’s role automatically. Staff always decide who graduates.',
  },
  {
    id: 'moderation',
    number: 3,
    shortTitle: 'Moderation',
    title: 'Moderation Logs & Flag Alerts',
    subtitle: 'Pick private staff channels for your permanent mod log and live channel-flag alerts.',
    whatItDoes:
      'Warnings, timeouts, kicks, bans, channel locks, and note deletions post tidy audit cards to your Mod Log channel. Channel flags ping staff in your Flag Alerts channel.',
    safetyNote:
      'Pick private staff-only channels here. The live permission badge warns you if the bot cannot view or post in a channel yet.',
  },
  {
    id: 'leveling',
    number: 4,
    shortTitle: 'Leveling & Flow',
    title: 'Leveling, Games & Busy-Awareness',
    subtitle: 'Control level-ups, the temporary Splatted role, and how the bot adapts when channels get busy.',
    whatItDoes:
      'Members earn XP and play the Tomato Game as they chat. Solo menus like /rank and leaderboards open privately with a Share button, and Busy-Awareness automatically shrinks or reacts to passive notifications when conversations speed up.',
    safetyNote:
      'Busy-Awareness never hides moderation flags, channel locks, or onboarding checks. Exempt game channels stay in Full Mode at all times.',
  },
  {
    id: 'sam',
    number: 5,
    shortTitle: 'Channel Health',
    title: 'Channel Health (SAM) Skip List',
    subtitle: 'Exclude archive, staff-only, or utility channels so they do not pull down your health score.',
    whatItDoes:
      'Channel Health checks text channels daily for topics, pins, naming, permissions, and recent activity. Any channel or entire category listed here is skipped during checks.',
    safetyNote:
      'Excluding a channel only hides it from health reports. It never changes channel permissions or deletes messages.',
  },
  {
    id: 'ops',
    number: 6,
    shortTitle: 'Access & Backups',
    title: 'Staff Access, Active Sessions & Backups',
    subtitle: 'Review Discord role mappings, manage signed-in staff sessions, sync commands, and back up your data.',
    whatItDoes:
      'Shows which Discord roles unlock each part of this dashboard, lets you sign out old staff sessions immediately, refreshes slash commands, and downloads a clean database backup.',
    safetyNote:
      'Downloading a backup strips active login cookies automatically so the backup file is safe to archive.',
  },
];

export function evaluateStepReadiness(stepId, form, config, guildMeta) {
  const perm = (cid) => guildMeta.channelPermissionStatus(cid);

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
    const p = perm(form.approval_waiting_room_channel_id);
    if (p === 'missing_view' || p === 'missing_send' || p === 'missing') {
      return { status: 'attention', label: 'Check bot permissions' };
    }
    return { status: 'ready', label: 'Ready' };
  }

  if (stepId === 'welcome') {
    if (!form.welcome_wagon_enabled) {
      return { status: 'optional', label: 'Off (opt-in)' };
    }
    if (!form.welcome_wagon_role_id || !form.welcome_new_in_town_role_id) {
      return { status: 'attention', label: 'Pick WW roles' };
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
    if (!form.mod_log_channel_id && !form.flag_alert_channel_id) {
      return { status: 'optional', label: 'Not assigned yet' };
    }
    return { status: 'ready', label: 'Ready' };
  }

  if (stepId === 'leveling') {
    if (!form.level_up_announcements) {
      return { status: 'ready', label: 'Quiet mode' };
    }
    if (form.level_up_channel_id) {
      const p = perm(form.level_up_channel_id);
      if (['missing', 'missing_view', 'missing_send'].includes(p)) {
        return { status: 'attention', label: 'Permission needed' };
      }
    }
    return { status: 'ready', label: 'Ready' };
  }

  if (stepId === 'sam') {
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
      label: skipped > 0 ? `${skipped} skipped` : 'Scanning all',
    };
  }

  if (stepId === 'ops') {
    if (config?.session_secret_ephemeral) {
      return { status: 'attention', label: 'Temp secret active' };
    }
    return { status: 'ready', label: 'Healthy' };
  }

  return { status: 'optional', label: 'Optional' };
}
