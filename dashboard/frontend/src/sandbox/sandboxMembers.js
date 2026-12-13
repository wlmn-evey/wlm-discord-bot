import { SANDBOX_IDS as roles } from './sandboxFixtures';
import { SandboxHttpError } from './runtime';
import { SANDBOX_GUILD_ID } from './constants';

const DAY_MS = 86_400_000;

function directoryEntry(state, member, index, now) {
  const hasRole = id => member.role_ids.includes(id);
  const waiting = hasRole(roles.ROLE_WAITING);
  const newcomer = hasRole(roles.ROLE_FRESH_FACES);
  const ready = newcomer && member.message_count >= state.config.welcome_graduation_threshold;
  let onboardingStatus = 'unassigned';
  if (member.is_bot) onboardingStatus = 'bot';
  else if (waiting) onboardingStatus = 'waiting_room';
  else if (ready) onboardingStatus = 'ready_to_graduate';
  else if (newcomer) onboardingStatus = 'new_in_town';
  else if (hasRole(roles.ROLE_MEMBER)) onboardingStatus = 'member';
  const age = Math.max(0, Math.floor((now - Date.parse(member.joined_at)) / DAY_MS));
  const accountCreated = Date.parse(member.joined_at) - (member.is_bot ? 30 : index + 5) * DAY_MS;
  const highestRole = state.roles.filter(role => hasRole(role.id)).sort((a, b) => b.position - a.position)[0];
  return {
    id: member.user_id,
    username: member.username,
    display_name: member.display_name,
    nick: member.nick,
    avatar_url: member.avatar_url || '',
    is_bot: member.is_bot,
    is_owner: false,
    presence: ['online', 'offline', 'idle', 'dnd'][index % 4],
    joined_at: member.joined_at,
    account_created_at: new Date(accountCreated).toISOString(),
    account_age_days: Math.floor((now - accountCreated) / DAY_MS),
    premium_since: null,
    communication_disabled_until: null,
    role_ids: member.role_ids,
    highest_role_color: highestRole?.color || 0,
    staff_tier: member.is_staff ? (hasRole(roles.ROLE_ADMIN) ? 'admin' : 'moderator') : null,
    onboarding_status: onboardingStatus,
    ready_for_graduation: ready,
    graduation_queued: false,
    pronoun_compliant: member.is_bot ? null : /\([^()]+\/[^()]+\)/.test(member.display_name),
    xp: member.xp,
    level: member.level,
    message_count: member.message_count,
    tomato_coins: member.tomato_coins || 0,
    last_active_at: member.message_count ? new Date(now - Math.min(age, index * 2) * DAY_MS).toISOString() : null,
    tomato_play_mode: 'normal',
    is_splatted: false,
    active_warnings: 0,
    total_warnings: 0,
    active_red_warnings: 0,
    note_count: 0
  };
}

const statusFilters = {
  online: m => m.presence !== 'offline',
  staff: m => Boolean(m.staff_tier),
  waiting_room: m => m.onboarding_status === 'waiting_room',
  new_in_town: m => ['new_in_town', 'ready_to_graduate'].includes(m.onboarding_status),
  ready_to_graduate: m => m.ready_for_graduation,
  approved: m => m.role_ids.includes(roles.ROLE_MEMBER),
  boosters: m => Boolean(m.premium_since),
  timed_out: m => Boolean(m.communication_disabled_until),
  warned: m => m.active_warnings > 0,
  noted: m => m.note_count > 0,
  pronoun_missing: m => m.pronoun_compliant === false,
  inactive_30d: (m, now) => !m.is_bot && Date.parse(m.last_active_at) < now - 30 * DAY_MS && Date.parse(m.joined_at) <= Date.parse(m.last_active_at),
  activity_unknown: m => !m.is_bot && !m.last_active_at,
  silent: m => !m.is_bot && m.message_count === 0 && m.xp === 0,
  new_joins_7d: (m, now) => !m.is_bot && Date.parse(m.joined_at) >= now - 7 * DAY_MS,
  new_accounts_14d: m => !m.is_bot && m.account_age_days < 14,
  splatted: m => m.is_splatted,
  bots: m => m.is_bot
};

const sortValues = {
  display_name: m => m.display_name.toLowerCase(),
  joined_at: m => m.joined_at,
  account_created_at: m => m.account_created_at,
  xp: m => m.xp,
  messages: m => m.message_count,
  last_active: m => m.last_active_at || '',
  warnings: m => m.active_warnings,
  roles_count: m => m.role_ids.length,
  coins: m => m.tomato_coins
};

export function sandboxDirectory(state, params, { exportAll = false } = {}) {
  const now = Date.now();
  const search = (params.get('q') || '').trim().toLowerCase();
  const matchingRoleIds = new Set(state.roles
    .filter(role => search && role.name.toLowerCase().includes(search))
    .map(role => role.id));
  const role = params.get('role_id');
  const presence = params.get('presence');
  const status = params.get('status');
  const joinedDays = Number(params.get('joined_within_days') || 0);
  const minLevel = Number(params.get('min_level') || 0);
  const bots = status === 'bots' || params.get('include_bots') === 'true';
  const statusFilter = Object.hasOwn(statusFilters, status) ? statusFilters[status] : null;
  const matching = state.sampleMembers
    .map((member, index) => directoryEntry(state, member, index, now))
    .filter(member => {
      const matchesRole = role === 'none' ? member.role_ids.length === 0 : member.role_ids.includes(role);
      const matchesSearch = !search
        || [member.id, member.username, member.display_name, member.nick].some(value => value?.toLowerCase().includes(search))
        || member.role_ids.some(id => matchingRoleIds.has(id));
      return (bots || !member.is_bot)
        && (!role || matchesRole)
        && (!presence || presence === 'all' || member.presence === presence)
        && (!statusFilter || statusFilter(member, now))
        && member.level >= minLevel
        && (!joinedDays || Date.parse(member.joined_at) >= now - joinedDays * DAY_MS)
        && matchesSearch;
    });
  const sortKey = params.get('sort');
  const sort = Object.hasOwn(sortValues, sortKey) ? sortValues[sortKey] : sortValues.display_name;
  const direction = (params.get('dir') || (sort === sortValues.display_name ? 'asc' : 'desc')) === 'desc' ? -1 : 1;
  matching.sort((a, b) => {
    const av = sort(a);
    const bv = sort(b);
    return (av < bv ? -1 : av > bv ? 1 : a.id.localeCompare(b.id)) * direction;
  });
  const limit = Math.min(100, Math.max(1, Number(params.get('limit') || 25)));
  const offset = Math.max(0, Number(params.get('offset') || 0));
  return {
    bot_connected: true,
    guild_name: state.guild.guild_name,
    total_guild_members: state.memberStats.total_members,
    cached_members: state.sampleMembers.length,
    filtered_count: matching.length,
    limit,
    offset,
    graduation_threshold: state.config.welcome_graduation_threshold,
    can_moderate: true,
    can_manage_welcome_wagon: true,
    can_admin: true,
    members: exportAll ? matching : matching.slice(offset, offset + limit)
  };
}

// The training server reflects the same privacy boundary as the staff API.
// Lists and dossiers never include the private fields in the detail response.
const exampleProfiles = [
  { id: 1, user_id: '999999999999990101', display_name: 'Alex', pronouns: 'they/them',
    bio: 'Ask me about mending and visible stitching.', location: 'Northwind',
    timezone: 'America/New_York', birthday_month: 6, birthday_day: 12 },
  { id: 2, user_id: '999999999999990102', display_name: 'Jordan', pronouns: null,
    bio: 'Learning to turn bowls.', location: null, timezone: null,
    birthday_month: null, birthday_day: null },
  { id: 3, user_id: '999999999999990103', display_name: 'Sam', pronouns: 'she/her',
    bio: 'I build small synthesizers.', location: null, timezone: 'America/Chicago',
    birthday_month: 10, birthday_day: 8 },
];

export function sandboxProfiles(state) {
  return exampleProfiles.flatMap(profile => {
    const member = state.sampleMembers.find(m => m.user_id === profile.user_id);
    return member ? [{
      ...profile, guild_id: SANDBOX_GUILD_ID, avatar_url: member.avatar_url,
      created_at: member.joined_at, updated_at: member.joined_at,
    }] : [];
  });
}

export function sandboxProfileList(state, params) {
  const search = (params.get('search') || '').trim().toLowerCase();
  if (search.length > 100) throw new SandboxHttpError('Search cannot exceed 100 characters.');
  const matches = sandboxProfiles(state)
    .filter(row => row.display_name.toLowerCase().includes(search) || row.user_id === search)
    .sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  const limit = Math.max(1, Math.min(100, Number(params.get('limit') || 25)));
  const offset = Math.max(0, Number(params.get('offset') || 0));
  const data = matches.slice(offset, offset + limit)
    .map(({ id, user_id, display_name, avatar_url, created_at, updated_at }) => ({
      id, user_id, display_name, avatar_url, created_at, updated_at,
    }));
  return { data, pagination: { limit, offset, total: matches.length, has_more: offset + data.length < matches.length } };
}

export function sandboxDossier(state, id) {
  const member = state.sampleMembers.find(m => m.user_id === id);
  if (!member) throw new SandboxHttpError('Member is unavailable in the sandbox directory.', {
    status: 404
  });
  return {
    user_id: id,
    in_guild: true,
    member: {
      ...member,
      id,
      avatar_url: member.avatar_url || '',
      communication_disabled_until: null
    },
    ban_info: null,
    xp: member.xp,
    level: member.level,
    rank: null,
    is_approved: member.role_ids.includes(roles.ROLE_MEMBER),
    is_new_in_town: member.role_ids.includes(roles.ROLE_FRESH_FACES),
    message_count: member.message_count,
    tomato: {
      coins: member.tomato_coins || 0,
      play_mode: 'normal',
      daily_streak: 0,
      effective_daily_streak: 0,
      best_daily_streak: 0,
      lootbox_pity: 0,
      golden_pity_threshold: 0,
      splatted_until: null,
      basil_buff_charges: 0,
      tomatoes_thrown: 0,
      tomatoes_landed: 0,
      tomatoes_dodged: 0,
      times_hit: 0,
      duels_won: 0,
      duels_lost: 0,
      inventory: []
    },
    manageable_roles: [],
    promotion_targets: [],
    actor_permissions: {
      can_timeout: false,
      can_kick: false,
      can_ban: false,
      can_manage_roles: false,
      can_promote_staff: false,
      can_graduate: false,
      can_manage_tomato: false,
      can_manage_xp: false
    },
    warnings: [],
    notes: [],
    legacy_notes: null,
    recent_mod_logs: [],
    escalation: null,
    has_community_profile: sandboxProfiles(state).some(row => row.user_id === id)
  };
}
