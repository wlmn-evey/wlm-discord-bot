/**
 * Discord permission bit definitions (matching Serenity/Discord API v10)
 * and display helpers for the Roles & Permissions management chart.
 */

export const DISCORD_PERMS = {
  ADMINISTRATOR: 1n << 3n,
  MANAGE_CHANNELS: 1n << 4n,
  ADD_REACTIONS: 1n << 6n,
  STREAM: 1n << 9n,
  VIEW_CHANNEL: 1n << 10n,
  SEND_MESSAGES: 1n << 11n,
  MANAGE_MESSAGES: 1n << 13n,
  EMBED_LINKS: 1n << 14n,
  ATTACH_FILES: 1n << 15n,
  READ_MESSAGE_HISTORY: 1n << 16n,
  MENTION_EVERYONE: 1n << 17n,
  CONNECT: 1n << 20n,
  SPEAK: 1n << 21n,
  MUTE_MEMBERS: 1n << 22n,
  MOVE_MEMBERS: 1n << 24n,
  MANAGE_ROLES: 1n << 28n,
  MANAGE_THREADS: 1n << 34n,
  CREATE_PUBLIC_THREADS: 1n << 35n,
  SEND_MESSAGES_IN_THREADS: 1n << 38n,
};

export const TEXT_OVERWRITE_PERMS = [
  {
    key: 'VIEW_CHANNEL',
    bit: DISCORD_PERMS.VIEW_CHANNEL,
    label: 'View Channel',
    desc: 'Can see this channel in the sidebar and open it.',
  },
  {
    key: 'SEND_MESSAGES',
    bit: DISCORD_PERMS.SEND_MESSAGES,
    label: 'Send Messages',
    desc: 'Can post new messages in this channel.',
  },
  {
    key: 'READ_MESSAGE_HISTORY',
    bit: DISCORD_PERMS.READ_MESSAGE_HISTORY,
    label: 'Read Message History',
    desc: 'Can scroll back through older messages.',
  },
  {
    key: 'ADD_REACTIONS',
    bit: DISCORD_PERMS.ADD_REACTIONS,
    label: 'Add Reactions',
    desc: 'Can add new emoji reactions to messages.',
  },
  {
    key: 'ATTACH_FILES',
    bit: DISCORD_PERMS.ATTACH_FILES,
    label: 'Attach Files',
    desc: 'Can upload images, videos, and files.',
  },
  {
    key: 'EMBED_LINKS',
    bit: DISCORD_PERMS.EMBED_LINKS,
    label: 'Embed Links',
    desc: 'Posted URLs display rich preview cards.',
  },
  {
    key: 'CREATE_PUBLIC_THREADS',
    bit: DISCORD_PERMS.CREATE_PUBLIC_THREADS,
    label: 'Create Public Threads',
    desc: 'Can start public threads or forum posts.',
  },
  {
    key: 'SEND_MESSAGES_IN_THREADS',
    bit: DISCORD_PERMS.SEND_MESSAGES_IN_THREADS,
    label: 'Send Messages in Threads',
    desc: 'Can reply inside existing threads.',
  },
  {
    key: 'MANAGE_MESSAGES',
    bit: DISCORD_PERMS.MANAGE_MESSAGES,
    label: 'Manage Messages',
    desc: 'Can delete or pin other members’ messages.',
  },
  {
    key: 'MANAGE_THREADS',
    bit: DISCORD_PERMS.MANAGE_THREADS,
    label: 'Manage Threads',
    desc: 'Can lock, archive, or delete threads.',
  },
];

export const VOICE_OVERWRITE_PERMS = [
  {
    key: 'VIEW_CHANNEL',
    bit: DISCORD_PERMS.VIEW_CHANNEL,
    label: 'View Channel',
    desc: 'Can see this voice or stage channel in the sidebar.',
  },
  {
    key: 'CONNECT',
    bit: DISCORD_PERMS.CONNECT,
    label: 'Connect',
    desc: 'Can join this voice or stage channel.',
  },
  {
    key: 'SPEAK',
    bit: DISCORD_PERMS.SPEAK,
    label: 'Speak',
    desc: 'Can talk with microphone while connected.',
  },
  {
    key: 'STREAM',
    bit: DISCORD_PERMS.STREAM,
    label: 'Video / Screen Share',
    desc: 'Can stream video or share their screen.',
  },
  {
    key: 'SEND_MESSAGES',
    bit: DISCORD_PERMS.SEND_MESSAGES,
    label: 'Send Messages (Voice Text)',
    desc: 'Can post in the voice channel’s built-in text chat.',
  },
  {
    key: 'READ_MESSAGE_HISTORY',
    bit: DISCORD_PERMS.READ_MESSAGE_HISTORY,
    label: 'Read Message History',
    desc: 'Can view earlier messages in the voice text chat.',
  },
  {
    key: 'MUTE_MEMBERS',
    bit: DISCORD_PERMS.MUTE_MEMBERS,
    label: 'Mute Members',
    desc: 'Can server-mute other members in this channel.',
  },
  {
    key: 'MOVE_MEMBERS',
    bit: DISCORD_PERMS.MOVE_MEMBERS,
    label: 'Move Members',
    desc: 'Can move members to or from this voice channel.',
  },
];

export const ROLE_KIND_META = {
  staff: { label: 'Staff', badgeClass: 'bg-purple-500/20 text-purple-200 border-purple-500/40' },
  bot: { label: 'Bot', badgeClass: 'bg-indigo-500/20 text-indigo-200 border-indigo-500/40' },
  splatted: { label: 'Splatted', badgeClass: 'bg-red-500/20 text-red-200 border-red-500/40' },
  onboarding: { label: 'Onboarding', badgeClass: 'bg-sky-500/20 text-sky-200 border-sky-500/40' },
  reward: { label: 'Level Reward', badgeClass: 'bg-amber-500/20 text-amber-200 border-amber-500/40' },
  booster: { label: 'Booster', badgeClass: 'bg-pink-500/20 text-pink-200 border-pink-500/40' },
  cosmetic: { label: 'Cosmetic', badgeClass: 'bg-emerald-500/15 text-emerald-200 border-emerald-500/30' },
  everyone: { label: 'Default', badgeClass: 'bg-gray-700/70 text-gray-300 border-gray-600' },
};

export function roleColorHex(colorInt) {
  if (!colorInt) return null;
  return `#${Number(colorInt).toString(16).padStart(6, '0')}`;
}

export function channelKindIcon(kind) {
  switch (kind) {
    case 'category':
      return '📁';
    case 'news':
      return '📢';
    case 'voice':
      return '🔊';
    case 'stage':
      return '🎙️';
    case 'forum':
      return '💬';
    default:
      return '#';
  }
}

export function parseBitfield(raw) {
  try {
    return BigInt(raw || '0');
  } catch {
    return 0n;
  }
}

/**
 * Exact Discord role hierarchy comparator (highest priority first).
 * Higher `position` wins; equal `position` breaks ties by smaller (older) snowflake ID.
 */
export function compareRolesDesc(a, b) {
  if (a.position !== b.position) return b.position - a.position;
  try {
    const ai = BigInt(a.id);
    const bi = BigInt(b.id);
    if (ai < bi) return -1;
    if (ai > bi) return 1;
    return 0;
  } catch {
    return String(a.id).localeCompare(String(b.id));
  }
}
