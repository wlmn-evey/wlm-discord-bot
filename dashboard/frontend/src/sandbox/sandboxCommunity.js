import { SANDBOX_GUILD_ID, SANDBOX_USER } from './constants';
import { SandboxHttpError } from './runtime';

const MAX_XP = 100_000_000;
const ADMIN_DAILY_CAP = 50_000;
const DAY = 86_400_000;

// Keep sample profiles, the directory, adjustments and exports on src/db/levels.rs's curve.
export function xpProgress(xp) {
  let level = 1;
  let remaining = Math.max(0, Math.min(MAX_XP, xp));
  let needed = 155;
  while (remaining >= needed) {
    remaining -= needed;
    level += 1;
    needed = 5 * level * level + 50 * level + 100;
  }
  return { level, xp_into_level: remaining, xp_for_next_level: needed };
}

function ledgerEntry(member, amount, source, reason, id, createdAt = new Date().toISOString()) {
  return {
    id, user_id: member.user_id, user_name: member.display_name, user_avatar_url: member.avatar_url,
    amount, source, reason, created_at: createdAt, idempotency_key: null,
    actor_id: source === 'system' ? null : SANDBOX_USER.user_id,
    actor_name: source === 'system' ? null : SANDBOX_USER.display_name,
  };
}

// One opening balance per sample member. Keep the same history for filtered
// rankings, the audit ledger and exports, including sessions created before XP support.
function ledger(state) {
  return state.modules.xp.ledger ??= state.sampleMembers
    .filter((member) => member.xp > 0)
    .sort((a, b) => a.joined_at.localeCompare(b.joined_at))
    .map((member, i) => ledgerEntry(member, member.xp, 'system', 'Practice opening balance', i + 1, member.joined_at))
    .reverse();
}

export function sandboxXpRanking(state, requestedWindow) {
  const window = ['7d', '30d'].includes(requestedWindow) ? requestedWindow : 'all_time';
  const recent = new Map();
  if (window !== 'all_time') {
    const since = Date.now() - (window === '7d' ? 7 : 30) * DAY;
    const resets = new Set();
    for (const { source, user_id, amount, created_at } of ledger(state)) {
      if (source === 'reset' || Date.parse(created_at) < since) break;
      if (source === 'user_reset') resets.add(user_id);
      if (!resets.has(user_id)) recent.set(user_id, (recent.get(user_id) || 0) + amount);
    }
  }
  const rows = state.sampleMembers.map(({ user_id, display_name, avatar_url, xp }) => ({
    user_id, display_name, avatar_url, xp, ...xpProgress(xp),
    period_xp: window === 'all_time' ? xp : recent.get(user_id) || 0,
  }))
    .filter((m) => m.period_xp > 0)
    .sort((a, b) => b.period_xp - a.period_xp || a.user_id.localeCompare(b.user_id))
    .map((row, index) => ({ ...row, rank: index + 1 }));
  return { rows, window };
}

function applyXp(state, member, next, source, reason) {
  const entries = ledger(state);
  const delta = next - member.xp;
  if (delta > 0) {
    const today = new Date().toISOString().slice(0, 10);
    const used = entries.filter((row) => row.user_id === member.user_id && row.source === 'admin_award'
      && row.created_at.startsWith(today)).reduce((sum, row) => sum + Math.max(0, row.amount), 0);
    if (used + delta > (state.modules.xp.settings.admin_daily_award_cap ?? ADMIN_DAILY_CAP)) {
      throw new SandboxHttpError('This award would exceed the daily admin XP cap for this member.');
    }
  }
  if (delta || source === 'user_reset') {
    entries.unshift(ledgerEntry(member, delta, source, reason || '', entries.length + 1));
  }
  member.xp = next;
  member.level = xpProgress(next).level;
}

export function handleCommunityRoute(state, { pathname, method, searchParams, body, settingsRequest }) {
  const xp = state.modules.xp;
  const respond = (data) => ({ handled: true, mutated: method !== 'GET', data });
  const tail = pathname.split('/').pop();

  if (method === 'GET' && pathname === '/api/community/stats') {
    const { rows, window } = sandboxXpRanking(state, searchParams.get('xp_window'));
    const offset = Math.max(0, Number(searchParams.get('xp_offset') || 0));
    const limit = Math.min(100, Math.max(1, Number(searchParams.get('xp_limit') || 20)));
    return respond({
      selected_xp_window: window,
      total_ranked_users: rows.length,
      xp_leaderboard: rows.slice(offset, offset + limit),
      // No sample members have played Tomato yet. Do not invent game activity.
      tomato_economy: {
        total_players: 0, total_coins: 0, total_thrown: 0, total_landed: 0, total_dodged: 0,
        opted_out_count: 0, total_perfect_catches: 0, total_duels: 0,
      },
      tomato_scope_shared: false, tomato_network_name: null,
      selected_tomato_category: searchParams.get('tomato_category') || 'thrown',
      selected_tomato_total: 0, selected_tomato_board: [], top_throwers: [], top_dodgers: [], top_coins: [],
    });
  }

  if (settingsRequest && pathname === '/api/community/public-leaderboard/settings') {
    if (method === 'PUT') {
      const { enabled, show_xp, show_tomato } = body;
      state.modules.publicLeaderboard = { enabled, show_xp, show_tomato, updated_at: new Date().toISOString() };
    }
    return respond({
      guild_id: SANDBOX_GUILD_ID, enabled: false, show_xp: true, show_tomato: true,
      updated_at: '', ...state.modules.publicLeaderboard,
    });
  }

  if (method === 'POST' && /^\/api\/community\/xp\/\d+$/.test(pathname)) {
    const member = state.sampleMembers.find((m) => m.user_id === tail);
    if (!member || member.is_bot) throw new SandboxHttpError('Select a member who can earn XP.');
    const { action, amount, reason } = body;
    const old = member.xp;
    let next;
    if (action === 'reset') next = 0;
    else if (action === 'set' && Number.isInteger(amount) && amount >= 0 && amount <= MAX_XP) next = amount;
    else if (action === 'add' && Number.isInteger(amount) && amount && Math.abs(amount) <= 1_000_000) {
      next = Math.min(MAX_XP, Math.max(0, old + amount));
    } else throw new SandboxHttpError('Enter a valid XP adjustment.');
    applyXp(state, member, next, action === 'reset' ? 'user_reset' : 'admin_award', reason);
    return respond({ user_id: tail, old_xp: old, old_level: xpProgress(old).level,
      new_xp: next, new_level: member.level, unlocked_rewards: [] });
  }

  if (method === 'GET' && pathname === '/api/xp/ledger') {
    const user = searchParams.get('user_id');
    const source = searchParams.get('source');
    const offset = Math.max(0, Number(searchParams.get('offset') || 0));
    const limit = Math.min(100, Math.max(1, Number(searchParams.get('limit') || 50)));
    const entries = ledger(state).filter((entry) => (!user || entry.user_id === user)
      && (!source || source === 'all' || entry.source === source));
    return respond({ entries: entries.slice(offset, offset + limit), total: entries.length, offset, limit });
  }

  if (method === 'POST' && pathname === '/api/xp/reset/guild/preview') {
    const members = state.sampleMembers.filter((m) => m.xp > 0);
    xp.preview = {
      affected_users: members.length,
      total_xp: members.reduce((total, member) => total + member.xp, 0),
      confirmation_token: crypto.getRandomValues(new Uint32Array(4)).join('-'),
      expires_at: new Date(Date.now() + 600_000).toISOString(),
    };
    return respond(xp.preview);
  }
  if (method === 'POST' && pathname === '/api/xp/reset/guild') {
    if (!xp.preview || body?.confirmation_token !== xp.preview.confirmation_token
      || Date.now() >= Date.parse(xp.preview.expires_at)) {
      throw new SandboxHttpError('Preview the XP reset again before confirming.');
    }
    delete xp.preview;
    const members = state.sampleMembers.filter((m) => m.xp > 0);
    const total = members.reduce((sum, m) => sum + m.xp, 0);
    members.forEach((member) => applyXp(state, member, 0, 'reset', body.reason));
    return respond({ users_reset: members.length, total_xp_cleared: total });
  }

  if (settingsRequest && pathname === '/api/xp/settings') {
    if (method === 'PUT') {
      const { excluded_role_ids, ...settings } = body;
      Object.assign(xp.settings, settings);
      if (Array.isArray(excluded_role_ids)) xp.excluded_role_ids = excluded_role_ids;
    }
    return respond({
      settings: { admin_daily_award_cap: ADMIN_DAILY_CAP, ...xp.settings },
      excluded_role_ids: xp.excluded_role_ids,
      multipliers: xp.multipliers,
    });
  }
  if (/^\/api\/xp\/multipliers\/\d+$/.test(pathname)) {
    const others = xp.multipliers.filter((m) => m.role_id !== tail);
    if (method === 'DELETE') {
      const deleted = others.length < xp.multipliers.length;
      xp.multipliers = others;
      return respond({ deleted, role_id: tail });
    }
    if (method === 'PUT') {
      const role = state.roles.find((r) => r.id === tail);
      if (!role) throw new SandboxHttpError('Choose an existing role.');
      const now = new Date().toISOString();
      const row = {
        role_id: tail, role_name: role.name, role_color: null, multiplier: body.multiplier,
        created_at: xp.multipliers.find((m) => m.role_id === tail)?.created_at || now, updated_at: now,
      };
      xp.multipliers = [...others, row].sort((a, b) => b.multiplier - a.multiplier);
      return respond(row);
    }
  }
  if (settingsRequest && pathname === '/api/xp/level-rewards') {
    if (method === 'PUT') {
      const role = state.roles.find((r) => r.id === body.role_id);
      if (!role) throw new SandboxHttpError('Choose an existing reward role.');
      const reward = {
        level: Number(body.level), role_id: role.id, role_name: role.name, bonus_coins: Number(body.bonus_coins || 0),
        created_at: new Date().toISOString(), bot_can_manage: role.bot_can_manage, role_color: null,
      };
      xp.level_rewards = [...xp.level_rewards.filter((r) => r.level !== reward.level), reward]
        .sort((a, b) => a.level - b.level);
      return respond({ ok: true, reward, rewards: xp.level_rewards });
    }
    return respond({ rewards: xp.level_rewards, max_level: 386 });
  }
  if (method === 'DELETE' && /^\/api\/xp\/level-rewards\/\d+$/.test(pathname)) {
    const level = Number(tail);
    const next = xp.level_rewards.filter((r) => r.level !== level);
    const deleted = next.length < xp.level_rewards.length;
    xp.level_rewards = next;
    return respond({ deleted, level });
  }
  return { handled: false };
}
