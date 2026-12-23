import { SANDBOX_GUILD_ID, SANDBOX_USER } from './constants';
import { sandboxDirectory, sandboxDossier, sandboxProfiles, sandboxProfileList } from './sandboxMembers';
import { SandboxHttpError } from './runtime';
import { handleAppealsRoute, sandboxWaitingAppeals } from './sandboxAppeals';
import { handleCommunityRoute } from './sandboxCommunity';
import { SANDBOX_IDS } from './sandboxFixtures';
import { sandboxWaitingList } from './sandboxWaiting';
import { computeBotHierarchy } from './sandboxSimulators';
import { DEFAULT_FLAG_POLICY } from '../components/moderation/flagPolicyDefaults';

const setupActions = new Set([
  '/api/actions/setup-waiting-room',
  '/api/actions/setup-qa-panel',
  '/api/actions/setup-suggestion-panel',
  '/api/actions/setup-ask-mod-panel',
  '/api/actions/setup-roles-panel',
  '/api/actions/setup-census-panel',
]);

function sampleNewcomers(state) {
  const threshold = Number(state.config.welcome_graduation_threshold ?? 50);
  const members = state.sampleMembers
    .filter((m) => m.role_ids.includes(SANDBOX_IDS.ROLE_FRESH_FACES))
    .map((m) => ({
      id: m.user_id,
      name: m.username,
      display_name: m.display_name,
      avatar_url: '',
      joined_at: m.joined_at,
      message_count: m.message_count,
      ready_for_graduation: m.message_count >= threshold,
      graduation_queued: false,
      queued_at: null,
      queued_by_name: null,
    }))
    .sort((a, b) => b.message_count - a.message_count);
  return {
    graduation_threshold: threshold,
    ready_count: members.filter((m) => m.ready_for_graduation).length,
    total: members.length,
    members,
  };
}

function sampleWaitingRoom(state) {
  return state.sampleMembers.filter((m) => m.role_ids.includes(SANDBOX_IDS.ROLE_WAITING));
}

function sampleWelcomeQueue(state) {
  state.welcomeQueue ??= state.sampleMembers
    .filter(member => member.role_ids.includes(SANDBOX_IDS.ROLE_FRESH_FACES))
    .slice(0, 3)
    .map((member, index) => ({
      id: index + 1,
      user_id: member.user_id,
      username: member.username,
      display_name: member.display_name,
      status: index === 0 ? 'claimed' : 'pending',
      claimed_by: index === 0 ? '999999999999990101' : null,
      claimed_by_name: index === 0 ? 'Alex (they/them)' : null,
      notes: index === 0 ? 'Greeted in #welcome-chat.' : '',
      claimed_at: index === 0 ? new Date().toISOString() : null,
      message_count: member.message_count,
      xp: member.xp,
      approved_at: member.joined_at,
      updated_at: member.joined_at,
      avatar_url: member.avatar_url || null,
      checkins_sent: 0,
      checkins_pending: 0,
      joined_at: member.joined_at,
      created_at: member.joined_at,
    }));
  return state.welcomeQueue;
}

export function handleSupportingSandboxRoute(state, { pathname, searchParams, method, body }) {
  const settingsRequest = method === 'GET' || (method === 'PUT' && body && typeof body === 'object');
  // 1. Dashboard overview
  if (method === 'GET' && pathname === '/api/overview') {
    const nowIso = new Date().toISOString();
    // Use the same sample records as the destination queues. Never send staff
    // looking for synthetic work that does not exist on the next screen.
    const newcomers = sampleNewcomers(state);
    const inquiries = state.modules.askMod.inquiries || [];
    return {
      handled: true,
      data: {
        bot_logged_in: true,
        bot_error: null,
        uptime_seconds: 86420,
        guild_id: SANDBOX_GUILD_ID,
        guild_name: state.guild.guild_name,
        network_name: null,
        share_tomato_economy: false,
        share_privacy_preferences: false,
        share_givebutter_supporters: true,
        total_members: state.memberStats.total_members,
        cached_members: state.memberStats.total_members,
        online_members: state.memberStats.online_members,
        new_in_town_count: newcomers.total,
        ready_for_graduation_count: newcomers.ready_count,
        waiting_room_count: sampleWaitingRoom(state).length,
        active_locks_count: 0,
        open_flags_count: 0,
        pending_suggestions_count: 0,
        active_ask_mod_count: inquiries.filter((q) => ['open', 'claimed'].includes(q.status)).length,
        sam_channels_count: 0,
        avg_sam_health_score: null,
        unavailable_sections: [],
        scheduled_jobs: [
          { name: 'pronoun_enforcement', label: 'Pronoun Enforcement', last_run_at: nowIso },
          { name: 'welcome_checkins', label: 'Welcome Check-Ins', last_run_at: nowIso },
          { name: 'sam_digest', label: 'Channel Health Digest', last_run_at: nowIso },
        ],
        recent_flags: [],
      },
    };
  }

  if (method === 'GET' && pathname === '/api/waiting') {
    return {
      handled: true,
      data: sandboxWaitingList({
        waitingRoom: sampleWaitingRoom(state),
        welcomeQueue: sampleWelcomeQueue(state),
        readyToGraduate: sampleNewcomers(state).members.filter((m) => m.ready_for_graduation),
        inquiries: state.modules.askMod.inquiries || [],
        appeals: sandboxWaitingAppeals(state),
      }),
    };
  }

  // 2. Members search & directory
  if (method === 'GET' && pathname === '/api/members') {
    const q = (searchParams.get('q') || '').trim().toLowerCase();
    const limit = Math.min(100, Math.max(1, Number(searchParams.get('limit') || 20)));
    const filtered = state.sampleMembers.filter((m) => {
      if (!q) return true;
      return (
        m.display_name.toLowerCase().includes(q) ||
        m.username.toLowerCase().includes(q) ||
        String(m.user_id).includes(q)
      );
    });
    const roleMap = new Map(state.roles.map((r) => [String(r.id), r]));
    return {
      handled: true,
      data: {
        members: filtered.slice(0, limit).map((m) => ({
          id: m.user_id,
          user_id: m.user_id,
          username: m.username,
          global_name: m.global_name,
          nick: m.nick,
          display_name: m.display_name,
          avatar_url: m.avatar_url,
          is_bot: m.is_bot,
          is_staff: m.is_staff,
          joined_at: m.joined_at,
          roles: m.role_ids
            .map((id) => roleMap.get(String(id)))
            .filter(Boolean)
            .map((r) => ({ id: r.id, name: r.name, color: r.color })),
          message_count: m.message_count,
          xp: m.xp,
          level: m.level,
        })),
        total: filtered.length,
      },
    };
  }

  if (method === 'GET' && pathname === '/api/members/directory') {
    return { handled: true, data: sandboxDirectory(state, searchParams) };
  }

  if (method === 'GET' && pathname === '/api/members/stats') {
    const stats = state.memberStats;
    const topRoles = state.roles
      .filter(role => !role.is_everyone && role.member_count > 0)
      .map(role => ({ ...role, percentage: Math.round(role.member_count * 100 / stats.total_members) }))
      .sort((a, b) => b.member_count - a.member_count);
    return {
      handled: true,
      data: {
        bot_connected: true,
        guild_name: state.guild.guild_name,
        total_members: stats.total_members,
        cached_members: state.sampleMembers.length,
        human_members: stats.human_members,
        bot_count: stats.bot_members,
        graduation_threshold: state.config.welcome_graduation_threshold,
        presence: { online: stats.online_members, idle: 0, dnd: 0, offline: stats.human_members - stats.online_members },
        staff: { total: stats.staff_members },
        onboarding: {
          approved: stats.holding_member_role,
          new_in_town: stats.holding_fresh_faces_role,
          waiting_room: stats.holding_waiting_role,
          pronoun_compliant: stats.matching_pronoun_regex,
          pronoun_missing: stats.missing_pronoun_regex,
        },
        top_roles: topRoles,
      },
    };
  }

  if (method === 'GET' && /^\/api\/members\/\d{15,22}$/.test(pathname)) {
    return { handled: true, data: sandboxDossier(state, pathname.split('/').pop()) };
  }

  // 3. Welcome Wagon
  if (method === 'GET' && pathname === '/api/welcome-wagon/new-members') {
    return {
      handled: true,
      data: {
        bot_connected: true,
        ...sampleNewcomers(state),
        queued_count: 0,
        limit: 100,
        offset: 0,
        pending_queue: [],
      },
    };
  }

  const queueAction = pathname.match(/^\/api\/welcome-wagon\/queue\/(\d+)\/(claim|unclaim|engage|revert|note|escalate|resolve-escalation)$/);
  if ((method === 'GET' && pathname === '/api/welcome-wagon/queue') || queueAction) {
    const queue = sampleWelcomeQueue(state);
    if (queueAction) {
      const [, id, action] = queueAction;
      if (method !== (action === 'note' ? 'PUT' : 'POST')) return { handled: false };
      const item = queue.find(row => row.user_id === id);
      if (!item) throw new SandboxHttpError('Welcome queue member not found.', { status: 404 });
      const now = new Date().toISOString();
      switch (action) {
        case 'claim':
          if (item.claimed_by && item.claimed_by !== SANDBOX_USER.user_id && !body?.force) {
            throw new SandboxHttpError('Another volunteer already claimed this member.', { status: 409 });
          }
          item.claimed_by = SANDBOX_USER.user_id;
          item.claimed_by_name = SANDBOX_USER.display_name;
          item.claimed_at = now;
          if (item.status === 'pending') item.status = 'claimed';
          break;
        case 'unclaim':
          item.claimed_by = null;
          item.claimed_by_name = null;
          item.claimed_at = null;
          if (item.status === 'claimed') item.status = 'pending';
          break;
        case 'engage':
          item.status = 'engaged';
          item.engaged_by = SANDBOX_USER.user_id;
          item.engaged_by_name = SANDBOX_USER.display_name;
          item.engaged_at = now;
          item.falling_off_flagged_at = null;
          break;
        case 'revert':
          if (item.status !== 'engaged') throw new SandboxHttpError('Member is not engaged.', { status: 409 });
          item.status = item.claimed_by ? 'claimed' : 'pending';
          item.engaged_by = null;
          item.engaged_by_name = null;
          item.engaged_at = null;
          break;
        case 'escalate': {
          const reason = String(body?.reason || '').trim();
          if (!reason || [...reason].length > 500) {
            throw new SandboxHttpError('Enter an escalation reason of 1 to 500 characters.', { status: 400 });
          }
          item.status = 'escalated';
          item.escalation_reason = reason;
          item.escalated_by = SANDBOX_USER.user_id;
          item.escalated_by_name = SANDBOX_USER.display_name;
          item.escalated_at = now;
          break;
        }
        case 'resolve-escalation': {
          if (item.status !== 'escalated') throw new SandboxHttpError('Member is not escalated.', { status: 409 });
          const next = body?.next_status || 'pending';
          if (!['claimed', 'pending', 'engaged'].includes(next)) {
            throw new SandboxHttpError('Invalid resolution status.', { status: 400 });
          }
          item.status = next === 'claimed' && !item.claimed_by ? 'pending' : next;
          item.escalation_reason = null;
          item.escalated_by = null;
          item.escalated_by_name = null;
          item.escalated_at = null;
          break;
        }
        case 'note': {
          const notes = String(body?.notes || '').trim();
          if ([...notes].length > 1000) throw new SandboxHttpError('Maximum note length is 1,000 characters.', { status: 400 });
          item.notes = notes;
          break;
        }
      }
      item.updated_at = now;
      return { handled: true, mutated: true, data: item };
    }
    const counts = { pending: 0, claimed: 0, engaged: 0, escalated: 0, falling_off: 0, claimed_by_me: 0 };
    for (const item of queue) {
      counts[item.status] += 1;
      if (item.falling_off_flagged_at) counts.falling_off += 1;
      if (item.claimed_by === SANDBOX_USER.user_id && ['claimed', 'escalated'].includes(item.status)) {
        counts.claimed_by_me += 1;
      }
    }
    return {
      handled: true,
      data: { bot_connected: true, items: queue, total: queue.length, counts },
    };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/waiting-room') {
    const waiting = sampleWaitingRoom(state)
      .map((m) => ({
        id: m.user_id,
        username: m.username,
        display_name: m.display_name,
        avatar_url: '',
        joined_at: m.joined_at,
      }));
    return {
      handled: true,
      data: {
        bot_connected: true,
        count: waiting.length,
        total: waiting.length,
        limit: 100,
        offset: 0,
        members: waiting,
      },
    };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/history') {
    return { handled: true, data: { logs: [], total_count: 0, limit: 50, offset: 0 } };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/checkins/overview') {
    return {
      handled: true,
      data: {
        settings: {
          checkin_dms_enabled: false,
          checkin_delays_hours: [24, 72, 168],
          checkin_templates: [],
          falling_off_enabled: true,
          falling_off_days: 7,
          falling_off_channel_id: null,
          ...state.welcomeCheckins,
        },
        stats: { sent: 0, pending: 3 },
        recent_deliveries: [],
      },
    };
  }

  if (method === 'PUT' && settingsRequest && pathname === '/api/welcome-wagon/checkins/settings') {
    state.welcomeCheckins = { ...state.welcomeCheckins, ...body };
    return { handled: true, mutated: true, data: { ok: true } };
  }

  if (method === 'GET' && pathname === '/api/onboarding/self-roles') {
    return { handled: true, data: { groups: [] } };
  }

  if (method === 'GET' && pathname === '/api/onboarding/census') {
    return {
      handled: true,
      data: {
        settings: { enabled: false, prompt_in_welcome_dm: false, intro_text: '' },
        categories: [],
        summary: { total_respondents: 0, categories: [] },
      },
    };
  }

  // 4. Q&A
  if (settingsRequest && pathname === '/api/qa/settings') {
    if (method === 'PUT') {
      Object.assign(state.modules.qa, body);
      return { handled: true, mutated: true, data: { ...state.modules.qa } };
    }
    return { handled: true, data: { ...state.modules.qa } };
  }
  if (method === 'GET' && pathname === '/api/qa/questions') {
    return { handled: true, data: { questions: [], total: 0, limit: 25, offset: 0 } };
  }
  if (method === 'GET' && (pathname === '/api/qa/categories' || pathname === '/api/qa/tags')) {
    return { handled: true, data: { categories: [], tags: [] } };
  }

  // 5. Ask a Mod
  if (settingsRequest && pathname === '/api/ask-mod/settings') {
    if (method === 'PUT') {
      const next = { ...body };
      if (next.sla_minutes !== undefined) {
        const mins = Number(next.sla_minutes);
        if (!Number.isFinite(mins) || mins < 5 || mins > 10080) {
          const err = new Error('SLA reminder threshold must be between 5 and 10080 minutes.');
          err.status = 400;
          throw err;
        }
        next.sla_minutes = Math.trunc(mins);
      }
      Object.assign(state.modules.askMod, next);
      return {
        handled: true,
        mutated: true,
        data: {
          ...state.modules.askMod,
          ping_role_ids_list: state.modules.askMod.ping_role_ids || [],
          fallback_mod_role_ids: [SANDBOX_IDS.ROLE_MODERATOR],
          fallback_mod_log_channel_id: state.config?.mod_log_channel_id || null,
        },
      };
    }
    return {
      handled: true,
      data: {
        ...state.modules.askMod,
        ping_role_ids_list: state.modules.askMod.ping_role_ids || [],
        fallback_mod_role_ids: [SANDBOX_IDS.ROLE_MODERATOR],
        fallback_mod_log_channel_id: state.config?.mod_log_channel_id || null,
      },
    };
  }
  if (method === 'GET' && pathname === '/api/ask-mod/inquiries') {
    const slaEnabled = Boolean(state.modules.askMod.sla_reminder_enabled);
    const slaMinutes = Math.min(10080, Math.max(5, Number(state.modules.askMod.sla_minutes ?? 60)));
    const nowMs = Date.now();
    const rawInquiries = Array.isArray(state.modules.askMod.inquiries)
      ? state.modules.askMod.inquiries
      : [];
    const inquiries = rawInquiries.map((row) => {
      const createdMs = Date.parse(row.created_at || '');
      const ageMinutes = Number.isFinite(createdMs) ? (nowMs - createdMs) / 60000 : 0;
      const slaBreached =
        slaEnabled && row.status === 'open' && !row.claimed_by && ageMinutes >= slaMinutes;
      return {
        sla_reminded_at: null,
        ...row,
        sla_breached: slaBreached,
      };
    });
    return {
      handled: true,
      data: {
        counts: { open: 0, claimed: 0, closed: 0, awaiting_staff: 0 },
        inquiries,
        total: inquiries.length,
        limit: 25,
        offset: 0,
      },
    };
  }

  // 6. Suggestions
  if (settingsRequest && pathname === '/api/suggestions/settings') {
    if (method === 'PUT') {
      Object.assign(state.modules.suggestions, body);
      return { handled: true, mutated: true, data: { ...state.modules.suggestions } };
    }
    return { handled: true, data: { ...state.modules.suggestions } };
  }
  if (method === 'GET' && pathname === '/api/suggestions') {
    return {
      handled: true,
      data: {
        counts: { pending: 0, approved: 0, rejected: 0, implemented: 0 },
        suggestions: [],
        total: 0,
        limit: 25,
        offset: 0,
      },
    };
  }

  // 7. XP & Community
  if (pathname.startsWith('/api/community/') || pathname.startsWith('/api/xp/')) {
    return handleCommunityRoute(state, { pathname, method, searchParams, body, settingsRequest });
  }

  // 8. Donations
  if (settingsRequest && pathname === '/api/admin/donations/settings') {
    if (method === 'PUT') {
      Object.assign(state.modules.donations, body);
      return { handled: true, mutated: true, data: { ...state.modules.donations } };
    }
    return { handled: true, data: { ...state.modules.donations } };
  }
  if (method === 'GET' && pathname === '/api/admin/donations/overview') {
    return {
      handled: true,
      data: {
        verified_supporters: 42,
        pending_claims: 0,
        recent_webhooks: 0,
        settings: { ...state.modules.donations },
      },
    };
  }
  if (
    method === 'GET' &&
    (pathname === '/api/admin/donations/links' ||
      pathname === '/api/admin/donations/reconciliation' ||
      pathname === '/api/admin/donations/webhooks')
  ) {
    return { handled: true, data: { items: [], links: [], records: [], webhooks: [], total: 0 } };
  }

  // 9. Goose & Announcements
  if (settingsRequest && pathname === '/api/goose/settings') {
    if (method === 'PUT') {
      Object.assign(state.modules.goose, body);
      return { handled: true, mutated: true, data: { ...state.modules.goose } };
    }
    return { handled: true, data: { ...state.modules.goose } };
  }
  if (method === 'GET' && pathname === '/api/goose/active') {
    return { handled: true, data: { active: null, history: [] } };
  }
  if (settingsRequest && pathname === '/api/announcements/settings') {
    const config = state.modules.announcements;
    if (method === 'PUT') {
      Object.assign(config, body);
      config.birthday_enabled = Boolean(body.birthday_announcements_enabled);
      config.updated_at = new Date().toISOString();
    }
    const profiles = sandboxProfiles(state);
    return {
      handled: true,
      mutated: method === 'PUT',
      data: {
        settings: {
          guild_id: SANDBOX_GUILD_ID,
          scheduled_announcements_enabled: config.scheduled_announcements_enabled ?? true,
          birthday_announcements_enabled: config.birthday_announcements_enabled ?? config.birthday_enabled,
          birthday_channel_id: config.birthday_channel_id,
          guild_timezone: config.guild_timezone ?? 'UTC',
          birthday_announce_hour: config.birthday_announce_hour ?? config.birthday_hour_utc,
          birthday_message_template: config.birthday_message_template,
          updated_at: config.updated_at,
        },
        scheduled_counts: { pending: state.scheduledMessages?.length || 0, posted: 0, failed: 0 },
        total_profiles: profiles.length,
        profiles_with_birthday: profiles.filter(row => row.birthday_month != null).length,
        last_scheduled_sweep: null,
        last_birthday_sweep: null,
      },
    };
  }
  if (method === 'POST' && pathname === '/api/announcements/birthdays/run') {
    return { handled: true, data: { skipped_reason: 'Practice only. No birthday wishes were posted to Discord.' } };
  }
  if (pathname.startsWith('/api/announcements/scheduled')) {
    return handleScheduledPractice(state, { pathname, searchParams, method, body });
  }
  if (method === 'GET' && pathname === '/api/admin/member-profiles') {
    return { handled: true, data: sandboxProfileList(state, searchParams) };
  }
  const profileMatch = pathname.match(/^\/api\/admin\/member-profiles\/(\d+)$/);
  if (method === 'GET' && profileMatch) {
    const profile = sandboxProfiles(state).find(row => row.user_id === profileMatch[1]);
    if (!profile) throw new SandboxHttpError('No community profile found for that member.', { status: 404 });
    return { handled: true, data: { profile, birthday_opted_out: profile.id === 3 } };
  }

  // 10. Automod & Moderation
  const ruleMatch = pathname.match(/^\/api\/automod\/rules(?:\/(\d+)(\/promote)?)?$/);
  if (ruleMatch) {
    const rules = state.modules.automodRules;
    const [, rawId, promote] = ruleMatch;
    if (!rawId && method === 'GET') return { handled: true, data: { rules } };
    if (!rawId && method === 'POST') {
      const id = Math.max(0, ...rules.map(rule => rule.id)) + 1;
      const rule = { ...body, id, hit_count: 0, last_triggered_at: null, created_by: SANDBOX_USER.user_id };
      rules.push(rule);
      return { handled: true, mutated: true, data: rule };
    }
    if (rawId) {
      const index = rules.findIndex(rule => String(rule.id) === rawId);
      if (index < 0) throw new SandboxHttpError('AutoMod rule not found.', { status: 404 });
      const rule = rules[index];
      if (promote && method === 'POST') {
        if (rule.tier === 'enforce') throw new SandboxHttpError('Rule is already enforcing.', { status: 409 });
        rule.tier = rule.tier === 'shadow' ? 'soft' : 'enforce';
      } else if (!promote && method === 'PUT') {
        Object.assign(rule, body, { id: rule.id });
      } else if (!promote && method === 'DELETE') {
        rules.splice(index, 1);
      } else {
        return { handled: false };
      }
      return { handled: true, mutated: true, data: rule };
    }
  }
  if (method === 'GET' && pathname === '/api/automod/proposals') {
    return { handled: true, data: { proposals: [], eligible_rules: state.modules.automodRules } };
  }
  if (method === 'GET' && pathname === '/api/moderation/escalation') {
    return { handled: true, data: { tiers: [] } };
  }
  if (method === 'GET' && pathname === '/api/moderation/raid-mode') {
    return { handled: true, data: { active: false, triggered_at: null, reason: null } };
  }
  const appealsAnswer = handleAppealsRoute(state, { pathname, searchParams, method, body });
  if (appealsAnswer.handled) return appealsAnswer;
  if (
    method === 'GET' &&
    (pathname === '/api/moderation/locks' ||
      pathname === '/api/moderation/bans' ||
      pathname === '/api/moderation/temp-bans' ||
      pathname === '/api/moderation/templates' ||
      pathname === '/api/flags' ||
      pathname === '/api/flags/abuse/restrictions' ||
      pathname === '/api/flags/abuse/events')
  ) {
    return {
      handled: true,
      data: {
        bot_connected: true,
        active_count: 0,
        total_count: 0,
        locks: [],
        bans: [],
        temp_bans: [],
        templates: [],
        flags: [],
        warnings: [],
        restrictions: [],
        events: [],
        total: 0,
      },
    };
  }
  if (settingsRequest && pathname === '/api/flags/abuse/settings') {
    const policy = {
      ...DEFAULT_FLAG_POLICY,
      guild_id: SANDBOX_GUILD_ID,
      updated_at: '',
      ...state.modules.flagPolicy,
    };
    if (method === 'PUT') {
      for (const key of Object.keys(DEFAULT_FLAG_POLICY)) {
        if (typeof body[key] === typeof DEFAULT_FLAG_POLICY[key]) policy[key] = body[key];
      }
      policy.updated_at = new Date().toISOString();
      state.modules.flagPolicy = policy;
    }
    return { handled: true, mutated: method === 'PUT', data: policy };
  }

  // 11. Roles Matrix & Channels Studio
  if (method === 'GET' && pathname === '/api/roles/matrix') {
    const hierarchy = computeBotHierarchy(state);
    return {
      handled: true,
      data: {
        bot_connected: true,
        guild_id: SANDBOX_GUILD_ID,
        guild_name: state.guild.guild_name,
        bot_top_role_id: hierarchy.botTopRoleId,
        bot_top_position: hierarchy.botTopRolePosition,
        bot_is_admin: false,
        bot_can_manage_roles: true,
        bot_can_manage_channels: true,
        actor_can_edit: true,
        actor_top_position: 99,
        actor_can_manage_roles: true,
        actor_is_discord_admin: true,
        actor_is_guild_owner: true,
        actor_is_unrestricted: true,
        actor_effective_permissions: '8',
        roles: state.roles.map((r) => ({
          id: r.id,
          name: r.name,
          color: r.color,
          position: r.position,
          managed: r.managed,
          hoist: r.hoist,
          mentionable: r.mentionable,
          is_everyone: Boolean(r.is_everyone),
          is_bot_top_role: r.id === hierarchy.botTopRoleId,
          member_count: r.member_count,
          permissions: r.is_staff ? '8' : '104324673',
          permission_tags: r.is_staff ? ['Moderator'] : [],
          role_kind: r.managed ? 'bot' : r.is_staff ? 'staff' : 'member',
          bot_badges: [],
          can_reorder: !r.managed && !r.is_everyone && r.position < hierarchy.botTopRolePosition,
          bot_can_manage: !r.managed && !r.is_everyone && r.position < hierarchy.botTopRolePosition,
          usages: [],
        })),
        channels: state.channels.map((c) => ({
          id: c.id,
          name: c.name,
          kind: c.kind,
          position: c.position,
          parent_id: c.parent_id,
          parent_name: c.parent_name,
          nsfw: false,
          bot_can_manage: true,
          synced_with_parent: true,
          member_overwrite_count: 0,
          access: {},
        })),
      },
    };
  }

  if (method === 'GET' && pathname === '/api/channels/studio') {
    return {
      handled: true,
      data: {
        bot_connected: true,
        guild_id: SANDBOX_GUILD_ID,
        guild_name: state.guild.guild_name,
        has_community: state.guild.has_community,
        channels: state.channels.map((c) => ({
          id: c.id,
          name: c.name,
          kind: c.kind,
          parent_id: c.parent_id,
          parent_name: c.parent_name,
          position: c.position,
          topic: c.topic,
          nsfw: false,
          rate_limit_per_user: 0,
          default_auto_archive_duration: 1440,
          default_thread_rate_limit_per_user: null,
          bitrate: null,
          user_limit: null,
          rtc_region: null,
          video_quality_mode: null,
          available_tags: [],
          default_sort_order: null,
          default_forum_layout: null,
          default_reaction_emoji: null,
          require_tag: false,
          flags: 0,
          overwrite_count: c.is_private ? 2 : 0,
          role_overwrite_count: c.is_private ? 2 : 0,
          member_overwrite_count: 0,
          sync_status: 'synced',
          bot_can_manage: true,
          bot_can_sync_permissions: true,
          actor_can_manage: true,
          actor_can_sync_permissions: true,
          is_discord_system_protected: false,
          lock_status: null,
          usages: [],
        })),
        roles: state.roles,
        emojis: [],
      },
    };
  }

  // 12. SAM, Audit Log, Privacy Admin, Sessions, Panel setup actions
  if (method === 'GET' && (pathname === '/api/sam/reports' || pathname === '/api/sam/history')) {
    return { handled: true, data: { reports: [], history: [], summary: { total_channels: 10, avg_score: 88 } } };
  }
  if (method === 'GET' && pathname === '/api/audit-log') {
    return { handled: true, data: { entries: [], total: 0, limit: 50, offset: 0 } };
  }
  if (method === 'GET' && pathname.startsWith('/api/admin/privacy/')) {
    return {
      handled: true,
      data: {
        dsrs: [],
        archive: [],
        total: 0,
        settings: { retention_days: 365, privacy_policy_url: '' },
      },
    };
  }
  if (method === 'GET' && pathname === '/api/admin/sessions') {
    return { handled: true, data: { sessions: [] } };
  }
  if (method === 'POST' && setupActions.has(pathname)) {
    return {
      handled: true,
      data: {
        ok: true,
        message: state.rehearsal.rehearsal_mode
          ? 'Rehearsal Mode active: panel preview verified with zero Discord messages sent.'
          : 'Simulated panel posted inside Northwind Makers Sandbox.',
      },
    };
  }
  if (method === 'POST' && pathname === '/api/actions/sync-commands') {
    return {
      handled: true,
      data: { ok: true, message: 'Slash commands verified inside Northwind Makers Sandbox.' },
    };
  }

  return { handled: false };
}

// Practice scheduling only affects synthetic state in this tab. It has no send worker.
function handleScheduledPractice(state, { pathname, searchParams, method, body }) {
  const match = pathname.match(/^\/api\/announcements\/scheduled(?:\/(\d+))?$/);
  if (!match) return { handled: false };
  const rows = state.scheduledMessages || [];
  const id = match[1] ? Number(match[1]) : null;
  if (id === null && method === 'GET') {
    const status = searchParams.get('status');
    const limit = Math.max(1, Math.min(100, Number(searchParams.get('limit') || 20)));
    const offset = Math.max(0, Number(searchParams.get('offset') || 0));
    const filtered = status && !['pending', 'all'].includes(status) ? [] : rows;
    const data = filtered.slice(offset, offset + limit);
    return { handled: true, data: {
      data, counts: { pending: rows.length, posted: 0, failed: 0 },
      pagination: { total: filtered.length, limit, offset, has_more: offset + data.length < filtered.length },
    } };
  }
  if (id === null ? method !== 'POST' : !['PUT', 'DELETE'].includes(method)) return { handled: false };
  const previous = rows.find(row => row.id === id);
  if (id !== null && !previous) throw new SandboxHttpError('No pending announcement found.', { status: 404 });
  if (method === 'DELETE') {
    state.scheduledMessages = rows.filter(row => row.id !== id);
    return { handled: true, mutated: true, data: { removed: true } };
  }
  const channel = state.channels.find(ch => ch.id === body?.channel_id && ['text', 'news'].includes(ch.kind));
  const time = Date.parse(body?.scheduled_at);
  const content = String(body?.content ?? '').trim();
  if (!channel || !content || Array.from(content).length > 2000) {
    throw new SandboxHttpError('Choose a text channel and enter a message of up to 2,000 characters.');
  }
  const lead = time - Date.now();
  if (!Number.isFinite(lead) || lead < 60000 || lead > 365 * 86400000) {
    throw new SandboxHttpError('Choose a time at least one minute and at most 365 days from now.');
  }
  const now = new Date().toISOString();
  const message = {
    id: id ?? (state.nextScheduledId || 1), channel_id: channel.id, channel_name: channel.name,
    content, guild_id: SANDBOX_GUILD_ID, mention_mode: body.mention_mode ?? 'none',
    scheduled_at: new Date(time).toISOString(), created_by: SANDBOX_USER.user_id,
    created_by_name: SANDBOX_USER.display_name, status: 'pending',
    created_at: previous?.created_at || now, updated_at: now,
    posted_at: null, posted_message_id: null, failed_at: null, failure_reason: null,
  };
  if (!previous) state.nextScheduledId = message.id + 1;
  state.scheduledMessages = [...rows.filter(row => row.id !== id), message]
    .sort((a, b) => a.scheduled_at.localeCompare(b.scheduled_at));
  return { handled: true, mutated: true, data: { message } };
}
