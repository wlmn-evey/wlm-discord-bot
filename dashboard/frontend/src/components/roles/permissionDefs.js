/**
 * Discord permission bit definitions (matching Serenity `next` / Discord API v10),
 * 6-group Role Studio catalog, contrast helpers, and display metadata.
 */

export const DISCORD_PERMS = {
  CREATE_INSTANT_INVITE: 1n << 0n,
  KICK_MEMBERS: 1n << 1n,
  BAN_MEMBERS: 1n << 2n,
  ADMINISTRATOR: 1n << 3n,
  MANAGE_CHANNELS: 1n << 4n,
  MANAGE_GUILD: 1n << 5n,
  ADD_REACTIONS: 1n << 6n,
  VIEW_AUDIT_LOG: 1n << 7n,
  PRIORITY_SPEAKER: 1n << 8n,
  STREAM: 1n << 9n,
  VIEW_CHANNEL: 1n << 10n,
  SEND_MESSAGES: 1n << 11n,
  SEND_TTS_MESSAGES: 1n << 12n,
  MANAGE_MESSAGES: 1n << 13n,
  EMBED_LINKS: 1n << 14n,
  ATTACH_FILES: 1n << 15n,
  READ_MESSAGE_HISTORY: 1n << 16n,
  MENTION_EVERYONE: 1n << 17n,
  USE_EXTERNAL_EMOJIS: 1n << 18n,
  VIEW_GUILD_INSIGHTS: 1n << 19n,
  CONNECT: 1n << 20n,
  SPEAK: 1n << 21n,
  MUTE_MEMBERS: 1n << 22n,
  DEAFEN_MEMBERS: 1n << 23n,
  MOVE_MEMBERS: 1n << 24n,
  USE_VAD: 1n << 25n,
  CHANGE_NICKNAME: 1n << 26n,
  MANAGE_NICKNAMES: 1n << 27n,
  MANAGE_ROLES: 1n << 28n,
  MANAGE_WEBHOOKS: 1n << 29n,
  MANAGE_GUILD_EXPRESSIONS: 1n << 30n,
  USE_APPLICATION_COMMANDS: 1n << 31n,
  REQUEST_TO_SPEAK: 1n << 32n,
  MANAGE_EVENTS: 1n << 33n,
  MANAGE_THREADS: 1n << 34n,
  CREATE_PUBLIC_THREADS: 1n << 35n,
  CREATE_PRIVATE_THREADS: 1n << 36n,
  USE_EXTERNAL_STICKERS: 1n << 37n,
  SEND_MESSAGES_IN_THREADS: 1n << 38n,
  USE_EMBEDDED_ACTIVITIES: 1n << 39n,
  MODERATE_MEMBERS: 1n << 40n,
  VIEW_CREATOR_MONETIZATION_ANALYTICS: 1n << 41n,
  USE_SOUNDBOARD: 1n << 42n,
  CREATE_GUILD_EXPRESSIONS: 1n << 43n,
  CREATE_EVENTS: 1n << 44n,
  USE_EXTERNAL_SOUNDS: 1n << 45n,
  SEND_VOICE_MESSAGES: 1n << 46n,
  SET_VOICE_CHANNEL_STATUS: 1n << 48n,
  SEND_POLLS: 1n << 49n,
  USE_EXTERNAL_APPS: 1n << 50n,
  PIN_MESSAGES: 1n << 51n,
  BYPASS_SLOWMODE: 1n << 52n,
};

export const DANGEROUS_PERM_KEYS = Object.freeze([
  'ADMINISTRATOR',
  'MANAGE_GUILD',
  'MANAGE_ROLES',
  'MANAGE_CHANNELS',
  'BAN_MEMBERS',
  'KICK_MEMBERS',
  'MANAGE_WEBHOOKS',
]);

export const DANGEROUS_PERM_KEY_SET = new Set(DANGEROUS_PERM_KEYS);

export const ROLE_PERMISSION_GROUPS = [
  {
    id: 'general',
    label: 'General',
    description: 'Server structure, channels, roles, webhooks, expressions, and admin control.',
    permissions: [
      {
        key: 'VIEW_CHANNEL',
        bit: DISCORD_PERMS.VIEW_CHANNEL,
        label: 'View Channels',
        desc: 'Allows members to view channels by default (excluding private channels).',
      },
      {
        key: 'MANAGE_CHANNELS',
        bit: DISCORD_PERMS.MANAGE_CHANNELS,
        label: 'Manage Channels',
        desc: 'Allows creating, editing, reordering, and deleting channels and categories.',
        dangerous: true,
      },
      {
        key: 'MANAGE_ROLES',
        bit: DISCORD_PERMS.MANAGE_ROLES,
        label: 'Manage Roles',
        desc: 'Allows creating, editing, and assigning roles ranked below this member.',
        dangerous: true,
      },
      {
        key: 'MANAGE_GUILD',
        bit: DISCORD_PERMS.MANAGE_GUILD,
        label: 'Manage Server',
        desc: 'Allows changing server name, region, verification settings, and integrations.',
        dangerous: true,
      },
      {
        key: 'ADMINISTRATOR',
        bit: DISCORD_PERMS.ADMINISTRATOR,
        label: 'Administrator',
        desc: 'Grants every permission and bypasses all channel-specific deny overwrites.',
        dangerous: true,
      },
      {
        key: 'VIEW_AUDIT_LOG',
        bit: DISCORD_PERMS.VIEW_AUDIT_LOG,
        label: 'View Audit Log',
        desc: 'Allows viewing the server audit log of recent administrative actions.',
      },
      {
        key: 'VIEW_GUILD_INSIGHTS',
        bit: DISCORD_PERMS.VIEW_GUILD_INSIGHTS,
        label: 'View Server Insights',
        desc: 'Allows viewing server growth, engagement, and Community analytics.',
      },
      {
        key: 'MANAGE_WEBHOOKS',
        bit: DISCORD_PERMS.MANAGE_WEBHOOKS,
        label: 'Manage Webhooks',
        desc: 'Allows creating, editing, and deleting webhooks across channels.',
        dangerous: true,
      },
      {
        key: 'MANAGE_GUILD_EXPRESSIONS',
        bit: DISCORD_PERMS.MANAGE_GUILD_EXPRESSIONS,
        label: 'Manage Expressions',
        desc: 'Allows editing or removing emojis, stickers, and soundboard sounds created by anyone.',
      },
      {
        key: 'CREATE_GUILD_EXPRESSIONS',
        bit: DISCORD_PERMS.CREATE_GUILD_EXPRESSIONS,
        label: 'Create Expressions',
        desc: 'Allows uploading new custom emojis, stickers, and soundboard sounds.',
      },
    ],
  },
  {
    id: 'membership',
    label: 'Membership',
    description: 'Server invites, member nicknames, and creator subscription insights.',
    permissions: [
      {
        key: 'CREATE_INSTANT_INVITE',
        bit: DISCORD_PERMS.CREATE_INSTANT_INVITE,
        label: 'Create Invite',
        desc: 'Allows generating invite links to bring new people into the server.',
      },
      {
        key: 'CHANGE_NICKNAME',
        bit: DISCORD_PERMS.CHANGE_NICKNAME,
        label: 'Change Nickname',
        desc: 'Allows members to change their own server nickname.',
      },
      {
        key: 'MANAGE_NICKNAMES',
        bit: DISCORD_PERMS.MANAGE_NICKNAMES,
        label: 'Manage Nicknames',
        desc: 'Allows changing nicknames for other members ranked below this role.',
      },
      {
        key: 'VIEW_CREATOR_MONETIZATION_ANALYTICS',
        bit: DISCORD_PERMS.VIEW_CREATOR_MONETIZATION_ANALYTICS,
        label: 'View Creator Monetization Insights',
        desc: 'Allows viewing server subscription and monetization analytics.',
      },
    ],
  },
  {
    id: 'text',
    label: 'Text & Threads',
    description: 'Messaging, media, threads, reactions, polls, and slash commands.',
    permissions: [
      {
        key: 'SEND_MESSAGES',
        bit: DISCORD_PERMS.SEND_MESSAGES,
        label: 'Send Messages',
        desc: 'Allows sending messages in text channels and starting forum posts.',
      },
      {
        key: 'SEND_MESSAGES_IN_THREADS',
        bit: DISCORD_PERMS.SEND_MESSAGES_IN_THREADS,
        label: 'Send Messages in Threads',
        desc: 'Allows replying inside existing public and private threads.',
      },
      {
        key: 'CREATE_PUBLIC_THREADS',
        bit: DISCORD_PERMS.CREATE_PUBLIC_THREADS,
        label: 'Create Public Threads',
        desc: 'Allows creating public threads that anyone with channel access can read.',
      },
      {
        key: 'CREATE_PRIVATE_THREADS',
        bit: DISCORD_PERMS.CREATE_PRIVATE_THREADS,
        label: 'Create Private Threads',
        desc: 'Allows creating invite-only private threads inside text channels.',
      },
      {
        key: 'EMBED_LINKS',
        bit: DISCORD_PERMS.EMBED_LINKS,
        label: 'Embed Links',
        desc: 'Displays rich preview cards for URLs posted in chat.',
      },
      {
        key: 'ATTACH_FILES',
        bit: DISCORD_PERMS.ATTACH_FILES,
        label: 'Attach Files',
        desc: 'Allows uploading images, videos, documents, and other files.',
      },
      {
        key: 'ADD_REACTIONS',
        bit: DISCORD_PERMS.ADD_REACTIONS,
        label: 'Add Reactions',
        desc: 'Allows adding new emoji reactions to messages.',
      },
      {
        key: 'USE_EXTERNAL_EMOJIS',
        bit: DISCORD_PERMS.USE_EXTERNAL_EMOJIS,
        label: 'Use External Emojis',
        desc: 'Allows using custom emojis from other servers if the member has Nitro.',
      },
      {
        key: 'USE_EXTERNAL_STICKERS',
        bit: DISCORD_PERMS.USE_EXTERNAL_STICKERS,
        label: 'Use External Stickers',
        desc: 'Allows sending custom stickers from other servers if the member has Nitro.',
      },
      {
        key: 'READ_MESSAGE_HISTORY',
        bit: DISCORD_PERMS.READ_MESSAGE_HISTORY,
        label: 'Read Message History',
        desc: 'Allows scrolling back to read messages posted before joining the channel.',
      },
      {
        key: 'SEND_TTS_MESSAGES',
        bit: DISCORD_PERMS.SEND_TTS_MESSAGES,
        label: 'Send Text-to-Speech Messages',
        desc: 'Allows sending /tts messages read aloud to members viewing the channel.',
      },
      {
        key: 'USE_APPLICATION_COMMANDS',
        bit: DISCORD_PERMS.USE_APPLICATION_COMMANDS,
        label: 'Use Application Commands',
        desc: 'Allows invoking slash commands and context menu commands from bots.',
      },
      {
        key: 'SEND_VOICE_MESSAGES',
        bit: DISCORD_PERMS.SEND_VOICE_MESSAGES,
        label: 'Send Voice Messages',
        desc: 'Allows recording and sending short voice notes in chat.',
      },
      {
        key: 'SEND_POLLS',
        bit: DISCORD_PERMS.SEND_POLLS,
        label: 'Create Polls',
        desc: 'Allows creating interactive Discord polls inside text channels.',
      },
      {
        key: 'USE_EXTERNAL_APPS',
        bit: DISCORD_PERMS.USE_EXTERNAL_APPS,
        label: 'Use External Apps',
        desc: 'Allows user-installed apps to post public responses in server channels.',
      },
    ],
  },
  {
    id: 'voice',
    label: 'Voice & Stage',
    description: 'Joining voice channels, speaking, video, soundboard, and voice controls.',
    permissions: [
      {
        key: 'CONNECT',
        bit: DISCORD_PERMS.CONNECT,
        label: 'Connect',
        desc: 'Allows joining voice and stage channels.',
      },
      {
        key: 'SPEAK',
        bit: DISCORD_PERMS.SPEAK,
        label: 'Speak',
        desc: 'Allows speaking with a microphone in voice channels.',
      },
      {
        key: 'STREAM',
        bit: DISCORD_PERMS.STREAM,
        label: 'Video / Screen Share',
        desc: 'Allows turning on camera video or sharing a screen in voice channels.',
      },
      {
        key: 'USE_EMBEDDED_ACTIVITIES',
        bit: DISCORD_PERMS.USE_EMBEDDED_ACTIVITIES,
        label: 'Use Activities',
        desc: 'Allows starting built-in Discord Activities inside voice channels.',
      },
      {
        key: 'USE_SOUNDBOARD',
        bit: DISCORD_PERMS.USE_SOUNDBOARD,
        label: 'Use Soundboard',
        desc: 'Allows playing server soundboard clips while connected to voice.',
      },
      {
        key: 'USE_EXTERNAL_SOUNDS',
        bit: DISCORD_PERMS.USE_EXTERNAL_SOUNDS,
        label: 'Use External Sounds',
        desc: 'Allows playing soundboard clips from other servers with Nitro.',
      },
      {
        key: 'USE_VAD',
        bit: DISCORD_PERMS.USE_VAD,
        label: 'Use Voice Activity',
        desc: 'Allows speaking without holding down a Push-to-Talk keybind.',
      },
      {
        key: 'PRIORITY_SPEAKER',
        bit: DISCORD_PERMS.PRIORITY_SPEAKER,
        label: 'Priority Speaker',
        desc: 'Lowers other speakers’ volume while this member speaks with Push-to-Talk.',
      },
      {
        key: 'MUTE_MEMBERS',
        bit: DISCORD_PERMS.MUTE_MEMBERS,
        label: 'Mute Members',
        desc: 'Allows server-muting other members in voice channels.',
      },
      {
        key: 'DEAFEN_MEMBERS',
        bit: DISCORD_PERMS.DEAFEN_MEMBERS,
        label: 'Deafen Members',
        desc: 'Allows server-deafening other members in voice channels.',
      },
      {
        key: 'MOVE_MEMBERS',
        bit: DISCORD_PERMS.MOVE_MEMBERS,
        label: 'Move Members',
        desc: 'Allows moving or disconnecting members across voice channels.',
      },
      {
        key: 'REQUEST_TO_SPEAK',
        bit: DISCORD_PERMS.REQUEST_TO_SPEAK,
        label: 'Request to Speak',
        desc: 'Allows raising a hand to request speaking access in Stage channels.',
      },
      {
        key: 'SET_VOICE_CHANNEL_STATUS',
        bit: DISCORD_PERMS.SET_VOICE_CHANNEL_STATUS,
        label: 'Set Voice Channel Status',
        desc: 'Allows setting or clearing custom status labels on voice channels.',
      },
    ],
  },
  {
    id: 'moderation',
    label: 'Moderation',
    description: 'Member enforcement, message cleanup, thread control, and broadcast pings.',
    permissions: [
      {
        key: 'KICK_MEMBERS',
        bit: DISCORD_PERMS.KICK_MEMBERS,
        label: 'Kick Members',
        desc: 'Allows removing members ranked below this role from the server.',
        dangerous: true,
      },
      {
        key: 'BAN_MEMBERS',
        bit: DISCORD_PERMS.BAN_MEMBERS,
        label: 'Ban Members',
        desc: 'Allows permanently banning members ranked below this role.',
        dangerous: true,
      },
      {
        key: 'MODERATE_MEMBERS',
        bit: DISCORD_PERMS.MODERATE_MEMBERS,
        label: 'Timeout Members',
        desc: 'Allows temporarily muting members from chat, reactions, and voice.',
      },
      {
        key: 'MANAGE_MESSAGES',
        bit: DISCORD_PERMS.MANAGE_MESSAGES,
        label: 'Manage Messages',
        desc: 'Allows deleting other members’ messages and clearing reactions.',
      },
      {
        key: 'MANAGE_THREADS',
        bit: DISCORD_PERMS.MANAGE_THREADS,
        label: 'Manage Threads',
        desc: 'Allows archiving, locking, deleting, and viewing all private threads.',
      },
      {
        key: 'PIN_MESSAGES',
        bit: DISCORD_PERMS.PIN_MESSAGES,
        label: 'Pin Messages',
        desc: 'Allows pinning and unpinning messages in text channels.',
      },
      {
        key: 'BYPASS_SLOWMODE',
        bit: DISCORD_PERMS.BYPASS_SLOWMODE,
        label: 'Bypass Slowmode',
        desc: 'Allows sending messages without waiting for channel slowmode cooldowns.',
      },
      {
        key: 'MENTION_EVERYONE',
        bit: DISCORD_PERMS.MENTION_EVERYONE,
        label: 'Mention @everyone, @here & All Roles',
        desc: 'Allows pinging everyone in a channel or mentioning non-mentionable roles.',
      },
    ],
  },
  {
    id: 'events',
    label: 'Events',
    description: 'Scheduling and managing server community events.',
    permissions: [
      {
        key: 'CREATE_EVENTS',
        bit: DISCORD_PERMS.CREATE_EVENTS,
        label: 'Create Events',
        desc: 'Allows creating scheduled server events and editing ones they created.',
      },
      {
        key: 'MANAGE_EVENTS',
        bit: DISCORD_PERMS.MANAGE_EVENTS,
        label: 'Manage Events',
        desc: 'Allows editing, starting, and canceling scheduled events created by anyone.',
      },
    ],
  },
];

export const STANDARD_MEMBER_PERMS_BITFIELD =
  DISCORD_PERMS.VIEW_CHANNEL |
  DISCORD_PERMS.CREATE_INSTANT_INVITE |
  DISCORD_PERMS.CHANGE_NICKNAME |
  DISCORD_PERMS.SEND_MESSAGES |
  DISCORD_PERMS.SEND_MESSAGES_IN_THREADS |
  DISCORD_PERMS.CREATE_PUBLIC_THREADS |
  DISCORD_PERMS.EMBED_LINKS |
  DISCORD_PERMS.ATTACH_FILES |
  DISCORD_PERMS.ADD_REACTIONS |
  DISCORD_PERMS.USE_EXTERNAL_EMOJIS |
  DISCORD_PERMS.USE_EXTERNAL_STICKERS |
  DISCORD_PERMS.READ_MESSAGE_HISTORY |
  DISCORD_PERMS.USE_APPLICATION_COMMANDS |
  DISCORD_PERMS.SEND_VOICE_MESSAGES |
  DISCORD_PERMS.SEND_POLLS |
  DISCORD_PERMS.CONNECT |
  DISCORD_PERMS.SPEAK |
  DISCORD_PERMS.STREAM |
  DISCORD_PERMS.USE_VAD;

export const ROLE_COLOR_PRESETS = [
  { name: 'Lagoon Teal', hex: '#1f7a82', int: 0x1f7a82 },
  { name: 'Sage Grove', hex: '#2f7d57', int: 0x2f7d57 },
  { name: 'Sunlit Ochre', hex: '#c98a2c', int: 0xc98a2c },
  { name: 'Warm Terracotta', hex: '#c8523b', int: 0xc8523b },
  { name: 'Slate Sky', hex: '#3b78b8', int: 0x3b78b8 },
  { name: 'Berry Plum', hex: '#8e4b8a', int: 0x8e4b8a },
  { name: 'Coral Rose', hex: '#d45d79', int: 0xd45d79 },
  { name: 'Moss Olive', hex: '#5e7a3b', int: 0x5e7a3b },
  { name: 'Cobalt Dusk', hex: '#4c5fd5', int: 0x4c5fd5 },
  { name: 'Copper Amber', hex: '#b8652a', int: 0xb8652a },
  { name: 'Mint Leaf', hex: '#2f9e8f', int: 0x2f9e8f },
  { name: 'Warm Pewter', hex: '#6b7480', int: 0x6b7480 },
];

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
  staff: { label: 'Staff', badgeClass: 'bg-accent-soft text-accent-ink border-accent-border' },
  bot: { label: 'Bot', badgeClass: 'bg-sky-bg text-sky-ink border-sky-border' },
  splatted: { label: 'Splatted', badgeClass: 'bg-clay-bg text-clay-ink border-clay-border' },
  onboarding: { label: 'Onboarding', badgeClass: 'bg-sky-bg text-sky-ink border-sky-border' },
  reward: { label: 'Level Reward', badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border' },
  booster: { label: 'Booster', badgeClass: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border' },
  cosmetic: { label: 'Cosmetic', badgeClass: 'bg-sage-bg text-sage-ink border-sage-border' },
  everyone: { label: 'Default', badgeClass: 'bg-inset text-ink-secondary border-line' },
};

export function roleColorHex(colorInt) {
  if (!colorInt) return null;
  return `#${Number(colorInt).toString(16).padStart(6, '0')}`;
}

export function parseRoleColorHex(raw) {
  if (raw === null || raw === undefined) return 0;
  const trimmed = String(raw).trim();
  if (!trimmed) return 0;
  const normalized = trimmed.startsWith('#') ? trimmed.slice(1) : trimmed;
  if (!/^[0-9a-fA-F]{6}$/.test(normalized)) return null;
  return parseInt(normalized, 16);
}

function parseRgbHex(hex) {
  if (typeof hex !== 'string') return null;
  const clean = hex.trim().replace(/^#/, '');
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return null;
  const num = parseInt(clean, 16);
  return {
    r: (num >> 16) & 0xff,
    g: (num >> 8) & 0xff,
    b: num & 0xff,
  };
}

function linearizeChannel(channel8) {
  const s = channel8 / 255;
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

export function relativeLuminance(hex) {
  const rgb = parseRgbHex(hex);
  if (!rgb) return null;
  return (
    0.2126 * linearizeChannel(rgb.r) +
    0.7152 * linearizeChannel(rgb.g) +
    0.0722 * linearizeChannel(rgb.b)
  );
}

/**
 * Compute W3C WCAG 2.1 contrast ratio between two `#RRGGBB` colors (returns `1..21` or `null`).
 */
export function wcagContrastRatio(hexA, hexB) {
  const lumA = relativeLuminance(hexA);
  const lumB = relativeLuminance(hexB);
  if (lumA === null || lumB === null) return null;
  const lighter = Math.max(lumA, lumB);
  const darker = Math.min(lumA, lumB);
  return (lighter + 0.05) / (darker + 0.05);
}

export function wcagContrastLabel(ratio) {
  if (ratio === null || ratio === undefined) return 'Unknown';
  if (ratio >= 7) return 'AAA';
  if (ratio >= 4.5) return 'AA';
  if (ratio >= 3) return 'AA Large';
  return 'Low';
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
  if (typeof raw === 'bigint') {
    return raw >= 0n ? raw : 0n;
  }
  if (typeof raw === 'number') {
    if (!Number.isSafeInteger(raw) || raw < 0) return 0n;
    return BigInt(raw);
  }
  if (raw === null || raw === undefined) return 0n;
  const trimmed = String(raw).trim();
  if (!/^\d+$/.test(trimmed)) return 0n;
  try {
    return BigInt(trimmed);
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
