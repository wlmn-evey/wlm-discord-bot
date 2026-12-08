/**
 * Central catalog of slot presets, permission evaluators, and safe metadata
 * helpers shared across ChannelPicker, RolePicker, CategoryPicker, and
 * InlineProvisionModal.
 */

export const PRIVACY_PRESET_OPTIONS = [
  {
    value: 'staff_only',
    label: 'Private staff channel',
    summary:
      'Hidden from @everyone. Visible to selected staff roles and the bot (bot View & Send ensured).',
  },
  {
    value: 'waiting_room_gated',
    label: 'Waiting room (newcomers only)',
    summary:
      'Visible to newcomers holding the waiting-room role, staff, and the bot. Hidden once approved.',
  },
  {
    value: 'public_readonly',
    label: 'Public read-only hub',
    summary:
      'Members can view messages and click buttons or reply in threads, while only staff and the bot post.',
  },
  {
    value: 'public_chat',
    label: 'Public community channel',
    summary: 'Standard community channel where members can view and chat freely.',
  },
  {
    value: 'inherit_category',
    label: 'Inherit parent category permissions',
    summary: 'Copies access rules from the selected category while keeping bot access enabled.',
  },
];

export const CHANNEL_KIND_LABELS = {
  text: 'Text channel',
  news: 'Announcement channel',
  forum: 'Forum channel',
  voice: 'Voice channel',
  stage: 'Stage channel',
  category: 'Category',
};

export const CHANNEL_SLOT_PRESETS = {
  waiting_room: {
    purpose: 'waiting_room',
    name: 'waiting-room',
    kind: 'text',
    privacy_preset: 'waiting_room_gated',
    topic: 'Welcome! Add your pronouns to your server nickname to unlock the rest of the server.',
    suggestedCategoryName: 'Welcome',
    bindSetting: 'approval_waiting_room_channel_id',
    supportsPostPanel: true,
  },
  mod_log: {
    purpose: 'mod_log',
    name: 'mod-log',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Permanent moderation audit log for warnings, timeouts, kicks, bans, and locks.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'mod_log_channel_id',
  },
  flag_alert: {
    purpose: 'flag_alert',
    name: 'flag-alerts',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Live moderator alerts when members flag a channel or conversation.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'flag_alert_channel_id',
  },
  welcome_report: {
    purpose: 'welcome_report',
    name: 'welcome-wagon-reports',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Daily newcomer graduation suggestions and welcome summaries.',
    suggestedCategoryName: 'Welcome Wagon',
    bindSetting: 'welcome_wagon_report_channel_id',
  },
  welcome_celebration: {
    purpose: 'welcome_celebration',
    name: 'introductions',
    kind: 'text',
    privacy_preset: 'public_chat',
    topic: 'Say hello and celebrate newcomers graduating into the community.',
    suggestedCategoryName: 'Community',
    bindSetting: 'welcome_celebration_channel_id',
  },
  falling_off_report: {
    purpose: 'falling_off_report',
    name: 'welcome-checkins',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Quiet-newcomer check-in digests for welcome helpers.',
    suggestedCategoryName: 'Welcome Wagon',
    bindSetting: 'falling_off_channel_id',
  },
  roles_panel: {
    purpose: 'custom',
    name: 'self-roles',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Pick optional community roles using the interactive panel below.',
    suggestedCategoryName: 'Information',
  },
  census_panel: {
    purpose: 'custom',
    name: 'community-census',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Optional community profile and census panel.',
    suggestedCategoryName: 'Information',
  },
  level_up: {
    purpose: 'level_up',
    name: 'level-ups',
    kind: 'text',
    privacy_preset: 'public_chat',
    topic: 'XP milestone and level-up celebrations.',
    suggestedCategoryName: 'Community',
    bindSetting: 'level_up_channel_id',
  },
  sam_digest: {
    purpose: 'sam_digest',
    name: 'channel-health',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Scheduled Channel Health (SAM) reports and hygiene reminders.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'sam_report_channel_id',
  },
  ask_mod_parent: {
    purpose: 'ask_mod_parent',
    name: 'ask-a-mod',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Need private help from moderators? Click the button below to open a private thread.',
    suggestedCategoryName: 'Help & Support',
    bindSetting: 'ask_mod_parent_channel_id',
    supportsPostPanel: true,
  },
  ask_mod_alert: {
    purpose: 'ask_mod_alert',
    name: 'ask-mod-alerts',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Staff notifications when members open a new Ask a Mod private thread.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'ask_mod_staff_alert_channel_id',
  },
  ask_mod_panel: {
    purpose: 'ask_mod_parent',
    name: 'ask-a-mod',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Open a private thread with the moderation team.',
    suggestedCategoryName: 'Help & Support',
  },
  suggestion_board: {
    purpose: 'suggestion_board',
    name: 'suggestions',
    kind: 'forum',
    fallbackKind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Approved community suggestions open for discussion and voting.',
    suggestedCategoryName: 'Community',
    bindSetting: 'suggestion_board_channel_id',
    forum_tags: [
      { name: 'Open' },
      { name: 'Under Review' },
      { name: 'Planned' },
      { name: 'Implemented' },
    ],
  },
  suggestion_mod_alert: {
    purpose: 'suggestion_mod_alert',
    name: 'suggestion-review',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Pending member suggestions awaiting staff approval.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'suggestion_mod_alert_channel_id',
  },
  suggestion_panel: {
    purpose: 'custom',
    name: 'submit-suggestions',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Share ideas for the community using the button below.',
    suggestedCategoryName: 'Community',
  },
  qa_forum: {
    purpose: 'qa_forum',
    name: 'community-qa',
    kind: 'forum',
    fallbackKind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Ask questions and share helpful answers with the community.',
    suggestedCategoryName: 'Help & Support',
    bindSetting: 'qa_default_forum_channel_id',
    forum_tags: [{ name: 'Unanswered' }, { name: 'Answered' }, { name: 'Solved' }],
  },
  qa_mod_alert: {
    purpose: 'qa_mod_alert',
    name: 'qa-mod-alerts',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Moderation alerts for newly submitted Q&A questions and answers.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'qa_mod_alert_channel_id',
  },
  qa_helper: {
    purpose: 'qa_helper',
    name: 'qa-helpers',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Notifications for community helpers when new questions need answers.',
    suggestedCategoryName: 'Help & Support',
    bindSetting: 'qa_helper_channel_id',
  },
  qa_panel: {
    purpose: 'custom',
    name: 'ask-the-community',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Use the Community Q&A hub below to ask or answer questions.',
    suggestedCategoryName: 'Help & Support',
  },
  donation_alert: {
    purpose: 'donation_alert',
    name: 'supporter-alerts',
    kind: 'text',
    privacy_preset: 'staff_only',
    topic: 'Staff notifications for verified supporter claims and donation sync updates.',
    suggestedCategoryName: 'Staff & Moderation',
    bindSetting: 'donation_alert_channel_id',
  },
  goose_channel: {
    purpose: 'goose_channel',
    name: 'goose-chaos',
    kind: 'text',
    privacy_preset: 'public_chat',
    topic: 'Random Goose chaos appearances and the weekly Gazette.',
    suggestedCategoryName: 'Games & Fun',
    bindSetting: 'goose_channel_id',
  },
  birthday_channel: {
    purpose: 'birthday_channel',
    name: 'birthdays',
    kind: 'text',
    privacy_preset: 'public_chat',
    topic: 'Daily community birthday celebrations.',
    suggestedCategoryName: 'Community',
    bindSetting: 'birthday_channel_id',
  },
  announcement_channel: {
    purpose: 'custom',
    name: 'announcements',
    kind: 'text',
    privacy_preset: 'public_readonly',
    topic: 'Official server announcements and community updates.',
    suggestedCategoryName: 'Information',
  },
  category: {
    purpose: 'custom',
    name: 'Community',
    kind: 'category',
    privacy_preset: 'public_chat',
    topic: '',
    suggestedCategoryName: null,
  },
  custom: {
    purpose: 'custom',
    name: 'new-channel',
    kind: 'text',
    privacy_preset: 'inherit_category',
    topic: '',
    suggestedCategoryName: null,
  },
};

export const ROLE_SLOT_PRESETS = {
  approval_unapproved: {
    purpose: 'approval_unapproved',
    name: 'Waiting Room',
    color: 0xd97706,
    hoist: false,
    mentionable: false,
    bindSetting: 'approval_unapproved_role_id',
    description: 'Temporary role held by newcomers until they add pronouns.',
  },
  approval_member: {
    purpose: 'approval_member',
    name: 'Member',
    color: 0x2ecc71,
    hoist: false,
    mentionable: false,
    bindSetting: 'approval_member_role_id',
    description: 'Standard verified member role granted after onboarding.',
  },
  welcome_wagon: {
    purpose: 'welcome_wagon',
    name: 'Welcome Wagon',
    color: 0x3498db,
    hoist: false,
    mentionable: true,
    bindSetting: 'welcome_wagon_role_id',
    description: 'Friendly greeters who welcome and graduate newcomers.',
  },
  welcome_new_in_town: {
    purpose: 'welcome_new_in_town',
    name: 'Newcomer',
    color: 0x1abc9c,
    hoist: false,
    mentionable: false,
    bindSetting: 'welcome_new_in_town_role_id',
    description: 'Temporary role for newly approved members until graduation.',
  },
  flag_moderator: {
    purpose: 'flag_moderator',
    name: 'Moderator',
    color: 0xe74c3c,
    hoist: false,
    mentionable: true,
    bindSetting: 'flag_moderator_role_ids',
    description: 'Staff role pinged on channel flags and moderation alerts.',
  },
  ask_mod_ping: {
    purpose: 'flag_moderator',
    name: 'Mod Team',
    color: 0xe74c3c,
    hoist: false,
    mentionable: true,
    description: 'Staff role notified when members open an Ask a Mod thread.',
  },
  tomato_splatted: {
    purpose: 'tomato_splatted',
    name: '🍅 Splatted',
    color: 0xe74c3c,
    hoist: false,
    mentionable: false,
    bindSetting: 'tomato_splatted_role_id',
    description: 'Temporary cosmetic role applied during the Tomato Game.',
  },
  supporter: {
    purpose: 'supporter',
    name: 'Supporter',
    color: 0xf1c40f,
    hoist: false,
    mentionable: false,
    bindSetting: 'donation_supporter_role_id',
    description: 'Recognition role granted to verified community supporters.',
  },
  qa_helper: {
    purpose: 'qa_helper',
    name: 'Q&A Helper',
    color: 0x0d9488,
    hoist: false,
    mentionable: true,
    bindSetting: 'qa_helper_role_id',
    description: 'Community helpers notified when new questions are posted.',
  },
  self_role: {
    purpose: 'self_role',
    name: 'Community Role',
    color: 0x3b82f6,
    hoist: false,
    mentionable: false,
    description: 'Optional cosmetic self-assignable role.',
  },
  census_role: {
    purpose: 'census_role',
    name: 'Census Role',
    color: 0x8b5cf6,
    hoist: false,
    mentionable: false,
    description: 'Optional cosmetic role synced from a census choice.',
  },
  level_reward: {
    purpose: 'level_reward',
    name: 'Level Milestone',
    color: 0xf59e0b,
    hoist: false,
    mentionable: false,
    description: 'Cosmetic role granted automatically when a member reaches a milestone level.',
  },
  custom: {
    purpose: 'custom',
    name: 'New Role',
    color: 0x64748b,
    hoist: false,
    mentionable: false,
    description: 'Cosmetic role placed safely below the bot role.',
  },
};

export const INLINE_ROLE_COLOR_SWATCHES = [
  { label: 'Default', color: 0 },
  { label: 'Sage', color: 0x2ecc71 },
  { label: 'Teal', color: 0x0d9488 },
  { label: 'Sky', color: 0x3498db },
  { label: 'Indigo', color: 0x6366f1 },
  { label: 'Plum', color: 0x9b59b6 },
  { label: 'Ochre', color: 0xf1c40f },
  { label: 'Amber', color: 0xd97706 },
  { label: 'Coral', color: 0xe67e22 },
  { label: 'Clay', color: 0xe74c3c },
  { label: 'Rose', color: 0xe91e63 },
  { label: 'Slate', color: 0x64748b },
];

export function resolveChannelPreset(preset) {
  if (!preset) return CHANNEL_SLOT_PRESETS.custom;
  if (typeof preset === 'string') {
    return CHANNEL_SLOT_PRESETS[preset] || CHANNEL_SLOT_PRESETS.custom;
  }
  const base =
    (preset.purpose && CHANNEL_SLOT_PRESETS[preset.purpose]) || CHANNEL_SLOT_PRESETS.custom;
  return { ...base, ...preset };
}

export function resolveRolePreset(preset) {
  if (!preset) return ROLE_SLOT_PRESETS.custom;
  if (typeof preset === 'string') {
    return ROLE_SLOT_PRESETS[preset] || ROLE_SLOT_PRESETS.custom;
  }
  const base = (preset.purpose && ROLE_SLOT_PRESETS[preset.purpose]) || ROLE_SLOT_PRESETS.custom;
  return { ...base, ...preset };
}

export function normalizeDiscordChannelName(raw, kind = 'text') {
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
 * Normalize GuildMetadataContext safely so pickers remain resilient even when
 * unit tests provide partial context mocks.
 */
export function readSafeGuildMetadata(ctx) {
  const safe = ctx || {};
  const channels = Array.isArray(safe.channels)
    ? safe.channels
    : [
        ...(Array.isArray(safe.textChannels) ? safe.textChannels : []),
        ...(Array.isArray(safe.forumChannels) ? safe.forumChannels : []),
        ...(Array.isArray(safe.categories) ? safe.categories : []),
      ];
  const uniqueChannels = [];
  const seenCh = new Set();
  for (const ch of channels) {
    if (!ch || !ch.id) continue;
    const id = String(ch.id);
    if (seenCh.has(id)) continue;
    seenCh.add(id);
    uniqueChannels.push({
      kind: 'text',
      ...ch,
      id,
    });
  }

  const textChannels = Array.isArray(safe.textChannels)
    ? safe.textChannels.map((c) => ({ kind: 'text', ...c, id: String(c.id) }))
    : uniqueChannels.filter((c) => c.kind === 'text' || c.kind === 'news');

  const forumChannels = Array.isArray(safe.forumChannels)
    ? safe.forumChannels.map((c) => ({ kind: 'forum', ...c, id: String(c.id) }))
    : uniqueChannels.filter((c) => c.kind === 'forum');

  const categories = Array.isArray(safe.categories)
    ? safe.categories.map((c) => ({ kind: 'category', ...c, id: String(c.id) }))
    : uniqueChannels.filter((c) => c.kind === 'category');

  const roles = Array.isArray(safe.roles)
    ? safe.roles.filter((r) => r && r.id).map((r) => ({ ...r, id: String(r.id) }))
    : [];

  return {
    guildId: safe.guildId || null,
    guildName: safe.guildName || null,
    botConnected: safe.botConnected !== undefined ? Boolean(safe.botConnected) : true,
    botPermissions: safe.botPermissions || null,
    botTopPosition: typeof safe.botTopPosition === 'number' ? safe.botTopPosition : null,
    botTopRoleId: safe.botTopRoleId ? String(safe.botTopRoleId) : null,
    botCeilingCompressed: Boolean(safe.botCeilingCompressed),
    hasCommunity: Boolean(safe.hasCommunity),
    hasNewsFeature: Boolean(safe.hasNewsFeature ?? safe.hasCommunity),
    memberCount: typeof safe.memberCount === 'number' ? safe.memberCount : null,
    channels: uniqueChannels,
    textChannels,
    forumChannels,
    categories,
    roles,
    upsertChannel: typeof safe.upsertChannel === 'function' ? safe.upsertChannel : null,
    upsertRole: typeof safe.upsertRole === 'function' ? safe.upsertRole : null,
    refreshMetadata: typeof safe.refreshMetadata === 'function' ? safe.refreshMetadata : null,
  };
}

export function isEveryoneRole(role, guildId = null) {
  if (!role) return false;
  if (role.is_everyone) return true;
  if (role.name === '@everyone') return true;
  if (guildId && String(role.id) === String(guildId)) return true;
  if (role.position === 0 && role.managed === false && !role.name) return true;
  return false;
}

export function isRoleManageableByBot(role, botTopPosition = null) {
  if (!role) return true;
  if (typeof role.bot_can_manage === 'boolean') return role.bot_can_manage;
  if (typeof role.editable_by_bot === 'boolean') return role.editable_by_bot;
  if (role.managed) return false;
  if (typeof botTopPosition === 'number' && typeof role.position === 'number') {
    return role.position < botTopPosition;
  }
  return true;
}

export function evaluateChannelStatus(channel, requiredPermissions = ['view', 'send']) {
  if (!channel) return { status: 'missing', label: 'Channel not found in server', tone: 'danger' };
  const reqs = Array.isArray(requiredPermissions) ? requiredPermissions : ['view', 'send'];
  if (reqs.includes('view') && channel.bot_can_view === false) {
    return { status: 'missing_view', label: 'Bot cannot view this channel', tone: 'danger' };
  }
  if (reqs.includes('send') && channel.bot_can_send === false) {
    return { status: 'missing_send', label: 'Needs Send Messages permission', tone: 'warning' };
  }
  if (
    reqs.includes('create_private_threads') &&
    channel.bot_can_create_private_threads === false
  ) {
    return {
      status: 'missing_private_threads',
      label: 'Needs Create Private Threads permission',
      tone: 'warning',
    };
  }
  if (reqs.includes('manage_threads') && channel.bot_can_manage_threads === false) {
    return {
      status: 'missing_manage_threads',
      label: 'Needs Manage Threads permission',
      tone: 'warning',
    };
  }
  if (reqs.includes('embed_links') && channel.bot_can_embed_links === false) {
    return {
      status: 'missing_embed_links',
      label: 'Needs Embed Links permission',
      tone: 'warning',
    };
  }
  return { status: 'ok', label: 'Bot ready', tone: 'success' };
}

export function getChannelPrefix(kind) {
  switch (kind) {
    case 'news':
      return '📢';
    case 'forum':
      return '💬';
    case 'voice':
      return '🔊';
    case 'stage':
      return '🎙️';
    case 'category':
      return '📁';
    default:
      return '#';
  }
}

export function matchSuggestedCategory(categories, suggestedName) {
  if (!suggestedName || !Array.isArray(categories) || categories.length === 0) return '';
  const needle = suggestedName.toLowerCase();
  const tokens = needle.split(/[^a-z0-9]+/).filter((t) => t.length >= 3);
  const exact = categories.find((c) => String(c.name || '').toLowerCase() === needle);
  if (exact) return String(exact.id);
  const partial = categories.find((c) => {
    const name = String(c.name || '').toLowerCase();
    return tokens.some((tok) => name.includes(tok));
  });
  return partial ? String(partial.id) : '';
}
