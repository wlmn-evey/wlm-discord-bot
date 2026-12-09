import { SANDBOX_BOT_NAME, SANDBOX_GUILD_ID } from './constants';
import { SANDBOX_IDS } from './sandboxFixtures';

/**
 * Normalize a channel or role name identically to `normalize_entity_slug` in
 * `src/api/routes/onboarding_setup.rs`.
 */
export function normalizeEntitySlug(raw) {
  return String(raw || '')
    .toLowerCase()
    .replace(/[-_\s/|│┃・•·»«:.]+/g, '-')
    .replace(/[^a-z0-9-]/g, '')
    .replace(/-{2,}/g, '-')
    .replace(/^-+|-+$/g, '');
}

/**
 * Normalize a Discord text/forum/news channel name.
 */
export function normalizeChannelName(raw, kind = 'text') {
  const trimmed = String(raw || '').trim();
  if (!trimmed) return '';
  if (kind === 'category' || kind === 'voice' || kind === 'stage') {
    return trimmed.slice(0, 100);
  }
  return trimmed
    .toLowerCase()
    .replace(/^#+/, '')
    .replace(/\s+/g, '-')
    .replace(/[^a-z0-9-_]/g, '')
    .replace(/-{2,}/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 100);
}

/**
 * Compile a pronoun regex safely and check a nickname against the server's
 * pronoun policy (including `(none)` and `(any)` shorthand support).
 */
export function compilePronounRegex(pattern) {
  const trimmed = String(pattern || '').trim();
  if (!trimmed || trimmed.length > 256) {
    return { valid: false, error: 'Pronoun pattern must be between 1 and 256 characters.' };
  }
  try {
    const regex = new RegExp(trimmed, 'i');
    return { valid: true, regex };
  } catch {
    return {
      valid: false,
      error: 'That pronoun pattern is not valid. Check for unclosed parentheses or brackets.',
    };
  }
}

export function matchesPronounPolicy(displayName, regex) {
  const text = String(displayName || '').trim();
  if (!text) return false;
  if (regex && regex.test(text)) return true;
  if (/\(\s*(?:any|none|ask|no pronouns)\s*\)/i.test(text)) return true;
  return false;
}

/**
 * Compute bot top role info & hierarchy metrics from the current sandbox state.
 */
export function computeBotHierarchy(state) {
  const botRole =
    state.roles.find((r) => r.id === SANDBOX_IDS.ROLE_BOT) ||
    state.roles.find((r) => r.managed) ||
    null;
  const botTopRolePosition = botRole ? Number(botRole.position) : 1;
  const botTopRoleId = botRole ? String(botRole.id) : null;

  const rolesAboveBot = state.roles
    .filter(
      (r) =>
        !r.managed &&
        !r.is_everyone &&
        String(r.id) !== SANDBOX_GUILD_ID &&
        Number(r.position) >= botTopRolePosition
    )
    .sort((a, b) => Number(b.position) - Number(a.position));

  return {
    botTopRolePosition,
    botTopRoleId,
    botTopRoleName: botRole?.name || SANDBOX_BOT_NAME,
    botCeilingCompressed: botTopRolePosition <= 1,
    rolesAboveBotCount: rolesAboveBot.length,
    rolesAboveBotSample: rolesAboveBot.slice(0, 5).map((r) => r.name),
  };
}

/**
 * Build plain-English overwrite / permission summaries for staged items.
 */
export function buildStagedPermissionSummary(actionType, payload = {}, state = null) {
  if (actionType === 'create_role') {
    const lines = [
      'Zero elevated moderation or administrator permissions',
      'Positioned safely below @Community Bot so the bot can assign it automatically',
    ];
    if (payload.hoist) lines.push('Displayed separately in the Discord member list');
    if (payload.mentionable) lines.push('Mentionable by community members');
    return lines;
  }

  if (actionType === 'create_category') {
    if (payload.private_to_staff || payload.privacy_preset === 'staff_only') {
      return [
        '@everyone: Deny View Channel',
        'Staff roles & @Community Bot: Allow View Channel and Send Messages',
      ];
    }
    return [
      '@everyone: Inherit standard server visibility',
      '@Community Bot: Allow View Channel, Send Messages, and Embed Links',
    ];
  }

  if (actionType === 'post_panel') {
    return [
      'Posts interactive Discord button panel after channel creation',
      'Zero Discord messages sent until you confirm Go Live',
    ];
  }

  const preset = payload.privacy_preset || 'inherit_category';
  const roleName = (id, fallback) => {
    if (!id || !state) return fallback;
    const real = state.roles.find((r) => String(r.id) === String(id));
    if (real) return `@${real.name}`;
    const staged = state.stagedActions.find(
      (a) => a.synthetic_id === String(id) || `staged:${a.id}` === String(id)
    );
    if (staged) {
      const clean = String(staged.display_name || '').replace(/^@+/, '').trim();
      return clean ? `@${clean}` : fallback;
    }
    return fallback;
  };

  switch (preset) {
    case 'staff_only':
      return [
        '@everyone: Deny View Channel',
        'Staff roles: Allow View Channel, Send Messages, Read Message History',
        '@Community Bot: Allow View Channel, Send Messages, Embed Links, Manage Threads',
      ];
    case 'waiting_room_gated': {
      const waitLabel = roleName(payload.unapproved_role_id, '@Waiting');
      const memberLabel = roleName(payload.member_role_id, '@Member');
      return [
        '@everyone: Deny View Channel',
        `${waitLabel}: Allow View Channel and Read Message History`,
        `${memberLabel}: Deny View Channel once approved`,
        '@Community Bot: Allow View Channel, Send Messages, Embed Links',
      ];
    }
    case 'public_readonly':
      return [
        '@everyone: Allow View Channel and Read Message History; Deny Send Messages',
        'Staff roles & @Community Bot: Allow Send Messages, Embed Links, Manage Threads',
      ];
    case 'public_chat':
      return [
        '@everyone: Allow View Channel, Send Messages, Read Message History',
        '@Community Bot: Allow View Channel, Send Messages, Embed Links',
      ];
    case 'inherit_category':
    default:
      return [
        'Inherits permission overwrites from parent category',
        '@Community Bot: Explicit View Channel and Send Messages ensured',
      ];
  }
}

export function buildStagedPreviewSummary(actionType, displayName, payload = {}, state = null) {
  if (actionType === 'create_role') {
    const cleanRole = String(displayName || '').replace(/^@+/, '').trim();
    return `Creates role @${cleanRole} below @Community Bot with zero elevated permissions.`;
  }
  if (actionType === 'create_category') {
    const priv =
      payload.private_to_staff || payload.privacy_preset === 'staff_only'
        ? 'private staff category'
        : 'community category';
    return `Creates ${priv} "${displayName}".`;
  }
  if (actionType === 'post_panel') {
    return `Posts starter interactive panel in ${displayName}.`;
  }

  const kindLabel =
    payload.kind === 'forum'
      ? 'forum channel'
      : payload.kind === 'news'
        ? 'announcement channel'
        : 'text channel';
  let parentName = '';
  if (payload.create_parent_category?.name) {
    parentName = ` under new category "${payload.create_parent_category.name}"`;
  } else if (payload.parent_id && state) {
    const parent = state.channels.find((c) => String(c.id) === String(payload.parent_id));
    const stagedCat = state.stagedActions.find(
      (a) => a.synthetic_id === String(payload.parent_id) || a.id === String(payload.parent_id)
    );
    const resolved = parent?.name || stagedCat?.display_name;
    if (resolved) parentName = ` under "${resolved}"`;
  }
  const privacyText =
    payload.privacy_preset === 'staff_only'
      ? 'private staff '
      : payload.privacy_preset === 'waiting_room_gated'
        ? 'waiting-room gated '
        : payload.privacy_preset === 'public_readonly'
          ? 'read-only '
          : '';
  const cleanChannel = String(displayName || '').replace(/^#+/, '').trim();
  const panelSuffix = payload.post_initial_panel ? ' and posts starter panel' : '';
  return `Creates ${privacyText}${kindLabel} #${cleanChannel}${parentName}${panelSuffix}.`;
}

// ── Discovery Scoring Engine (mirrors src/api/routes/onboarding_setup.rs) ────

const CHANNEL_DISCOVERY_RULES = [
  {
    key: 'approval_waiting_room_channel_id',
    exact: ['waiting-room', 'waitingroom', 'lobby', 'entry', 'verify', 'verification'],
    tokens: ['waiting', 'verify', 'lobby', 'pronoun'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: null,
  },
  {
    key: 'welcome_wagon_report_channel_id',
    exact: ['welcome-wagon', 'welcome-wagon-reports', 'welcome-reports', 'welcomers', 'welcome-team'],
    tokens: ['welcome-wagon', 'welcomer', 'welcome-team', 'welcome-chat'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: true,
  },
  {
    key: 'welcome_celebration_channel_id',
    exact: ['introductions', 'intros', 'welcome', 'welcomes', 'celebrations', 'new-members'],
    tokens: ['intro', 'welcome', 'celebrat', 'graduat'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: false,
  },
  {
    key: 'mod_log_channel_id',
    exact: ['mod-log', 'mod-logs', 'modlog', 'audit-log', 'moderation-log', 'staff-log'],
    tokens: ['mod-log', 'modlog', 'audit-log', 'staff-log'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: true,
  },
  {
    key: 'flag_alert_channel_id',
    exact: ['flag-alerts', 'safety-alerts', 'mod-alerts', 'reports', 'flags', 'staff-alerts'],
    tokens: ['flag-alert', 'safety-alert', 'mod-alert', 'staff-alert'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: true,
  },
  {
    key: 'level_up_channel_id',
    exact: ['level-ups', 'level-up', 'levelups', 'levels', 'xp', 'rank'],
    tokens: ['level-up', 'levels', 'xp'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: false,
  },
  {
    key: 'sam_report_channel_id',
    exact: ['sam-reports', 'sam-digest', 'channel-health', 'staff-digest', 'staff-chat'],
    tokens: ['sam', 'digest', 'health', 'staff-chat'],
    kinds: ['text', 'news'],
    preferredKind: 'text',
    expectPrivate: true,
  },
  {
    key: 'qa_default_forum_channel_id',
    exact: ['community-qa', 'qa', 'q-and-a', 'questions', 'help-forum'],
    tokens: ['community-qa', 'q-and-a', 'question', 'help-forum'],
    kinds: ['forum', 'text'],
    preferredKind: 'forum',
    expectPrivate: false,
  },
  {
    key: 'suggestion_board_channel_id',
    exact: ['suggestions', 'suggestion-box', 'feedback', 'ideas', 'feature-requests'],
    tokens: ['suggest', 'feedback', 'idea'],
    kinds: ['forum', 'text', 'news'],
    preferredKind: 'forum',
    expectPrivate: false,
  },
  {
    key: 'ask_mod_parent_channel_id',
    exact: ['ask-a-mod', 'ask-mod', 'contact-staff', 'modmail', 'support-desk', 'tickets'],
    tokens: ['ask-a-mod', 'ask-mod', 'modmail', 'contact-staff', 'ticket'],
    kinds: ['text'],
    preferredKind: 'text',
    expectPrivate: false,
  },
];

const ROLE_DISCOVERY_RULES = [
  {
    key: 'approval_unapproved_role_id',
    multi: false,
    exact: ['unapproved', 'waiting-room', 'waiting', 'unverified', 'pending', 'lobby'],
    tokens: ['unapproved', 'waiting', 'unverified', 'pending'],
    preferStaff: false,
    preferHighCoverage: false,
  },
  {
    key: 'approval_member_role_id',
    multi: false,
    exact: ['member', 'members', 'approved', 'approved-member', 'verified', 'community-member'],
    tokens: ['member', 'approved', 'verified'],
    preferStaff: false,
    preferHighCoverage: true,
  },
  {
    key: 'welcome_wagon_role_id',
    multi: false,
    exact: ['welcome-wagon', 'welcomer', 'welcomers', 'greeter', 'greeters', 'welcome-team'],
    tokens: ['welcome-wagon', 'welcomer', 'greeter', 'welcome-team'],
    preferStaff: null,
    preferHighCoverage: false,
  },
  {
    key: 'welcome_new_in_town_role_id',
    multi: false,
    exact: ['new-in-town', 'newcomer', 'newcomers', 'new-member', 'fresh-face', 'fresh-faces'],
    tokens: ['new-in-town', 'newcomer', 'fresh', 'newbie'],
    preferStaff: false,
    preferHighCoverage: false,
  },
  {
    key: 'flag_moderator_role_ids',
    multi: true,
    exact: ['moderator', 'moderators', 'mod', 'mods', 'staff', 'admin', 'admins'],
    tokens: ['mod', 'staff', 'admin', 'safety'],
    preferStaff: true,
    preferHighCoverage: false,
  },
  {
    key: 'donation_supporter_role_id',
    multi: false,
    exact: ['supporter', 'supporters', 'donor', 'donors', 'patron', 'sponsor'],
    tokens: ['supporter', 'donor', 'patron'],
    preferStaff: false,
    preferHighCoverage: false,
  },
  {
    key: 'restricted_role_ids',
    multi: true,
    exact: ['muted', 'mute', 'restricted', 'timeout', 'timed-out', 'jailed', 'quarantine'],
    tokens: ['muted', 'restricted', 'quarantine', 'jailed', 'silenced', 'timeout'],
    preferStaff: false,
    preferHighCoverage: false,
  },
];

function scoreConfidence(score) {
  if (score >= 85) return 'high';
  if (score >= 55) return 'medium';
  return 'low';
}

export function computeSandboxDiscovery(state) {
  const hierarchy = computeBotHierarchy(state);
  const cfg = state.config;
  const humanMembers = state.memberStats.human_members;
  const suggestions = {};

  for (const rule of CHANNEL_DISCOVERY_RULES) {
    const candidates = [];
    for (const ch of state.channels) {
      if (!rule.kinds.includes(ch.kind)) continue;
      const slug = normalizeEntitySlug(ch.name);
      if (!slug) continue;

      let score = 0;
      const reasons = [];
      const exactMatch = rule.exact.find((s) => s === slug);
      if (exactMatch) {
        score += 95;
        reasons.push(`matches '${exactMatch}'`);
      } else {
        const tok = rule.tokens.find((t) => slug.includes(t));
        if (tok) {
          score += 62;
          reasons.push(`name contains '${tok}'`);
        }
      }
      if (score === 0) continue;

      if (rule.preferredKind) {
        if (ch.kind === rule.preferredKind) {
          score += 15;
          if (rule.preferredKind === 'forum') reasons.push('forum channel');
        } else {
          score -= 10;
        }
      }
      if (rule.expectPrivate !== null) {
        if (Boolean(ch.is_private) === rule.expectPrivate) {
          score += rule.expectPrivate ? 18 : 8;
          reasons.push(rule.expectPrivate ? 'private to staff' : 'public channel');
        } else if (rule.expectPrivate) {
          score -= 15;
        }
      }
      const manageable = Boolean(ch.bot_can_view && (ch.kind === 'forum' || ch.bot_can_send));
      score += manageable ? 5 : -12;

      if (score >= 35) {
        candidates.push({
          id: String(ch.id),
          name: ch.name,
          confidence: scoreConfidence(score),
          score,
          reason: reasons.join(', '),
          manageable,
          kind: ch.kind,
        });
      }
    }

    candidates.sort((a, b) => b.score - a.score || a.name.localeCompare(b.name));
    const currentId = cfg[rule.key] ? String(cfg[rule.key]) : null;
    const top = candidates[0] || null;

    suggestions[rule.key] = {
      entity_type: 'channel',
      multi: false,
      current_id: currentId,
      current_ids: [],
      status: currentId ? 'already_bound' : top ? 'suggested' : 'missing',
      top_suggestion: top,
      candidates: candidates.slice(0, 3),
    };
  }

  for (const rule of ROLE_DISCOVERY_RULES) {
    const candidates = [];
    for (const role of state.roles) {
      if (role.managed || role.is_everyone || String(role.id) === SANDBOX_GUILD_ID) continue;
      const slug = normalizeEntitySlug(role.name);
      if (!slug) continue;

      let score = 0;
      const reasons = [];
      const exactMatch = rule.exact.find((s) => s === slug);
      if (exactMatch) {
        score += 92;
        reasons.push(`matches '@${exactMatch}'`);
      } else {
        const tok = rule.tokens.find((t) => slug === t || slug.split('-').includes(t) || slug.includes(t));
        // Prevent benign "mute-pings" from false-matching "mute" (mirrors backend safety)
        if (tok && !(rule.key === 'restricted_role_ids' && slug === 'mute-pings')) {
          score += 62;
          reasons.push(`name contains '${tok}'`);
        }
      }
      if (score === 0) continue;

      if (rule.preferStaff === true && role.is_staff) {
        score += 18;
        reasons.push('staff role');
      } else if (rule.preferStaff === false && role.is_staff) {
        score -= 30;
      }

      const coverage = humanMembers > 0 ? Number(role.member_count || 0) / humanMembers : 0;
      if (rule.preferHighCoverage && coverage >= 0.4) {
        score += 20;
        reasons.push(`${Math.round(coverage * 100)}% of members`);
      }

      const manageable = Number(role.position) < hierarchy.botTopRolePosition;
      if (!manageable) {
        reasons.push('above bot role');
      }

      if (score >= 40) {
        candidates.push({
          id: String(role.id),
          name: role.name,
          confidence: scoreConfidence(score),
          score,
          reason: reasons.join(', '),
          manageable,
          member_count: Number(role.member_count || 0),
        });
      }
    }

    candidates.sort((a, b) => b.score - a.score || a.name.localeCompare(b.name));
    const currentSingle = !rule.multi && cfg[rule.key] ? String(cfg[rule.key]) : null;
    const currentMulti = rule.multi && Array.isArray(cfg[rule.key]) ? cfg[rule.key].map(String) : [];
    const top = candidates[0] || null;
    const isBound = rule.multi ? currentMulti.length > 0 : Boolean(currentSingle);

    suggestions[rule.key] = {
      entity_type: 'role',
      multi: rule.multi,
      current_id: currentSingle,
      current_ids: currentMulti,
      status: isBound ? 'already_bound' : top ? 'suggested' : 'missing',
      top_suggestion: top,
      candidates: candidates.slice(0, 3),
    };
  }

  const candidateMemberRoleId =
    cfg.approval_member_role_id ||
    suggestions.approval_member_role_id?.top_suggestion?.id ||
    SANDBOX_IDS.ROLE_MEMBER;
  const candidateMemberRole = state.roles.find((r) => String(r.id) === String(candidateMemberRoleId));

  const modules = [
    {
      key: 'ask_mod',
      label: 'Ask a Mod',
      enabled: Boolean(state.modules.askMod.enabled),
      configured: Boolean(state.modules.askMod.parent_channel_id),
      ready: Boolean(state.modules.askMod.enabled && state.modules.askMod.parent_channel_id),
      issues: state.modules.askMod.parent_channel_id ? [] : ['No #ask-a-mod host channel yet'],
    },
    {
      key: 'suggestions',
      label: 'Suggestion Box',
      enabled: Boolean(state.modules.suggestions.enabled),
      configured: Boolean(state.modules.suggestions.board_channel_id),
      ready: Boolean(state.modules.suggestions.enabled && state.modules.suggestions.board_channel_id),
      issues: state.modules.suggestions.board_channel_id ? [] : ['No #suggestions board channel yet'],
    },
    {
      key: 'qa',
      label: 'Community Q&A',
      enabled: Boolean(state.modules.qa.enabled),
      configured: Boolean(state.modules.qa.default_forum_channel_id),
      ready: Boolean(state.modules.qa.enabled && state.modules.qa.default_forum_channel_id),
      issues: state.modules.qa.default_forum_channel_id ? [] : ['No Q&A Forum channel yet'],
    },
    {
      key: 'donations',
      label: 'Supporters & Donations',
      enabled: Boolean(state.modules.donations.enabled),
      configured: Boolean(state.modules.donations.supporter_role_id),
      ready: Boolean(state.modules.donations.enabled && state.modules.donations.supporter_role_id),
      issues: [],
    },
    {
      key: 'welcome_extras',
      label: 'Self-Roles, Census & Check-Ins',
      enabled: true,
      configured: true,
      ready: true,
      issues: [],
    },
    {
      key: 'goose',
      label: 'Goose Events',
      enabled: Boolean(state.modules.goose.enabled),
      configured: Boolean(state.modules.goose.channel_id),
      ready: Boolean(state.modules.goose.enabled && state.modules.goose.channel_id),
      issues: [],
    },
    {
      key: 'announcements',
      label: 'Birthdays & Announcements',
      enabled: Boolean(state.modules.announcements.birthday_enabled),
      configured: Boolean(state.modules.announcements.birthday_channel_id),
      ready: Boolean(
        state.modules.announcements.birthday_enabled && state.modules.announcements.birthday_channel_id
      ),
      issues: [],
    },
    {
      key: 'xp_rewards',
      label: 'XP Exclusions & Level Rewards',
      enabled: true,
      configured: true,
      ready: true,
      issues: [],
    },
  ];

  return {
    guild_id: SANDBOX_GUILD_ID,
    guild_name: state.guild.guild_name,
    setup_completed: Boolean(state.config.setup_completed),
    onboarding_mode: state.config.onboarding_mode || 'existing_server',
    rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
    rehearsal_started_at: state.rehearsal.rehearsal_started_at,
    preflight: {
      guild_size_class: 'large',
      total_members: state.memberStats.total_members,
      human_members: state.memberStats.human_members,
      cached_members: state.memberStats.total_members,
      staff_members: state.memberStats.staff_members,
      has_community: Boolean(state.guild.has_community),
      has_news_feature: Boolean(state.guild.has_news_feature),
      bot_top_role_position: hierarchy.botTopRolePosition,
      bot_top_role_id: hierarchy.botTopRoleId,
      bot_ceiling_compressed: hierarchy.botCeilingCompressed,
      roles_above_bot_count: hierarchy.rolesAboveBotCount,
      roles_above_bot_sample: hierarchy.rolesAboveBotSample,
      permissions: { ...state.guild.bot_permissions },
      missing_permissions: [],
      reinvite_url: null,
    },
    suggestions,
    member_impact: {
      candidate_member_role_id: candidateMemberRoleId ? String(candidateMemberRoleId) : null,
      candidate_member_role_name: candidateMemberRole?.name || 'Member',
      holding_member_role: state.memberStats.holding_member_role,
      missing_member_role_non_staff: state.memberStats.missing_member_role_non_staff,
      matching_pronoun_regex: state.memberStats.matching_pronoun_regex,
      missing_pronoun_regex: state.memberStats.missing_pronoun_regex,
      approval_grandfathered_before: state.config.approval_grandfathered_before,
      approval_existing_member_policy:
        state.config.approval_existing_member_policy || 'new_joins_only',
    },
    modules,
  };
}

// ── 2,500-Member Sweep Dry-Run Simulator ─────────────────────────────────────

function resolveRoleName(state, roleId, fallback) {
  if (!roleId) return fallback;
  const r = state.roles.find((x) => String(x.id) === String(roleId));
  if (r) return r.name;
  const st = state.stagedActions.find(
    (a) => a.synthetic_id === String(roleId) || a.id === String(roleId)
  );
  if (st) return String(st.display_name || fallback).replace(/^@+/, '');
  return fallback;
}

export function simulateSandboxSweeps(state, draft = {}) {
  const cfg = state.config;
  const stats = state.memberStats;

  const policy = draft.approval_existing_member_policy || cfg.approval_existing_member_policy || 'new_joins_only';
  const cutoffIso =
    draft.approval_grandfathered_before !== undefined
      ? draft.approval_grandfathered_before
      : cfg.approval_grandfathered_before;
  const cutoffTs = cutoffIso ? Date.parse(cutoffIso) : null;
  const pattern = draft.pronoun_regex || cfg.pronoun_regex || '\\([^/\\)]+/[^/\\)]+\\)';
  const compiled = compilePronounRegex(pattern);
  const regex = compiled.valid ? compiled.regex : /\([^/)]+\/[^/)]+\)/i;

  const memberRoleId = draft.approval_member_role_id || cfg.approval_member_role_id || SANDBOX_IDS.ROLE_MEMBER;
  const unapprovedRoleId =
    draft.approval_unapproved_role_id || cfg.approval_unapproved_role_id || SANDBOX_IDS.ROLE_WAITING;
  const newcomerRoleId =
    draft.welcome_new_in_town_role_id || cfg.welcome_new_in_town_role_id || SANDBOX_IDS.ROLE_FRESH_FACES;
  const gradThreshold = Number(
    draft.welcome_graduation_threshold ?? cfg.welcome_graduation_threshold ?? 50
  );

  const memberRoleName = resolveRoleName(state, memberRoleId, 'Member');
  const waitingRoleName = resolveRoleName(state, unapprovedRoleId, 'Waiting');
  const newcomerRoleName = resolveRoleName(state, newcomerRoleId, 'Fresh Faces');

  const evaluatedMembers = stats.holding_member_role;
  // Scale compliance roughly against default vs custom regex using sample member match ratio
  const nonStaffSample = state.sampleMembers.filter((m) => !m.is_staff);
  const sampleMatchedCount = nonStaffSample.filter((m) =>
    matchesPronounPolicy(m.nick || m.display_name, regex)
  ).length;
  const defaultRegex = /\([^/)]+\/[^/)]+\)/i;
  const defaultSampleMatched = nonStaffSample.filter((m) =>
    matchesPronounPolicy(m.nick || m.display_name, defaultRegex)
  ).length;

  let compliantCount = Math.min(evaluatedMembers, stats.matching_pronoun_regex);
  if (sampleMatchedCount !== defaultSampleMatched && nonStaffSample.length > 0) {
    const ratio = sampleMatchedCount / nonStaffSample.length;
    compliantCount = Math.round(evaluatedMembers * ratio);
  }
  const nonCompliantTotal = Math.max(0, evaluatedMembers - compliantCount);

  let grandfatheredSkipped = 0;
  let wouldRevertCount = 0;

  if (policy === 'audit_only') {
    wouldRevertCount = 0;
    grandfatheredSkipped = cutoffTs ? nonCompliantTotal : 0;
  } else if (policy === 'new_joins_only') {
    if (cutoffTs) {
      // Virtually all existing members joined before cutoff; only ~4 very recent joins after cutoff
      grandfatheredSkipped = Math.max(0, nonCompliantTotal - 4);
      wouldRevertCount = Math.min(4, nonCompliantTotal);
    } else {
      // Without a cutoff timestamp, new_joins_only protects veterans (>7d) and flags only recent joins
      grandfatheredSkipped = Math.max(0, nonCompliantTotal - 6);
      wouldRevertCount = Math.min(6, nonCompliantTotal);
    }
  } else {
    // enforce_all
    if (cutoffTs) {
      grandfatheredSkipped = Math.max(0, nonCompliantTotal - 12);
      wouldRevertCount = Math.min(12, nonCompliantTotal);
    } else {
      grandfatheredSkipped = 0;
      wouldRevertCount = nonCompliantTotal;
    }
  }

  const circuitCap = Math.max(25, Math.ceil(stats.non_staff_humans * 0.05));
  const enforcementCircuitTriggered = wouldRevertCount > circuitCap;
  const enforcementCircuitReason = enforcementCircuitTriggered
    ? `Would revert ${wouldRevertCount.toLocaleString()} members (exceeds the 5% safety cap of ${circuitCap}). Switch to "New joins only" or run an Instant Grandfathering Cutoff first.`
    : null;

  const enforcementSamples = state.sampleMembers
    .filter((m) => !m.is_staff && m.role_ids.includes(SANDBOX_IDS.ROLE_MEMBER))
    .slice(0, 12)
    .map((m) => {
      const hasPronouns = matchesPronounPolicy(m.nick || m.display_name, regex);
      const joinedMs = Date.parse(m.joined_at);
      const isGrandfathered = Boolean(cutoffTs && Number.isFinite(joinedMs) && joinedMs <= cutoffTs);
      const beforeNames = m.role_ids.map((id) => `@${resolveRoleName(state, id, id)}`);

      if (hasPronouns) {
        return {
          user_id: m.user_id,
          display_name: m.display_name,
          username: m.username,
          joined_at: m.joined_at || null,
          before_roles: beforeNames,
          after_roles: beforeNames,
          action: 'compliant',
          reason: 'Nickname matches pronoun format.',
        };
      }
      if (policy === 'audit_only') {
        return {
          user_id: m.user_id,
          display_name: m.display_name,
          username: m.username,
          joined_at: m.joined_at || null,
          before_roles: beforeNames,
          after_roles: beforeNames,
          action: 'audit_only',
          reason: 'Audit-only policy: logged without modifying roles.',
        };
      }
      if (isGrandfathered || (policy === 'new_joins_only' && m.joined_days_ago > 7)) {
        return {
          user_id: m.user_id,
          display_name: m.display_name,
          username: m.username,
          joined_at: m.joined_at || null,
          before_roles: beforeNames,
          after_roles: beforeNames,
          action: 'grandfathered',
          reason: 'Protected as an existing community member.',
        };
      }
      const afterNames = beforeNames
        .filter((r) => r !== `@${memberRoleName}`)
        .concat(`@${waitingRoleName}`);
      return {
        user_id: m.user_id,
        display_name: m.display_name,
        username: m.username,
        joined_at: m.joined_at || null,
        before_roles: beforeNames,
        after_roles: afterNames,
        action: 'revert',
        reason: `Missing pronouns in nickname; would swap @${memberRoleName} for @${waitingRoleName}.`,
      };
    });

  // Missed-join reconciliation dry-run
  const missingMemberCount = stats.missing_member_role_non_staff;
  const veteransProtected = cutoffTs
    ? Math.max(0, missingMemberCount - stats.holding_waiting_role)
    : Math.max(0, missingMemberCount - 14);
  const wouldAssignUnapproved = Math.max(0, missingMemberCount - veteransProtected - 3);
  const wouldAutoApprove = Math.min(3, Math.max(0, missingMemberCount - veteransProtected));
  const reconcileCircuitTriggered = wouldAssignUnapproved > circuitCap;

  const reconcileSamples = state.sampleMembers
    .filter((m) => !m.is_staff && !m.role_ids.includes(SANDBOX_IDS.ROLE_MEMBER))
    .slice(0, 8)
    .map((m) => {
      const beforeNames = m.role_ids.map((id) => `@${resolveRoleName(state, id, id)}`);
      const hasPronouns = matchesPronounPolicy(m.nick || m.display_name, regex);
      if (m.joined_days_ago > 30) {
        return {
          user_id: m.user_id,
          display_name: m.display_name,
          username: m.username,
          joined_at: m.joined_at || null,
          before_roles: beforeNames,
          after_roles: beforeNames,
          action: 'veteran_protected',
          reason: `Joined ${m.joined_days_ago} days ago; protected from missed-join gating.`,
        };
      }
      if (hasPronouns) {
        return {
          user_id: m.user_id,
          display_name: m.display_name,
          username: m.username,
          joined_at: m.joined_at || null,
          before_roles: beforeNames,
          after_roles: [`@${memberRoleName}`, `@${newcomerRoleName}`],
          action: 'auto_approve',
          reason: 'Recent join with valid pronouns; would auto-approve.',
        };
      }
      return {
        user_id: m.user_id,
        display_name: m.display_name,
        username: m.username,
        joined_at: m.joined_at || null,
        before_roles: beforeNames,
        after_roles: [`@${waitingRoleName}`],
        action: 'assign_unapproved',
        reason: `Recent join missing pronouns; would assign @${waitingRoleName}.`,
      };
    });

  // Welcome Wagon dry-run
  const newcomerSamples = state.sampleMembers
    .filter((m) => m.role_ids.includes(SANDBOX_IDS.ROLE_FRESH_FACES))
    .map((m) => {
      const ready = m.message_count >= gradThreshold;
      const quiet = m.message_count <= 2 && m.joined_days_ago >= 3;
      return {
        user_id: m.user_id,
        display_name: m.display_name,
        username: m.username,
        joined_at: m.joined_at || null,
        message_count: m.message_count,
        joined_days_ago: m.joined_days_ago,
        action: ready ? 'suggest_graduation' : quiet ? 'flag_falling_off' : 'active_newcomer',
        reason: ready
          ? `${m.message_count} messages meets the ${gradThreshold}-message graduation threshold.`
          : quiet
            ? `Only ${m.message_count} messages after ${m.joined_days_ago} days; queued for gentle check-in.`
            : `Active newcomer (${m.message_count}/${gradThreshold} messages).`,
      };
    });

  const wouldSuggestGraduation = Math.max(
    newcomerSamples.filter((s) => s.action === 'suggest_graduation').length,
    Math.round(stats.holding_fresh_faces_role * (gradThreshold <= 30 ? 0.32 : gradThreshold <= 50 ? 0.21 : 0.12))
  );
  const wouldFlagFallingOff = Math.max(
    newcomerSamples.filter((s) => s.action === 'flag_falling_off').length,
    Math.round(stats.holding_fresh_faces_role * 0.08)
  );

  return {
    guild_human_members: stats.human_members,
    guild_staff_members: stats.staff_members,
    pronoun_enforcement: {
      policy,
      evaluated_members: evaluatedMembers,
      would_revert_count: wouldRevertCount,
      grandfathered_skipped: grandfatheredSkipped,
      staff_exempted: stats.staff_members,
      compliant_count: compliantCount,
      circuit_breaker_triggered: enforcementCircuitTriggered,
      circuit_breaker_reason: enforcementCircuitReason,
      would_send_dms: enforcementCircuitTriggered ? 0 : wouldRevertCount,
      would_post_mod_log_cards: enforcementCircuitTriggered ? 1 : wouldRevertCount > 0 ? 1 : 0,
      samples: enforcementSamples,
    },
    missed_join_reconcile: {
      evaluated_members: missingMemberCount,
      would_assign_unapproved: wouldAssignUnapproved,
      would_auto_approve: wouldAutoApprove,
      veterans_protected: veteransProtected,
      circuit_breaker_triggered: reconcileCircuitTriggered,
      circuit_breaker_reason: reconcileCircuitTriggered
        ? `Would place ${wouldAssignUnapproved} members in waiting room, exceeding safety cap.`
        : null,
      samples: reconcileSamples,
    },
    welcome_wagon: {
      newcomer_role_holders: stats.holding_fresh_faces_role,
      would_suggest_graduation: wouldSuggestGraduation,
      would_flag_falling_off: wouldFlagFallingOff,
      samples: newcomerSamples,
    },
  };
}

// ── Single-Member / Persona Simulator ────────────────────────────────────────

const BUILTIN_PERSONAS = {
  newcomer_with_pronouns: {
    display_name: 'Sam (she/her)',
    joined_days_ago: 0,
    role_ids: [],
    is_staff: false,
  },
  newcomer_no_pronouns: {
    display_name: 'Casey',
    joined_days_ago: 0,
    role_ids: [],
    is_staff: false,
  },
  veteran_no_pronouns: {
    display_name: 'Jordan',
    joined_days_ago: 760,
    role_ids: [SANDBOX_IDS.ROLE_MEMBER],
    is_staff: false,
  },
  staff_no_pronouns: {
    display_name: 'Taylor (Mod)',
    joined_days_ago: 980,
    role_ids: [SANDBOX_IDS.ROLE_MODERATOR, SANDBOX_IDS.ROLE_MEMBER],
    is_staff: true,
  },
  restricted_member: {
    display_name: 'Noah',
    joined_days_ago: 180,
    role_ids: [SANDBOX_IDS.ROLE_MEMBER, SANDBOX_IDS.ROLE_TIMEOUT],
    is_staff: false,
  },
};

export function simulateSandboxMember(state, payload = {}) {
  const cfg = state.config;
  const draft = payload.draft_config || {};
  const scenario = payload.scenario || 'join';

  const pattern = draft.pronoun_regex || cfg.pronoun_regex || '\\([^/\\)]+/[^/\\)]+\\)';
  const compiled = compilePronounRegex(pattern);
  const regex = compiled.valid ? compiled.regex : /\([^/)]+\/[^/)]+\)/i;
  const policy =
    draft.approval_existing_member_policy || cfg.approval_existing_member_policy || 'new_joins_only';
  const cutoffIso =
    draft.approval_grandfathered_before !== undefined
      ? draft.approval_grandfathered_before
      : cfg.approval_grandfathered_before;

  const memberRoleId =
    draft.approval_member_role_id || cfg.approval_member_role_id || SANDBOX_IDS.ROLE_MEMBER;
  const unapprovedRoleId =
    draft.approval_unapproved_role_id || cfg.approval_unapproved_role_id || SANDBOX_IDS.ROLE_WAITING;
  const newcomerRoleId =
    draft.welcome_new_in_town_role_id || cfg.welcome_new_in_town_role_id || SANDBOX_IDS.ROLE_FRESH_FACES;
  const supporterRoleId = state.modules.donations.supporter_role_id || SANDBOX_IDS.ROLE_SUPPORTER;
  const configuredRestricted =
    Array.isArray(draft.restricted_role_ids) && draft.restricted_role_ids.length > 0
      ? draft.restricted_role_ids
      : Array.isArray(cfg.restricted_role_ids) && cfg.restricted_role_ids.length > 0
        ? cfg.restricted_role_ids
        : [SANDBOX_IDS.ROLE_TIMEOUT];
  const restrictedIds = new Set(configuredRestricted.map(String));

  const memberRoleName = `@${resolveRoleName(state, memberRoleId, 'Member')}`;
  const waitingRoleName = `@${resolveRoleName(state, unapprovedRoleId, 'Waiting')}`;
  const newcomerRoleName = `@${resolveRoleName(state, newcomerRoleId, 'Fresh Faces')}`;
  const supporterRoleName = `@${resolveRoleName(state, supporterRoleId, 'Supporter')}`;

  // Resolve subject
  let subjectData = null;
  let isRealMember = false;
  if (payload.user_id) {
    const found = state.sampleMembers.find((m) => String(m.user_id) === String(payload.user_id));
    if (found) {
      subjectData = {
        display_name: found.display_name,
        joined_days_ago: found.joined_days_ago,
        role_ids: [...found.role_ids],
        is_staff: Boolean(found.is_staff),
      };
      isRealMember = true;
    }
  }
  if (!subjectData && payload.custom_member) {
    const customRoles = Array.isArray(payload.custom_member.role_ids)
      ? payload.custom_member.role_ids.map(String)
      : [];
    subjectData = {
      display_name: String(payload.custom_member.display_name || 'Custom Member').trim(),
      joined_days_ago: Number(payload.custom_member.joined_days_ago ?? 0),
      role_ids: customRoles,
      is_staff: customRoles.some(
        (id) => id === SANDBOX_IDS.ROLE_ADMIN || id === SANDBOX_IDS.ROLE_MODERATOR
      ),
    };
  }
  if (!subjectData) {
    const preset = BUILTIN_PERSONAS[payload.persona] || BUILTIN_PERSONAS.newcomer_no_pronouns;
    subjectData = { ...preset, role_ids: [...preset.role_ids] };
  }

  const rawNewNick = typeof payload.new_nickname === 'string' ? payload.new_nickname.trim() : '';
  const evaluatedDisplayName =
    (scenario === 'nickname_change' || scenario === 'enforcement_sweep') && rawNewNick
      ? rawNewNick
      : subjectData.display_name;

  const beforeRoles = subjectData.role_ids.map((id) => `@${resolveRoleName(state, id, id)}`);
  const hasPronouns = matchesPronounPolicy(evaluatedDisplayName, regex);
  const isRestricted = subjectData.role_ids.some((id) => restrictedIds.has(String(id)));
  const isVeteran = subjectData.joined_days_ago > 7 || Boolean(cutoffIso && subjectData.joined_days_ago > 0);

  let outcomeBadge = 'No Changes';
  let summary = '';
  const steps = [];
  let afterRoles = [...beforeRoles];
  const discordPreviews = [];

  if (scenario === 'join') {
    if (subjectData.is_staff) {
      outcomeBadge = 'Exempt (Staff)';
      summary = `${subjectData.display_name} holds a staff role and bypasses onboarding gates.`;
      steps.push({
        order: 1,
        kind: 'check',
        target: 'Staff exemption',
        detail: 'Matched staff role; skipped pronoun gate and waiting room.',
      });
    } else if (hasPronouns) {
      outcomeBadge = 'Auto-Approved';
      summary = `${subjectData.display_name} matches the pronoun format and is approved immediately on join.`;
      afterRoles = Array.from(
        new Set([...beforeRoles.filter((r) => r !== waitingRoleName), memberRoleName, newcomerRoleName])
      );
      steps.push(
        {
          order: 1,
          kind: 'check',
          target: 'Pronoun regex',
          detail: `"${subjectData.display_name}" matched the configured pronoun pattern.`,
        },
        {
          order: 2,
          kind: 'role_add',
          target: `${memberRoleName}, ${newcomerRoleName}`,
          detail: `Would grant ${memberRoleName} and ${newcomerRoleName}.`,
        },
        {
          order: 3,
          kind: 'dm',
          target: subjectData.display_name,
          detail: 'Would send Welcome Wagon greeting DM and add to Welcome Queue.',
        }
      );
      discordPreviews.push({
        destination: `DM to ${subjectData.display_name}`,
        title: `Welcome to ${state.guild.guild_name}!`,
        body: `Your pronouns look great and you now have full access via ${memberRoleName}. Say hello in #introductions whenever you feel ready.`,
      });
    } else {
      outcomeBadge = 'Routed to Waiting Room';
      summary = `${subjectData.display_name} does not match the pronoun format yet and is guided through #waiting-room.`;
      afterRoles = Array.from(new Set([...beforeRoles.filter((r) => r !== memberRoleName), waitingRoleName]));
      steps.push(
        {
          order: 1,
          kind: 'check',
          target: 'Pronoun regex',
          detail: `"${subjectData.display_name}" did not match the server pronoun pattern.`,
        },
        {
          order: 2,
          kind: 'role_add',
          target: waitingRoleName,
          detail: `Would assign ${waitingRoleName} so only #waiting-room and #rules are visible.`,
        },
        {
          order: 3,
          kind: 'channel_post',
          target: '#waiting-room',
          detail: 'Would post a friendly pronoun guide card with an interactive Update Nickname button.',
        }
      );
      discordPreviews.push({
        destination: '#waiting-room',
        title: `Welcome, ${subjectData.display_name}!`,
        body: `Add your pronouns to your server nickname (for example: ${cfg.pronoun_format_hint || 'Name (they/them)'}) to unlock the rest of ${state.guild.guild_name}.`,
      });
    }
  } else if (scenario === 'nickname_change') {
    if (subjectData.is_staff) {
      outcomeBadge = 'Exempt (Staff)';
      summary = `${subjectData.display_name} holds a staff role and is exempt from pronoun gating.`;
      steps.push({
        order: 1,
        kind: 'guard',
        target: 'Staff exemption',
        detail: `Evaluated nickname "${evaluatedDisplayName}"; staff roles bypass automated pronoun gating.`,
      });
    } else if (isRestricted) {
      outcomeBadge = 'Blocked (Restricted)';
      summary = `${subjectData.display_name} currently holds a restricted role, so automatic approval is paused.`;
      steps.push({
        order: 1,
        kind: 'guard',
        target: 'Restricted role check',
        detail: 'Member holds @Timeout; bot will not auto-approve or restore access until staff clears the restriction.',
      });
    } else if (hasPronouns) {
      outcomeBadge = 'Approved on Nickname Update';
      summary = `Updating nickname to "${evaluatedDisplayName}" satisfies pronoun policy and unlocks full membership.`;
      afterRoles = Array.from(
        new Set([...beforeRoles.filter((r) => r !== waitingRoleName), memberRoleName, newcomerRoleName])
      );
      steps.push(
        {
          order: 1,
          kind: 'check',
          target: 'Pronoun regex',
          detail: `Verified pronouns in "${evaluatedDisplayName}".`,
        },
        {
          order: 2,
          kind: 'role_update',
          target: `${waitingRoleName} -> ${memberRoleName}`,
          detail: `Would remove ${waitingRoleName} and grant ${memberRoleName} + ${newcomerRoleName}.`,
        }
      );
      discordPreviews.push({
        destination: `DM to ${evaluatedDisplayName}`,
        title: 'You are all set!',
        body: `Thanks for updating your server nickname. You now have ${memberRoleName} access in ${state.guild.guild_name}.`,
      });
    } else {
      outcomeBadge = 'Grace Reminder';
      summary = `"${evaluatedDisplayName}" is still missing pronouns; grace window reminder queued.`;
      steps.push({
        order: 1,
        kind: 'check',
        target: 'Pronoun regex',
        detail: `Nickname "${evaluatedDisplayName}" still does not contain a matching pronoun tag.`,
      });
      steps.push({
        order: 2,
        kind: 'notice',
        target: 'Grace window',
        detail: 'No immediate demotion; member stays in current state until grace timer expires or pronouns are added.',
      });
    }
  } else if (scenario === 'enforcement_sweep') {
    if (subjectData.is_staff) {
      outcomeBadge = 'Exempt (Staff)';
      summary = 'Staff members are always exempt from automated pronoun enforcement sweeps.';
      steps.push({
        order: 1,
        kind: 'guard',
        target: 'Staff exemption',
        detail: 'Detected staff role; skipped enforcement completely.',
      });
    } else if (hasPronouns) {
      outcomeBadge = 'Compliant';
      summary = `${subjectData.display_name} matches the pronoun pattern; zero actions needed.`;
      steps.push({
        order: 1,
        kind: 'check',
        target: 'Pronoun regex',
        detail: 'Nickname is compliant.',
      });
    } else if (policy === 'audit_only') {
      outcomeBadge = 'Audit Logged Only';
      summary = 'Existing-member policy is set to Audit Only; recorded in dashboard without role changes or DMs.';
      steps.push({
        order: 1,
        kind: 'log',
        target: 'Audit summary',
        detail: 'Counted in non-compliant audit total; 0 Discord edits.',
      });
    } else if (policy === 'new_joins_only' && isVeteran) {
      outcomeBadge = 'Protected (Grandfathered)';
      summary = `${subjectData.display_name} joined ${subjectData.joined_days_ago} days ago and is protected under "New joins only".`;
      steps.push({
        order: 1,
        kind: 'guard',
        target: 'Grandfather protection',
        detail: cutoffIso
          ? `Join date precedes cutoff (${cutoffIso}); skipped safely.`
          : 'Existing veteran member protected under New Joins Only policy.',
      });
    } else {
      outcomeBadge = 'Would Move to Waiting Room';
      summary = `${subjectData.display_name} would be moved from ${memberRoleName} to ${waitingRoleName} and sent a polite DM.`;
      afterRoles = Array.from(
        new Set([...beforeRoles.filter((r) => r !== memberRoleName), waitingRoleName])
      );
      steps.push(
        {
          order: 1,
          kind: 'role_update',
          target: `${memberRoleName} -> ${waitingRoleName}`,
          detail: `Would remove ${memberRoleName} and add ${waitingRoleName}.`,
        },
        {
          order: 2,
          kind: 'dm',
          target: subjectData.display_name,
          detail: 'Would DM instructions to re-add pronouns to restore access automatically.',
        }
      );
      discordPreviews.push({
        destination: `DM to ${subjectData.display_name}`,
        title: 'Quick nickname update needed',
        body: `Your nickname in ${state.guild.guild_name} is missing pronouns. Add pronouns like "${cfg.pronoun_format_hint || 'Name (they/them)'}" to unlock ${memberRoleName} right away.`,
      });
    }
  } else if (scenario === 'supporter_claim') {
    if (isRestricted) {
      outcomeBadge = 'Blocked (Restricted)';
      summary = 'Supporter role grant is paused while the member holds a moderation restriction role.';
      steps.push({
        order: 1,
        kind: 'guard',
        target: 'Restricted role guard',
        detail: 'Verification succeeds, but automated role assignment waits for moderator review.',
      });
    } else {
      outcomeBadge = 'Supporter Role Granted';
      summary = `Verified Givebutter contribution would grant ${supporterRoleName} and log a confirmation.`;
      afterRoles = Array.from(new Set([...beforeRoles, supporterRoleName]));
      steps.push(
        {
          order: 1,
          kind: 'verify',
          target: 'Givebutter email verification',
          detail: 'One-time email verification code matched active contribution.',
        },
        {
          order: 2,
          kind: 'role_add',
          target: supporterRoleName,
          detail: `Would grant ${supporterRoleName} below @Community Bot.`,
        }
      );
      discordPreviews.push({
        destination: `DM to ${subjectData.display_name}`,
        title: 'Thank you for supporting Northwind Makers!',
        body: `Your Givebutter link is verified and ${supporterRoleName} is active on your profile.`,
      });
    }
  } else {
    // command_access
    outcomeBadge = subjectData.is_staff
      ? 'Full Staff Access'
      : isRestricted
        ? 'Restricted Access'
        : beforeRoles.includes(memberRoleName)
          ? 'Standard Member Access'
          : 'Waiting Room Only';
    summary = `Evaluated slash command and self-service permissions for ${subjectData.display_name}.`;
    steps.push({
      order: 1,
      kind: 'audit',
      target: 'Role & permission check',
      detail: `Evaluated ${beforeRoles.length} current roles (${beforeRoles.join(', ') || 'none'}).`,
    });
  }

  const hasMember = afterRoles.includes(memberRoleName) || beforeRoles.includes(memberRoleName);
  const commandAccess = [
    {
      command: '/profile',
      allowed: hasMember && !isRestricted,
      reason: isRestricted
        ? 'Blocked while holding a restricted moderation role.'
        : hasMember
          ? 'Available to approved community members.'
          : 'Unlocks after completing waiting-room approval.',
    },
    {
      command: '/roles',
      allowed: hasMember && !isRestricted,
      reason: hasMember && !isRestricted
        ? 'Can pick optional self-assignable cosmetic roles.'
        : 'Requires approved member standing.',
    },
    {
      command: '/ask-a-mod',
      allowed: true,
      reason: 'Always available so any member can reach moderators privately.',
    },
    {
      command: '/flag',
      allowed: hasMember && !isRestricted,
      reason: isRestricted
        ? 'Disabled while moderation restriction is active.'
        : 'Allows flagging a channel for moderator review.',
    },
    {
      command: '/warn & /timeout',
      allowed: subjectData.is_staff,
      reason: subjectData.is_staff
        ? 'Allowed via Moderator/Admin role.'
        : 'Restricted to moderators and administrators.',
    },
  ];

  return {
    subject: {
      display_name: subjectData.display_name,
      is_real_member: isRealMember,
      joined_days_ago: subjectData.joined_days_ago,
      before_roles: beforeRoles,
    },
    scenario,
    outcome_badge: outcomeBadge,
    summary,
    steps,
    after_roles: afterRoles,
    discord_previews: discordPreviews,
    command_access: commandAccess,
  };
}
