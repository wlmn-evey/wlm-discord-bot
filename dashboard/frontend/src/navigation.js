import {
  BeakerIcon,
  ChatBubbleLeftRightIcon,
  ClipboardDocumentListIcon,
  Cog6ToothIcon,
  FireIcon,
  FlagIcon,
  HeartIcon,
  HomeIcon,
  InboxStackIcon,
  LightBulbIcon,
  LockClosedIcon,
  MegaphoneIcon,
  RectangleStackIcon,
  ShieldCheckIcon,
  ShieldExclamationIcon,
  SparklesIcon,
  TableCellsIcon,
  TrophyIcon,
  UserGroupIcon,
} from '@heroicons/react/24/outline';

/**
 * Grouped staff navigation organized into 5 clear sections of 3 to 5 items
 * so staff never face a long wall of ungrouped choices.
 */
export const NAV_GROUPS = [
  {
    id: 'now',
    label: 'Now',
    items: [
      {
        name: 'Overview',
        href: '',
        icon: HomeIcon,
        keywords: 'dashboard home summary pulse triage attention',
        allowed: () => true,
      },
      {
        name: 'Members',
        href: '/members',
        icon: UserGroupIcon,
        keywords: 'users directory search roles profiles dossier',
        allowed: () => true,
      },
      {
        name: 'Welcome Wagon',
        href: '/welcome-wagon',
        icon: SparklesIcon,
        keywords: 'newcomers waiting room graduate pronouns onboarding approve escalated help',
        allowed: (c) => Boolean(c && (c.is_admin || c.is_welcome_wagon || c.is_moderator)),
      },
    ],
  },
  {
    id: 'safety',
    label: 'Safety & Support',
    items: [
      {
        name: 'Flags & Moderation',
        href: '/moderation',
        icon: FlagIcon,
        keywords: 'warnings yellow red bans timeouts locks appeals cases',
        allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
      },
      {
        name: 'Ask a Mod',
        href: '/ask-a-mod',
        icon: InboxStackIcon,
        keywords: 'private threads questions tickets help inbox',
        allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
      },
      {
        name: 'Automod & Raid Shield',
        href: '/automod',
        icon: ShieldExclamationIcon,
        keywords: 'spam filters escalation raid protection shield proposals suggestions',
        allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator || c.is_welcome_wagon)),
      },
    ],
  },
  {
    id: 'community',
    label: 'Community',
    items: [
      {
        name: 'Community Q&A',
        href: '/qa',
        icon: ChatBubbleLeftRightIcon,
        keywords: 'questions answers forum tags moderation',
        allowed: () => true,
      },
      {
        name: 'Suggestion Box',
        href: '/suggestions',
        icon: LightBulbIcon,
        keywords: 'ideas voting feedback proposals',
        allowed: () => true,
      },
      {
        name: 'Announcements & Profiles',
        href: '/announcements',
        icon: MegaphoneIcon,
        keywords: 'scheduled messages birthdays profiles',
        allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
      },
      {
        name: 'Community & Games',
        href: '/community',
        icon: TrophyIcon,
        keywords: 'xp levels leaderboard tomato basil caprese',
        allowed: () => true,
      },
      {
        name: 'Goose Events',
        href: '/goose',
        icon: FireIcon,
        keywords: 'chaos rampage gazette honk spawn',
        allowed: () => true,
      },
    ],
  },
  {
    id: 'admin',
    label: 'Server Structure',
    items: [
      {
        name: 'Channel Health',
        href: '/sam-reports',
        icon: ShieldCheckIcon,
        keywords: 'sam appraisal audit topics pins activity',
        allowed: () => true,
      },
      {
        name: 'Roles & Permissions',
        href: '/roles-permissions',
        icon: TableCellsIcon,
        keywords: 'matrix overwrites hierarchy priority conflicts',
        allowed: () => true,
      },
      {
        name: 'Channels & Categories',
        href: '/channels',
        icon: RectangleStackIcon,
        keywords: 'channels categories reorder topics slowmode voice forum nsfw sync permissions bulk',
        allowed: (c) => Boolean(c && c.is_admin),
      },
    ],
  },
  {
    id: 'compliance',
    label: 'Admin & Compliance',
    items: [
      {
        name: 'Supporters & Donations',
        href: '/donations',
        icon: HeartIcon,
        keywords: 'givebutter donors sponsor roles',
        allowed: (c, guild) =>
          Boolean(c && c.is_admin && (!guild || guild.share_givebutter_supporters)),
      },
      {
        name: 'Privacy & Data Requests',
        href: '/privacy-admin',
        icon: LockClosedIcon,
        keywords: 'gdpr export erasure retention consent',
        allowed: (c) => Boolean(c && c.is_admin),
      },
      {
        name: 'Admin Audit Log',
        href: '/audit-log',
        icon: ClipboardDocumentListIcon,
        keywords: 'audit log history admin changes accountability export csv trail security privacy config',
        allowed: (c) => Boolean(c && c.is_admin),
      },
      {
        name: 'Setup & Settings',
        href: '/configuration',
        icon: Cog6ToothIcon,
        keywords: 'wizard channels roles bot nickname configuration',
        allowed: (c) => Boolean(c && c.is_admin),
      },
      {
        name: 'Rehearsal Studio',
        href: '/rehearsal',
        icon: BeakerIcon,
        keywords: 'rehearsal sandbox dry run simulate staged shadow log go live preview test',
        allowed: (c) => Boolean(c && c.is_admin),
      },
    ],
  },
];

export const ALL_NAV_ITEMS = NAV_GROUPS.flatMap((group) =>
  group.items.map((item) => ({ ...item, groupId: group.id, groupLabel: group.label }))
);

export const PAGE_TITLES = ALL_NAV_ITEMS.reduce(
  (acc, item) => {
    const key = item.href || '/';
    acc[key] = item.name;
    if (item.href === '') acc[''] = item.name;
    return acc;
  },
  { '': 'Overview', '/': 'Overview' }
);

export function findNavMeta(subPath) {
  const normalized = subPath === '/' ? '' : subPath;
  return (
    ALL_NAV_ITEMS.find((item) => item.href === normalized) || {
      name: 'Overview',
      href: '',
      groupId: 'now',
      groupLabel: 'Now',
    }
  );
}
