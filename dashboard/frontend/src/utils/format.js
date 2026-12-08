export const DEFAULT_BOT_NAME = 'Community Bot';

const ACTION_LABELS = {
  warn_yellow: 'Yellow Warning',
  warn_red: 'Red Warning',
  warn_deleted: 'Warning Deleted',
  flag_yellow: 'Channel Yellow Flag',
  flag_red: 'Channel Red Flag',
  channel_flag_yellow: 'Channel Yellow Flag',
  channel_flag_red: 'Channel Red Flag',
  flag_resolved: 'Flag Resolved',
  flag_reopened: 'Flag Reopened',
  flag_deleted: 'Flag Deleted',
  flag_velocity_escalated: 'Channel Velocity Escalated',
  flag_pattern_alert: 'Flag Pattern Alert',
  flag_restricted: 'Flag Access Restricted',
  flag_unrestricted: 'Flag Access Restored',
  config_updated: 'Settings Updated',
  bot_nickname_updated: 'Bot Nickname Updated',
  graduate: 'Graduated',
  ungraduate: 'Returned to Newcomer Role',
  approve: 'Member Approved',
  pronoun_revert: 'Returned for Pronouns',
  timeout: 'Timed Out',
  untimeout: 'Timeout Lifted',
  kick: 'Kicked',
  ban: 'Banned',
  tempban: 'Temp Banned',
  softban: 'Softbanned',
  unban: 'Unbanned',
  case_voided: 'Case Voided',
  appeal_resolved: 'Appeal Resolved',
  role_update: 'Roles Updated',
  promote: 'Promoted',
  demote: 'Demoted',
  tomato_adjust: 'Tomato Game Updated',
  lock: 'Channel Locked',
  unlock: 'Channel Unlocked',
  purge: 'Messages Cleared',
  slowmode: 'Slowmode Updated',
  note: 'Staff Note Added',
  note_deleted: 'Staff Note Deleted',
  xp_adjust: 'XP Adjusted',
  admin_backup: 'Backup Downloaded',
  sessions_revoked: 'Sessions Signed Out',
};

export function humanizeAction(action) {
  if (!action) return 'Action';
  const key = String(action).toLowerCase();
  if (ACTION_LABELS[key]) return ACTION_LABELS[key];
  return key
    .split('_')
    .filter(Boolean)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');
}

export function actionBadgeClasses(action) {
  const key = String(action || '').toLowerCase();
  if (
    key.includes('red') ||
    key === 'ban' ||
    key === 'tempban' ||
    key === 'softban' ||
    key === 'kick' ||
    key === 'lock' ||
    key === 'flag_velocity_escalated' ||
    key === 'flag_restricted'
  ) {
    return 'bg-clay-bg text-clay-ink border border-clay-border';
  }
  if (
    key.includes('yellow') ||
    key === 'timeout' ||
    key === 'pronoun_revert' ||
    key === 'purge' ||
    key === 'demote' ||
    key === 'flag_pattern_alert'
  ) {
    return 'bg-ochre-bg text-ochre-ink border border-ochre-border';
  }
  if (
    key === 'graduate' ||
    key === 'approve' ||
    key === 'promote' ||
    key === 'flag_resolved' ||
    key === 'flag_unrestricted' ||
    key === 'untimeout' ||
    key === 'unlock' ||
    key === 'unban'
  ) {
    return 'bg-sage-bg text-sage-ink border border-sage-border';
  }
  if (key.startsWith('note') || key === 'xp_adjust' || key === 'role_update' || key === 'tomato_adjust') {
    return 'bg-accent-soft text-accent-ink border border-accent-border';
  }
  return 'bg-inset text-ink-secondary border border-line';
}

export function parseTimestamp(value) {
  if (!value) return null;
  const raw = String(value).trim();
  if (!raw) return null;
  // SQLite timestamps without timezone are UTC
  const normalized =
    /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(raw) ? raw.replace(' ', 'T') + 'Z' : raw;
  const date = new Date(normalized);
  return Number.isNaN(date.getTime()) ? null : date;
}

export function formatRelativeTime(value) {
  const date = parseTimestamp(value);
  if (!date) return 'Never';
  const diffSec = Math.round((Date.now() - date.getTime()) / 1000);
  const abs = Math.abs(diffSec);
  const suffix = diffSec >= 0 ? 'ago' : 'from now';
  if (abs < 45) return diffSec >= 0 ? 'Just now' : 'In a moment';
  if (abs < 3600) return `${Math.round(abs / 60)}m ${suffix}`;
  if (abs < 86400) return `${Math.round(abs / 3600)}h ${suffix}`;
  if (abs < 86400 * 30) return `${Math.round(abs / 86400)}d ${suffix}`;
  return date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
}

export function formatLocalDateTime(value) {
  const date = parseTimestamp(value);
  if (!date) return 'Unknown';
  return date.toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    year: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
  });
}

export function formatUtcTooltip(value) {
  const date = parseTimestamp(value);
  if (!date) return '';
  return `${formatLocalDateTime(value)} (UTC: ${date.toISOString().replace('T', ' ').slice(0, 19)})`;
}

export function formatUptime(seconds) {
  if (typeof seconds !== 'number' || Number.isNaN(seconds) || seconds < 0) return 'Offline';
  const d = Math.floor(seconds / 86400);
  const h = Math.floor((seconds % 86400) / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m`;
  return `${Math.floor(seconds)}s`;
}

export function formatNumber(n) {
  if (n === null || n === undefined || Number.isNaN(Number(n))) return '0';
  return Number(n).toLocaleString();
}

export function roleColorHex(colorInt) {
  if (!colorInt || colorInt === 0) return '#9ca3af';
  return `#${Number(colorInt).toString(16).padStart(6, '0')}`;
}

export function pluralize(count, singular, plural = `${singular}s`) {
  return `${formatNumber(count)} ${count === 1 ? singular : plural}`;
}

export function safeHttpsUrl(raw) {
  if (!raw || typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === 'https:' ? parsed.href : null;
  } catch {
    return null;
  }
}

/**
 * Strip a leading "@" or "#" prefix from a Discord entity label when rendering
 * it inside natural prose (e.g. "Return member to Fresh Faces").
 */
export function stripEntityPrefix(label) {
  return String(label || '').replace(/^[@#]+/, '').trim();
}

/**
 * Resolve server-specific mapped role/channel/brand labels with neutral
 * fallbacks so standalone servers see their own structure instead of
 * hardcoded community names.
 */
export function resolveServerLabels({
  guildMeta = null,
  config = null,
  roles = null,
  activeGuild = null,
} = {}) {
  const roleList = Array.isArray(roles)
    ? roles
    : Array.isArray(guildMeta?.roles)
      ? guildMeta.roles
      : [];

  const getRoleNameById = (id) => {
    if (!id) return '';
    const byHelper = typeof guildMeta?.getRole === 'function' ? guildMeta.getRole(id) : null;
    if (byHelper?.name) return byHelper.name;
    const found = roleList.find((r) => String(r.id) === String(id));
    return found?.name || '';
  };

  const getRoleNameByTag = (tag) => {
    const found = roleList.find((r) => r && r.staff_tag === tag && r.name);
    return found?.name || '';
  };

  const getChannelNameById = (id) => {
    if (!id) return '';
    const byHelper = typeof guildMeta?.getChannel === 'function' ? guildMeta.getChannel(id) : null;
    return byHelper?.name || '';
  };

  const metaObj = guildMeta?.metadata || null;

  const newcomerRole =
    getRoleNameById(config?.welcome_new_in_town_role_id || metaObj?.welcome_new_in_town_role_id) ||
    getRoleNameByTag('new_in_town') ||
    'Newcomer Role';

  const welcomeTeamRole =
    getRoleNameById(config?.welcome_wagon_role_id || metaObj?.welcome_wagon_role_id) ||
    getRoleNameByTag('welcome_wagon') ||
    'Welcome Team';

  const waitingRoomRole =
    getRoleNameById(config?.approval_unapproved_role_id || metaObj?.approval_unapproved_role_id) ||
    getRoleNameByTag('unapproved') ||
    'Waiting Room';

  const memberRole =
    getRoleNameById(config?.approval_member_role_id || metaObj?.approval_member_role_id) ||
    getRoleNameByTag('member') ||
    'Member';

  const splattedRole =
    getRoleNameById(config?.tomato_splatted_role_id || metaObj?.tomato_splatted_role_id) ||
    getRoleNameByTag('splatted') ||
    'Splatted';

  const waitingRoomChName = getChannelNameById(
    config?.approval_waiting_room_channel_id || metaObj?.approval_waiting_room_channel_id
  );
  const modLogChName = getChannelNameById(
    config?.mod_log_channel_id || metaObj?.mod_log_channel_id
  );

  const organizationName =
    (config?.organization_name || metaObj?.organization_name || '').trim() ||
    activeGuild?.name ||
    guildMeta?.guildName ||
    'Community Console';

  const botName =
    guildMeta?.botDisplayName || config?.bot_display_name || DEFAULT_BOT_NAME;

  return {
    organizationName,
    botName,
    newcomerRole,
    welcomeTeamRole,
    waitingRoomRole,
    memberRole,
    splattedRole,
    waitingRoomChannel: waitingRoomChName ? `#${waitingRoomChName}` : 'the waiting room',
    waitingRoomChannelBare: waitingRoomChName || 'waiting-room',
    modLogChannel: modLogChName ? `#${modLogChName}` : 'the moderation log',
    modLogChannelBare: modLogChName || 'mod-log',
  };
}
