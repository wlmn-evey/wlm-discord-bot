export const DEFAULT_BOT_NAME = 'WLMNOP';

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
  config_updated: 'Settings Updated',
  bot_nickname_updated: 'Bot Nickname Updated',
  graduate: 'Graduated',
  ungraduate: 'Returned to New In Town',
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
  if (key.includes('red') || key === 'ban' || key === 'tempban' || key === 'softban' || key === 'kick' || key === 'lock') {
    return 'bg-red-900/60 text-red-200 border border-red-700/70';
  }
  if (key.includes('yellow') || key === 'timeout' || key === 'pronoun_revert' || key === 'purge' || key === 'demote') {
    return 'bg-amber-900/60 text-amber-200 border border-amber-700/70';
  }
  if (
    key === 'graduate' ||
    key === 'approve' ||
    key === 'promote' ||
    key === 'flag_resolved' ||
    key === 'untimeout' ||
    key === 'unlock' ||
    key === 'unban'
  ) {
    return 'bg-emerald-900/60 text-emerald-200 border border-emerald-700/70';
  }
  if (key.startsWith('note') || key === 'xp_adjust' || key === 'role_update' || key === 'tomato_adjust') {
    return 'bg-indigo-900/60 text-indigo-200 border border-indigo-700/70';
  }
  return 'bg-gray-700/80 text-gray-200 border border-gray-600';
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
