import { SANDBOX_GUILD_ID } from './constants';
import { SANDBOX_IDS } from './sandboxFixtures';
import { computeBotHierarchy } from './sandboxSimulators';

/**
 * Handles supporting Staff Console endpoints inside the Sandbox so navigating
 * across Dashboard, Members, Welcome Wagon, Q&A, Ask a Mod, Suggestions, XP,
 * Donations, Goose, Announcements, Automod, Roles Studio, and Channels Studio
 * renders realistic data with zero 404 or network errors.
 *
 * Returns `{ handled: true, data, mutated?: boolean }` or `{ handled: false }`.
 */
export function handleSupportingSandboxRoute(state, { pathname, searchParams, method, body }) {
  // 1. Dashboard overview
  if (method === 'GET' && pathname === '/api/overview') {
    const nowIso = new Date().toISOString();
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
        new_in_town_count: state.memberStats.holding_fresh_faces_role,
        ready_for_graduation_count: 14,
        waiting_room_count: state.memberStats.holding_waiting_role,
        active_locks_count: 0,
        open_flags_count: 1,
        pending_suggestions_count: 2,
        active_ask_mod_count: 1,
        sam_channels_count: state.channels.filter((c) => c.kind !== 'category').length,
        avg_sam_health_score: 88.4,
        scheduled_jobs: [
          { name: 'pronoun_enforcement', label: 'Pronoun Enforcement', last_run_at: nowIso },
          { name: 'welcome_checkins', label: 'Welcome Check-Ins', last_run_at: nowIso },
          { name: 'sam_digest', label: 'Channel Health Digest', last_run_at: nowIso },
        ],
        recent_flags: [],
      },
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
    const q = (searchParams.get('q') || '').trim().toLowerCase();
    const limit = Math.min(100, Math.max(1, Number(searchParams.get('limit') || 25)));
    const offset = Math.max(0, Number(searchParams.get('offset') || 0));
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
        bot_connected: true,
        members: filtered.slice(offset, offset + limit).map((m) => ({
          id: m.user_id,
          user_id: m.user_id,
          username: m.username,
          display_name: m.display_name,
          avatar_url: '',
          joined_at: m.joined_at,
          is_staff: m.is_staff,
          is_bot: false,
          roles: m.role_ids
            .map((id) => roleMap.get(String(id)))
            .filter(Boolean)
            .map((r) => ({ id: r.id, name: r.name, color: r.color })),
          xp: m.xp,
          level: m.level,
          message_count: m.message_count,
          active_warnings: 0,
        })),
        total: q ? filtered.length : state.memberStats.human_members,
        limit,
        offset,
      },
    };
  }

  if (method === 'GET' && pathname === '/api/members/stats') {
    return {
      handled: true,
      data: {
        total_members: state.memberStats.total_members,
        human_members: state.memberStats.human_members,
        bot_members: state.memberStats.bot_members,
        online_members: state.memberStats.online_members,
        staff_members: state.memberStats.staff_members,
        newcomers: state.memberStats.holding_fresh_faces_role,
        waiting_room: state.memberStats.holding_waiting_role,
      },
    };
  }

  if (method === 'GET' && /^\/api\/members\/\d{15,22}$/.test(pathname)) {
    const uid = pathname.split('/').pop();
    const m = state.sampleMembers.find((x) => String(x.user_id) === uid) || state.sampleMembers[0];
    const roleMap = new Map(state.roles.map((r) => [String(r.id), r]));
    return {
      handled: true,
      data: {
        member: {
          user_id: m.user_id,
          username: m.username,
          display_name: m.display_name,
          nick: m.nick,
          global_name: m.global_name,
          avatar_url: '',
          joined_at: m.joined_at,
          in_guild: true,
          is_staff: m.is_staff,
          roles: m.role_ids
            .map((id) => roleMap.get(String(id)))
            .filter(Boolean)
            .map((r) => ({ id: r.id, name: r.name, color: r.color })),
        },
        warnings: [],
        notes: [],
        xp: { xp: m.xp, level: m.level, message_count: m.message_count },
      },
    };
  }

  // 3. Welcome Wagon
  if (method === 'GET' && pathname === '/api/welcome-wagon/new-members') {
    const threshold = Number(state.config.welcome_graduation_threshold || 50);
    const newcomers = state.sampleMembers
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
      }));
    return {
      handled: true,
      data: {
        bot_connected: true,
        graduation_threshold: threshold,
        ready_count: newcomers.filter((n) => n.ready_for_graduation).length,
        queued_count: 0,
        total: state.memberStats.holding_fresh_faces_role,
        limit: 100,
        offset: 0,
        pending_queue: [],
        members: newcomers,
      },
    };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/queue') {
    const newcomers = state.sampleMembers
      .filter((m) => m.role_ids.includes(SANDBOX_IDS.ROLE_FRESH_FACES))
      .slice(0, 3)
      .map((m, idx) => ({
        id: idx + 1,
        user_id: m.user_id,
        username: m.username,
        display_name: m.display_name,
        status: idx === 0 ? 'claimed' : 'unclaimed',
        claimed_by: idx === 0 ? '999999999999990101' : null,
        claimed_by_name: idx === 0 ? 'Alex (they/them)' : null,
        notes: idx === 0 ? 'Greeted in #welcome-chat.' : null,
        joined_at: m.joined_at,
        created_at: m.joined_at,
      }));
    return {
      handled: true,
      data: {
        items: newcomers,
        total: newcomers.length,
        counts: { unclaimed: 2, claimed: 1, engaged: 0 },
      },
    };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/waiting-room') {
    const waiting = state.sampleMembers
      .filter((m) => m.role_ids.includes(SANDBOX_IDS.ROLE_WAITING))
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
        count: state.memberStats.holding_waiting_role,
        total: state.memberStats.holding_waiting_role,
        limit: 100,
        offset: 0,
        members: waiting,
      },
    };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/history') {
    return { handled: true, data: { logs: [], total: 0, limit: 50, offset: 0 } };
  }

  if (method === 'GET' && pathname === '/api/welcome-wagon/checkins/overview') {
    return {
      handled: true,
      data: {
        settings: {
          checkin_dm_enabled: false,
          checkin_delay_hours: 72,
          falling_off_enabled: true,
          falling_off_days: 7,
          falling_off_channel_id: null,
        },
        stats: { total_sent: 0, replied: 0, pending: 3 },
        recent: [],
      },
    };
  }

  if (method === 'PUT' && pathname === '/api/welcome-wagon/checkins/settings') {
    return { handled: true, data: { ok: true, ...(body || {}) } };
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
  if (pathname === '/api/qa/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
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
  if (pathname === '/api/ask-mod/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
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
  if (pathname === '/api/suggestions/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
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
  if (pathname === '/api/xp/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
      Object.assign(state.modules.xp.settings, body);
      return {
        handled: true,
        mutated: true,
        data: {
          settings: { ...state.modules.xp.settings },
          excluded_role_ids: state.modules.xp.excluded_role_ids,
          multipliers: state.modules.xp.multipliers,
        },
      };
    }
    return {
      handled: true,
      data: {
        settings: { ...state.modules.xp.settings },
        excluded_role_ids: state.modules.xp.excluded_role_ids,
        multipliers: state.modules.xp.multipliers,
      },
    };
  }
  if (pathname === '/api/xp/level-rewards') {
    if (method === 'PUT' && body && typeof body === 'object') {
      const lvl = Number(body.level);
      const role = state.roles.find((r) => String(r.id) === String(body.role_id));
      const next = state.modules.xp.level_rewards.filter((r) => Number(r.level) !== lvl);
      const entry = {
        level: lvl,
        role_id: body.role_id ? String(body.role_id) : null,
        role_name: role?.name || null,
        bonus_coins: Number(body.bonus_coins || 0),
      };
      next.push(entry);
      next.sort((a, b) => a.level - b.level);
      state.modules.xp.level_rewards = next;
      return { handled: true, mutated: true, data: { ok: true, reward: entry, rewards: next } };
    }
    return { handled: true, data: { rewards: state.modules.xp.level_rewards } };
  }
  if (method === 'DELETE' && /^\/api\/xp\/level-rewards\/\d+$/.test(pathname)) {
    const lvl = Number(pathname.split('/').pop());
    state.modules.xp.level_rewards = state.modules.xp.level_rewards.filter(
      (r) => Number(r.level) !== lvl
    );
    return { handled: true, mutated: true, data: { ok: true, deleted: true } };
  }
  if (method === 'GET' && pathname === '/api/xp/ledger') {
    return { handled: true, data: { entries: [], total: 0, limit: 25, offset: 0 } };
  }
  if (method === 'GET' && pathname === '/api/community/stats') {
    return {
      handled: true,
      data: {
        leaderboard: state.sampleMembers.slice(0, 10).map((m, idx) => ({
          rank: idx + 1,
          user_id: m.user_id,
          username: m.username,
          display_name: m.display_name,
          xp: m.xp,
          level: m.level,
          message_count: m.message_count,
        })),
        total: state.sampleMembers.length,
      },
    };
  }
  if (method === 'GET' && pathname === '/api/community/public-leaderboard/settings') {
    return { handled: true, data: { enabled: false, slug: 'northwind-makers' } };
  }

  // 8. Donations
  if (pathname === '/api/admin/donations/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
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
  if (pathname === '/api/goose/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
      Object.assign(state.modules.goose, body);
      return { handled: true, mutated: true, data: { ...state.modules.goose } };
    }
    return { handled: true, data: { ...state.modules.goose } };
  }
  if (method === 'GET' && pathname === '/api/goose/active') {
    return { handled: true, data: { active: null, history: [] } };
  }
  if (pathname === '/api/announcements/settings') {
    if (method === 'PUT' && body && typeof body === 'object') {
      Object.assign(state.modules.announcements, body);
      return { handled: true, mutated: true, data: { ...state.modules.announcements } };
    }
    return { handled: true, data: { ...state.modules.announcements } };
  }
  if (method === 'GET' && pathname === '/api/announcements/scheduled') {
    return {
      handled: true,
      data: {
        data: [],
        counts: { pending: 0, sent: 0, cancelled: 0 },
        pagination: { total: 0, limit: 20, offset: 0, has_more: false },
      },
    };
  }
  if (method === 'GET' && pathname === '/api/admin/member-profiles') {
    return { handled: true, data: { profiles: [], total: 0 } };
  }

  // 10. Automod & Moderation
  if (method === 'GET' && pathname === '/api/automod/rules') {
    return { handled: true, data: { rules: state.modules.automodRules } };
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
  if (
    method === 'GET' &&
    (pathname === '/api/moderation/locks' ||
      pathname === '/api/moderation/logs' ||
      pathname === '/api/moderation/bans' ||
      pathname === '/api/moderation/appeals' ||
      pathname === '/api/moderation/temp-bans' ||
      pathname === '/api/moderation/templates' ||
      pathname === '/api/flags' ||
      pathname === '/api/flags/abuse/restrictions' ||
      pathname === '/api/flags/abuse/events')
  ) {
    return {
      handled: true,
      data: {
        locks: [],
        logs: [],
        bans: [],
        appeals: [],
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
  if (method === 'GET' && pathname === '/api/flags/abuse/settings') {
    return { handled: true, data: { enabled: true, cooldown_minutes: 15, max_open_flags: 3 } };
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
  if (method === 'POST' && pathname.startsWith('/api/actions/setup-')) {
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
