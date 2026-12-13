import {
  SANDBOX_BOT_NAME,
  SANDBOX_GUILD_ID,
  SANDBOX_STORAGE_KEY,
  buildSandboxGuildDescriptor,
} from './constants';
import { SANDBOX_IDS, createInitialSandboxState } from './sandboxFixtures';
import {
  buildStagedPermissionSummary,
  buildStagedPreviewSummary,
  compilePronounRegex,
  computeBotHierarchy,
  computeSandboxDiscovery,
  matchesPronounPolicy,
  normalizeChannelName,
  simulateSandboxMember,
  simulateSandboxSweeps,
} from './sandboxSimulators';
import {
  applySandboxConfigImport,
  buildSandboxPortableConfigExport,
  previewSandboxConfigImport,
} from './sandboxPortability';
import { sandboxDirectory } from './sandboxMembers';
import { handleSupportingSandboxRoute } from './sandboxSupportingRoutes';
import { sandboxXpRanking } from './sandboxCommunity';

import { SandboxHttpError, notifySandboxChange } from './runtime';
export { SandboxHttpError, subscribeSandboxChanges } from './runtime';

const PURPOSE_TO_SETTING_KEY = Object.freeze({
  waiting_room: 'approval_waiting_room_channel_id',
  mod_log: 'mod_log_channel_id',
  flag_alert: 'flag_alert_channel_id',
  welcome_report: 'welcome_wagon_report_channel_id',
  welcome_celebration: 'welcome_celebration_channel_id',
  falling_off_report: 'falling_off_channel_id',
  level_up: 'level_up_channel_id',
  sam_digest: 'sam_report_channel_id',
  ask_mod_parent: 'ask_mod_parent_channel_id',
  ask_mod_alert: 'ask_mod_staff_alert_channel_id',
  suggestion_board: 'suggestion_board_channel_id',
  suggestion_mod_alert: 'suggestion_mod_alert_channel_id',
  qa_forum: 'qa_default_forum_channel_id',
  qa_mod_alert: 'qa_mod_alert_channel_id',
  qa_helper: 'qa_helper_channel_id',
  donation_alert: 'donation_alert_channel_id',
  goose_channel: 'goose_channel_id',
  birthday_channel: 'birthday_channel_id',
  approval_unapproved: 'approval_unapproved_role_id',
  approval_member: 'approval_member_role_id',
  welcome_wagon: 'welcome_wagon_role_id',
  welcome_new_in_town: 'welcome_new_in_town_role_id',
  flag_moderator: 'flag_moderator_role_ids',
  tomato_splatted: 'tomato_splatted_role_id',
  supporter: 'donation_supporter_role_id',
  qa_helper_role: 'qa_helper_role_id',
});

let cachedState = null;

const sandboxStepUpTokens = new Map();
let sandboxStepUpCounter = 1;

const VALID_SANDBOX_STEP_UP_ACTIONS = new Set([
  'privacy_erasure',
  'session_revoke',
  'role_delete',
  'role_grant_administrator',
  'channel_delete',
]);

function readHeaderCaseInsensitive(headers, targetName) {
  if (!headers || typeof headers !== 'object') return null;
  const lower = targetName.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === lower && typeof v === 'string' && v.trim()) {
      return v.trim();
    }
  }
  return null;
}

function issueSandboxStepUpChallenge(body) {
  const actionType = String(body?.action_type || '').trim().toLowerCase();
  const targetId = String(body?.target_id ?? '').trim();
  if (!VALID_SANDBOX_STEP_UP_ACTIONS.has(actionType)) {
    throw new SandboxHttpError('Unsupported step-up action_type.', {
      status: 400,
      code: 'invalid_action_type',
    });
  }
  if (!targetId) {
    throw new SandboxHttpError('target_id is required for step-up confirmation.', {
      status: 400,
      code: 'invalid_target_id',
    });
  }

  const ttlSeconds = 300;
  const expiresAtMs = Date.now() + ttlSeconds * 1000;
  const token = `sandbox_su_${Date.now().toString(36)}_${sandboxStepUpCounter++}_${Math.random()
    .toString(36)
    .slice(2, 12)}`;
  sandboxStepUpTokens.set(token, {
    actionType,
    targetId,
    expiresAtMs,
    used: false,
  });

  return {
    confirmation_token: token,
    action_type: actionType,
    target_id: targetId,
    expires_at: new Date(expiresAtMs).toISOString(),
    ttl_seconds: ttlSeconds,
    header_name: 'X-WLM-Step-Up-Token',
  };
}

function consumeSandboxStepUpToken(headers, body, actionType, targetId) {
  const cleanTarget = String(targetId).trim();
  const provided =
    readHeaderCaseInsensitive(headers, 'x-wlm-step-up-token') ||
    (typeof body?.step_up_token === 'string' ? body.step_up_token.trim() : '');

  if (!provided) {
    throw new SandboxHttpError(
      'Step-up re-confirmation is required before completing this destructive action.',
      {
        status: 428,
        code: 'step_up_required',
        data: {
          code: 'step_up_required',
          action_type: actionType,
          target_id: cleanTarget,
          ttl_seconds: 300,
          header_name: 'X-WLM-Step-Up-Token',
        },
      }
    );
  }

  const entry = sandboxStepUpTokens.get(provided);
  if (
    !entry ||
    entry.used ||
    Date.now() > entry.expiresAtMs ||
    entry.actionType !== actionType ||
    entry.targetId !== cleanTarget
  ) {
    throw new SandboxHttpError(
      'Step-up confirmation token is invalid, expired, or has already been used. Request a fresh confirmation and try again.',
      {
        status: 409,
        code: 'step_up_invalid',
        data: {
          code: 'step_up_invalid',
          action_type: actionType,
          target_id: cleanTarget,
          ttl_seconds: 300,
          header_name: 'X-WLM-Step-Up-Token',
        },
      }
    );
  }

  entry.used = true;
}

function hasAdminBit(rawPerms) {
  if (rawPerms === null || rawPerms === undefined || rawPerms === '') return false;
  try {
    return (BigInt(String(rawPerms).trim()) & 8n) !== 0n;
  } catch {
    return false;
  }
}

function deepClone(obj) {
  return JSON.parse(JSON.stringify(obj));
}

function getSessionStorage() {
  try {
    if (typeof window !== 'undefined' && window.sessionStorage) {
      return window.sessionStorage;
    }
    if (typeof globalThis !== 'undefined' && globalThis.sessionStorage) {
      return globalThis.sessionStorage;
    }
  } catch {
    // Ignore restricted storage contexts
  }
  return null;
}

function loadState() {
  if (cachedState) return cachedState;
  const storage = getSessionStorage();
  if (storage) {
    try {
      const raw = storage.getItem(SANDBOX_STORAGE_KEY);
      if (raw) {
        const parsed = JSON.parse(raw);
        if (parsed && parsed.version === 1 && Array.isArray(parsed.channels) && Array.isArray(parsed.roles)) {
          cachedState = parsed;
          return cachedState;
        }
      }
    } catch {
      // Corrupt or unavailable sessionStorage: start fresh
    }
  }
  cachedState = createInitialSandboxState();
  persistState(cachedState);
  return cachedState;
}

function persistState(state) {
  const storage = getSessionStorage();
  if (!storage) return;
  try {
    storage.setItem(SANDBOX_STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Ignore quota errors in private browsing
  }
}

function emitSandboxChange(state, reason) {
  state.revision = (state.revision || 0) + 1;
  persistState(state);
  const payload = {
    revision: state.revision,
    reason,
    summary: buildCurrentGuildSummary(state),
  };
  notifySandboxChange(payload);
}

function nextSnowflake(state) {
  const suffix = state.nextSnowflakeSuffix || 500;
  state.nextSnowflakeSuffix = suffix + 1;
  return `99999999999990${String(suffix).padStart(4, '0')}`;
}

function syncRoleManageability(state) {
  const hierarchy = computeBotHierarchy(state);
  for (const role of state.roles) {
    if (role.managed || role.is_everyone || String(role.id) === SANDBOX_GUILD_ID) {
      role.bot_can_manage = false;
    } else {
      role.bot_can_manage = Number(role.position) < hierarchy.botTopRolePosition;
    }
  }
  return hierarchy;
}

function resolveSettingKeyParam(bindToSetting, purpose) {
  if (typeof bindToSetting === 'string' && bindToSetting.trim()) {
    return bindToSetting.trim();
  }
  if (bindToSetting === true && purpose && PURPOSE_TO_SETTING_KEY[purpose]) {
    return PURPOSE_TO_SETTING_KEY[purpose];
  }
  return null;
}

function applySettingBinding(state, settingKey, resourceId) {
  if (!settingKey || !resourceId) return;
  const idStr = String(resourceId);

  // Module-scoped setting keys
  if (settingKey === 'ask_mod_parent_channel_id') {
    state.modules.askMod.parent_channel_id = idStr;
    return;
  }
  if (settingKey === 'ask_mod_staff_alert_channel_id') {
    state.modules.askMod.staff_alert_channel_id = idStr;
    return;
  }
  if (settingKey === 'suggestion_board_channel_id') {
    state.modules.suggestions.board_channel_id = idStr;
    return;
  }
  if (settingKey === 'suggestion_mod_alert_channel_id') {
    state.modules.suggestions.mod_alert_channel_id = idStr;
    return;
  }
  if (settingKey === 'qa_default_forum_channel_id') {
    state.modules.qa.default_forum_channel_id = idStr;
    return;
  }
  if (settingKey === 'qa_mod_alert_channel_id') {
    state.modules.qa.mod_alert_channel_id = idStr;
    return;
  }
  if (settingKey === 'qa_helper_channel_id') {
    state.modules.qa.helper_channel_id = idStr;
    return;
  }
  if (settingKey === 'qa_helper_role_id') {
    state.modules.qa.helper_role_id = idStr;
    return;
  }
  if (settingKey === 'donation_alert_channel_id') {
    state.modules.donations.alert_channel_id = idStr;
    return;
  }
  if (settingKey === 'donation_supporter_role_id') {
    state.modules.donations.supporter_role_id = idStr;
    return;
  }
  if (settingKey === 'goose_channel_id') {
    state.modules.goose.channel_id = idStr;
    return;
  }
  if (settingKey === 'birthday_channel_id') {
    state.modules.announcements.birthday_channel_id = idStr;
    return;
  }

  // Multi-value config keys
  if (settingKey === 'flag_moderator_role_ids' || settingKey === 'restricted_role_ids') {
    const existing = Array.isArray(state.config[settingKey]) ? state.config[settingKey] : [];
    if (!existing.includes(idStr)) {
      state.config[settingKey] = [...existing, idStr];
    }
    return;
  }

  if (Object.prototype.hasOwnProperty.call(state.config, settingKey)) {
    state.config[settingKey] = idStr;
  }
}

function replaceSyntheticIdReferences(state, syntheticId, realId) {
  const replaceVal = (val) => (val === syntheticId ? realId : val);
  const replaceArr = (arr) => (Array.isArray(arr) ? arr.map(replaceVal) : arr);

  for (const key of Object.keys(state.config)) {
    const val = state.config[key];
    if (typeof val === 'string') {
      state.config[key] = replaceVal(val);
    } else if (Array.isArray(val)) {
      state.config[key] = replaceArr(val);
    }
  }
  for (const mod of Object.values(state.modules)) {
    if (!mod || typeof mod !== 'object' || Array.isArray(mod)) continue;
    for (const key of Object.keys(mod)) {
      const val = mod[key];
      if (typeof val === 'string') {
        mod[key] = replaceVal(val);
      } else if (Array.isArray(val)) {
        mod[key] = replaceArr(val);
      }
    }
  }
}

function clearSyntheticIdReferences(state, syntheticId) {
  for (const key of Object.keys(state.config)) {
    const val = state.config[key];
    if (val === syntheticId) {
      state.config[key] = null;
    } else if (Array.isArray(val)) {
      state.config[key] = val.filter((v) => v !== syntheticId);
    }
  }
}

function buildCurrentGuildSummary(state) {
  return buildSandboxGuildDescriptor({
    name: state.guild.guild_name,
    setup_completed: Boolean(state.config.setup_completed),
    onboarding_mode: state.config.onboarding_mode || 'existing_server',
    rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
    rehearsal_started_at: state.rehearsal.rehearsal_started_at,
    member_count: state.memberStats.total_members,
  });
}

function buildStagedChannelPreview(action, state) {
  const payload = action.payload || {};
  const kind = action.action_type === 'create_category' ? 'category' : payload.kind || action.kind || 'text';
  const parentId = kind === 'category' ? null : payload.parent_id ? String(payload.parent_id) : null;
  let parentName = null;
  if (parentId) {
    const existingCat = state.channels.find((c) => String(c.id) === parentId);
    const stagedCat = state.stagedActions.find(
      (a) => a.synthetic_id === parentId || a.id === parentId
    );
    parentName = existingCat?.name || stagedCat?.payload?.name || stagedCat?.display_name || null;
  }
  return {
    id: action.synthetic_id,
    staged_action_id: action.id,
    is_staged: true,
    name: payload.name || String(action.display_name || '').replace(/^(?:#|💬|📢|📁)+/u, ''),
    kind,
    parent_id: parentId,
    parent_name: parentName,
    position: 999,
    topic: payload.topic || null,
    is_private:
      payload.privacy_preset === 'staff_only' ||
      payload.privacy_preset === 'waiting_room_gated' ||
      Boolean(payload.private_to_staff),
    bot_can_view: true,
    bot_can_send: true,
    bot_can_manage: true,
    bot_can_embed_links: true,
    bot_can_create_private_threads: kind === 'text',
    bot_can_manage_threads: kind !== 'category',
  };
}

function buildStagedRolePreview(action) {
  const payload = action.payload || {};
  return {
    id: action.synthetic_id,
    staged_action_id: action.id,
    is_staged: true,
    name: payload.name || String(action.display_name || '').replace(/^@+/, ''),
    color: Number(payload.color ?? action.color ?? 0),
    position: 1,
    managed: false,
    is_everyone: false,
    bot_can_manage: true,
    member_count: 0,
    hoist: Boolean(payload.hoist),
    mentionable: Boolean(payload.mentionable),
    is_staff: false,
    staff_tag: null,
    cosmetic_eligible: true,
    cosmetic_ineligible_reason: null,
  };
}

function getActiveStagedActions(state) {
  return state.stagedActions.filter((a) => a.status === 'staged');
}

function buildGuildMetadataResponse(state) {
  const hierarchy = syncRoleManageability(state);
  return {
    guild_id: SANDBOX_GUILD_ID,
    guild_name: state.guild.guild_name,
    bot_connected: Boolean(state.guild.bot_connected),
    bot_nickname: state.guild.bot_nickname,
    bot_display_name: state.guild.bot_display_name,
    bot_global_name: state.guild.bot_global_name,
    bot_avatar_url: state.guild.bot_avatar_url,
    bot_can_change_nickname: Boolean(state.guild.bot_can_change_nickname),
    bot_top_role_position: hierarchy.botTopRolePosition,
    bot_top_role_id: hierarchy.botTopRoleId,
    bot_ceiling_compressed: hierarchy.botCeilingCompressed,
    bot_permissions: { ...state.guild.bot_permissions },
    has_community: Boolean(state.guild.has_community),
    has_news_feature: Boolean(state.guild.has_news_feature),
    member_count: state.memberStats.total_members,
    cached_members: state.memberStats.total_members,
    total_members: state.memberStats.total_members,
    channels: deepClone(state.channels),
    roles: deepClone(state.roles),
    rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
    rehearsal_started_at: state.rehearsal.rehearsal_started_at,
    staged_actions: deepClone(getActiveStagedActions(state)),
  };
}

function buildRehearsalStatusResponse(state) {
  const hierarchy = syncRoleManageability(state);
  const activeStaged = getActiveStagedActions(state);
  const events = state.shadowEvents || [];
  const nowMs = Date.now();
  const h24 = 24 * 3600 * 1000;
  const h72 = 72 * 3600 * 1000;

  const byType = {};
  const bySeverity = {};
  let last24h = 0;
  let last72h = 0;

  for (const ev of events) {
    byType[ev.event_type] = (byType[ev.event_type] || 0) + 1;
    bySeverity[ev.severity] = (bySeverity[ev.severity] || 0) + 1;
    const ts = Date.parse(ev.created_at);
    if (Number.isFinite(ts)) {
      if (nowMs - ts <= h24) last24h += 1;
      if (nowMs - ts <= h72) last72h += 1;
    }
  }

  const startedMs = state.rehearsal.rehearsal_started_at
    ? Date.parse(state.rehearsal.rehearsal_started_at)
    : null;
  const observationSeconds =
    state.rehearsal.rehearsal_mode && startedMs && Number.isFinite(startedMs)
      ? Math.max(0, Math.floor((nowMs - startedMs) / 1000))
      : 0;

  const botHierarchyOk = hierarchy.rolesAboveBotCount === 0 && !hierarchy.botCeilingCompressed;
  const sweepPreview = simulateSandboxSweeps(state, {});
  const circuitBreakerWarnings = [];
  if (sweepPreview?.pronoun_enforcement?.circuit_breaker_reason) {
    circuitBreakerWarnings.push(
      `Pronoun enforcement: ${sweepPreview.pronoun_enforcement.circuit_breaker_reason}`
    );
  }
  if (sweepPreview?.missed_join_reconcile?.circuit_breaker_reason) {
    circuitBreakerWarnings.push(
      `Missed-join reconcile: ${sweepPreview.missed_join_reconcile.circuit_breaker_reason}`
    );
  }
  const policy = state.config.approval_existing_member_policy || 'new_joins_only';
  const grandfathered = state.config.approval_grandfathered_before || null;
  const grandfatherSafe =
    !state.config.approval_enabled ||
    policy === 'audit_only' ||
    Boolean(grandfathered) ||
    policy === 'new_joins_only';

  const checks = [
    {
      key: 'bot_permissions',
      label: 'Bot Discord permissions',
      status: 'ok',
      detail: 'All required Discord permissions are granted in Northwind Makers.',
    },
    {
      key: 'bot_hierarchy',
      label: 'Bot role hierarchy',
      status: botHierarchyOk ? 'ok' : 'warn',
      detail: botHierarchyOk
        ? `${hierarchy.botTopRoleName} sits above all managed community roles.`
        : `${hierarchy.rolesAboveBotCount} roles sit above @${hierarchy.botTopRoleName} (${hierarchy.rolesAboveBotSample.join(', ')}). Use "Simulate dragging bot role up" to test green preflight.`,
    },
    {
      key: 'staged_plan',
      label: 'Staged setup plan',
      status: 'ok',
      detail:
        activeStaged.length > 0
          ? `${activeStaged.length} staged ${activeStaged.length === 1 ? 'item' : 'items'} queued for Go Live.`
          : 'No pending staged items (or all slots mapped to existing resources).',
    },
    {
      key: 'existing_member_safety',
      label: 'Existing-member protection',
      status: grandfathered ? 'ok' : 'warn',
      detail: grandfathered
        ? `Existing members joined before ${grandfathered} are grandfathered.`
        : grandfatherSafe
          ? 'Review the instant grandfathering option to protect existing members.'
          : 'Existing members may be affected. Review the sweep simulator before Go Live.',
    },
  ];

  const hasBlock = checks.some((c) => c.status === 'block');

  return {
    // Local only. Preserve the same reviewed-plan contract as the live API.
    review_version: JSON.stringify([
      SANDBOX_GUILD_ID, state.rehearsal.rehearsal_mode, state.rehearsal.rehearsal_started_at,
      activeStaged, checks, policy, grandfathered, circuitBreakerWarnings
    ]),
    guild_id: SANDBOX_GUILD_ID,
    rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
    rehearsal_started_at: state.rehearsal.rehearsal_started_at,
    rehearsal_ended_at: state.rehearsal.rehearsal_ended_at,
    observation_duration_seconds: observationSeconds,
    staged_count: activeStaged.length,
    staged_actions: deepClone(activeStaged),
    shadow_summary: {
      total_events: events.length,
      last_24h: last24h,
      last_72h: last72h,
      by_type: byType,
      by_severity: bySeverity,
      latest_event_at: events[0]?.created_at || null,
    },
    readiness: {
      preflight_ok: botHierarchyOk && !hasBlock,
      bot_hierarchy_ok: botHierarchyOk,
      staged_pending_count: activeStaged.length,
      approval_enabled: Boolean(state.config.approval_enabled),
      approval_policy: policy,
      grandfathered_before: grandfathered,
      circuit_breaker_warnings: circuitBreakerWarnings,
      checks,
    },
  };
}

function findDuplicateChannel(state, finalName, kind) {
  const target = finalName.toLowerCase();
  const isCategory = kind === 'category';
  return (
    state.channels.find((c) => {
      if (isCategory) return c.kind === 'category' && c.name.toLowerCase() === target;
      return c.kind !== 'category' && c.name.toLowerCase() === target;
    }) || null
  );
}

function findDuplicateRole(state, name) {
  const target = name.trim().toLowerCase();
  return (
    state.roles.find(
      (r) => !r.is_everyone && String(r.id) !== SANDBOX_GUILD_ID && r.name.trim().toLowerCase() === target
    ) || null
  );
}

function createRealChannelInSandbox(state, spec) {
  const kind = spec.kind || 'text';
  const rawName = String(spec.name || '').trim();
  const finalName = kind === 'category' ? rawName : normalizeChannelName(rawName, kind) || rawName;
  if (!finalName) {
    throw new SandboxHttpError('Enter a valid channel name.', { status: 400, code: 'invalid_name' });
  }
  if ((kind === 'forum' || kind === 'news') && !state.guild.has_community) {
    throw new SandboxHttpError(
      'Forum and Announcement channels require Discord Community Mode to be enabled on this server.',
      {
        status: 400,
        code: 'community_required',
        data: { code: 'community_required', fallback_kind: 'text' },
      }
    );
  }

  let createdCategory = null;
  let parentId = kind === 'category' ? null : spec.parent_id ? String(spec.parent_id) : null;

  if (kind !== 'category' && spec.create_parent_category?.name) {
    const catName = String(spec.create_parent_category.name).trim();
    const existingCat = findDuplicateChannel(state, catName, 'category');
    if (existingCat) {
      parentId = existingCat.id;
    } else {
      createdCategory = {
        id: nextSnowflake(state),
        name: catName,
        kind: 'category',
        parent_id: null,
        parent_name: null,
        position: state.channels.filter((c) => c.kind === 'category').length,
        topic: null,
        is_private: Boolean(spec.create_parent_category.private_to_staff),
        bot_can_view: true,
        bot_can_send: true,
        bot_can_manage: true,
        bot_can_embed_links: true,
        bot_can_create_private_threads: false,
        bot_can_manage_threads: false,
      };
      state.channels.push(createdCategory);
      parentId = createdCategory.id;
    }
  }

  if (!spec.allow_duplicate) {
    const existing = findDuplicateChannel(state, finalName, kind);
    if (existing) {
      throw new SandboxHttpError(
        kind === 'category'
          ? `A category named "${existing.name}" already exists in ${state.guild.guild_name}.`
          : `A channel named #${existing.name} already exists in ${state.guild.guild_name}.`,
        {
          status: 409,
          code: 'channel_already_exists',
          data: {
            code: 'channel_already_exists',
            existing_channel: deepClone(existing),
          },
        }
      );
    }
  }

  const parentObj = parentId
    ? state.channels.find((c) => String(c.id) === parentId && c.kind === 'category')
    : null;

  const channel = {
    id: nextSnowflake(state),
    name: finalName,
    kind,
    parent_id: parentObj ? parentObj.id : null,
    parent_name: parentObj ? parentObj.name : null,
    position: state.channels.filter((c) => c.parent_id === (parentObj ? parentObj.id : null)).length,
    topic: kind === 'category' ? null : spec.topic ? String(spec.topic).trim() : null,
    is_private:
      spec.privacy_preset === 'staff_only' ||
      spec.privacy_preset === 'waiting_room_gated' ||
      Boolean(spec.private_to_staff),
    bot_can_view: true,
    bot_can_send: true,
    bot_can_manage: true,
    bot_can_embed_links: true,
    bot_can_create_private_threads: kind === 'text',
    bot_can_manage_threads: kind !== 'category',
  };

  state.channels.push(channel);
  return { channel, createdCategory };
}

function createRealRoleInSandbox(state, spec) {
  const name = String(spec.name || '').trim();
  if (!name) {
    throw new SandboxHttpError('Enter a valid role name.', { status: 400, code: 'invalid_name' });
  }
  if (!spec.allow_duplicate) {
    const existing = findDuplicateRole(state, name);
    if (existing) {
      throw new SandboxHttpError(
        `A role named @${existing.name} already exists in ${state.guild.guild_name}.`,
        {
          status: 409,
          code: 'role_already_exists',
          data: {
            code: 'role_already_exists',
            existing_role: deepClone(existing),
          },
        }
      );
    }
  }

  const hierarchy = computeBotHierarchy(state);
  const targetPosition = Math.max(1, hierarchy.botTopRolePosition - 1);
  const role = {
    id: nextSnowflake(state),
    name,
    color: Number(spec.color || 0),
    position: targetPosition,
    managed: false,
    is_everyone: false,
    bot_can_manage: targetPosition < hierarchy.botTopRolePosition,
    member_count: 0,
    hoist: Boolean(spec.hoist),
    mentionable: Boolean(spec.mentionable),
    is_staff: false,
    staff_tag: null,
    cosmetic_eligible: true,
    cosmetic_ineligible_reason: null,
  };
  state.roles.push(role);
  const positionWarning =
    hierarchy.botTopRolePosition <= 1
      ? 'The bot role sits at the bottom of the role list. Move @Community Bot higher to assign this role.'
      : null;
  return { role, positionWarning };
}

function handleStageAction(state, body) {
  const actionType = String(body?.action_type || 'create_channel');
  const payload = body?.payload && typeof body.payload === 'object' ? { ...body.payload } : {};
  const purpose = String(body?.purpose || payload.purpose || 'custom');
  const settingKey =
    (typeof body?.setting_key === 'string' && body.setting_key.trim()) ||
    resolveSettingKeyParam(payload.bind_to_setting, purpose) ||
    null;

  const nowIso = new Date().toISOString();
  const warnings = [];

  if (actionType === 'create_role') {
    const name = String(payload.name || body?.display_name || '').replace(/^@+/, '').trim();
    if (!name) {
      throw new SandboxHttpError('Enter a role name first.', { status: 400, code: 'invalid_name' });
    }
    if (!payload.allow_duplicate) {
      const existing = findDuplicateRole(state, name);
      if (existing) {
        throw new SandboxHttpError(
          `Role @${existing.name} already exists in ${state.guild.guild_name}.`,
          {
            status: 409,
            code: 'role_already_exists',
            data: { code: 'role_already_exists', existing_role: deepClone(existing) },
          }
        );
      }
      const existingStaged = getActiveStagedActions(state).find(
        (a) =>
          a.action_type === 'create_role' &&
          String(a.payload?.name || '').trim().toLowerCase() === name.toLowerCase()
      );
      if (existingStaged) {
        throw new SandboxHttpError(
          `Role @${name} is already staged in your Rehearsal Plan.`,
          {
            status: 409,
            code: 'role_already_exists',
            data: {
              code: 'role_already_exists',
              existing_role: buildStagedRolePreview(existingStaged),
            },
          }
        );
      }
    }

    const id = `stg-${state.nextStagedSeq++}`;
    const displayName = name;
    const stagedAction = {
      id,
      synthetic_id: `staged:${id}`,
      action_type: 'create_role',
      purpose,
      setting_key: settingKey,
      display_name: displayName,
      kind: null,
      color: Number(payload.color || 0),
      payload: { ...payload, name, purpose },
      preview_summary: buildStagedPreviewSummary('create_role', displayName, payload, state),
      permission_summary: buildStagedPermissionSummary('create_role', payload, state),
      status: 'staged',
      created_by: 'sandbox_admin',
      created_at: nowIso,
      applied_at: null,
      applied_resource_id: null,
      error_message: null,
    };
    state.stagedActions.push(stagedAction);
    emitSandboxChange(state, 'staged_action_added');

    return {
      ok: true,
      staged_action: deepClone(stagedAction),
      role: buildStagedRolePreview(stagedAction),
      warnings,
    };
  }

  if (actionType === 'create_category') {
    const name = String(payload.name || body?.display_name || '').trim();
    if (!name) {
      throw new SandboxHttpError('Enter a category name first.', {
        status: 400,
        code: 'invalid_name',
      });
    }
    if (!payload.allow_duplicate) {
      const existing = findDuplicateChannel(state, name, 'category');
      if (existing) {
        throw new SandboxHttpError(
          `Category "${existing.name}" already exists in ${state.guild.guild_name}.`,
          {
            status: 409,
            code: 'channel_already_exists',
            data: { code: 'channel_already_exists', existing_channel: deepClone(existing) },
          }
        );
      }
    }

    const id = `stg-${state.nextStagedSeq++}`;
    const stagedAction = {
      id,
      synthetic_id: `staged:${id}`,
      action_type: 'create_category',
      purpose,
      setting_key: settingKey,
      display_name: name,
      kind: 'category',
      color: null,
      payload: { ...payload, name, kind: 'category' },
      preview_summary: buildStagedPreviewSummary('create_category', name, payload, state),
      permission_summary: buildStagedPermissionSummary('create_category', payload, state),
      status: 'staged',
      created_by: 'sandbox_admin',
      created_at: nowIso,
      applied_at: null,
      applied_resource_id: null,
      error_message: null,
    };
    state.stagedActions.push(stagedAction);
    emitSandboxChange(state, 'staged_action_added');

    return {
      ok: true,
      staged_action: deepClone(stagedAction),
      channel: buildStagedChannelPreview(stagedAction, state),
      warnings,
    };
  }

  if (actionType === 'post_panel') {
    const rawChannelId =
      typeof payload.channel_id === 'string' ? payload.channel_id.trim() : '';
    if (!rawChannelId) {
      throw new SandboxHttpError('payload.channel_id is required when staging a panel.', {
        status: 400,
        code: 'missing_channel_id',
      });
    }
    if (rawChannelId.startsWith('staged:')) {
      const targetStaged = getActiveStagedActions(state).find(
        (a) => a.synthetic_id === rawChannelId || `staged:${a.id}` === rawChannelId
      );
      if (!targetStaged) {
        throw new SandboxHttpError(`Staged target channel '${rawChannelId}' was not found.`, {
          status: 400,
          code: 'staged_channel_not_found',
        });
      }
    }
    const targetName = String(body?.display_name || payload.channel_name || '#channel').trim();
    const id = `stg-${state.nextStagedSeq++}`;
    const stagedAction = {
      id,
      synthetic_id: `staged:${id}`,
      action_type: 'post_panel',
      purpose,
      setting_key: settingKey,
      display_name: targetName,
      kind: null,
      color: null,
      payload: { ...payload, channel_id: rawChannelId },
      preview_summary: buildStagedPreviewSummary('post_panel', targetName, payload, state),
      permission_summary: buildStagedPermissionSummary('post_panel', payload, state),
      status: 'staged',
      created_by: 'sandbox_admin',
      created_at: nowIso,
      applied_at: null,
      applied_resource_id: null,
      error_message: null,
    };
    state.stagedActions.push(stagedAction);
    emitSandboxChange(state, 'staged_action_added');
    return { ok: true, staged_action: deepClone(stagedAction), warnings };
  }

  // Default: create_channel
  const kind = payload.kind || 'text';
  const rawName = String(payload.name || body?.display_name || '').trim();
  const finalName = normalizeChannelName(rawName, kind) || rawName;
  if (!finalName) {
    throw new SandboxHttpError('Enter a channel name first.', {
      status: 400,
      code: 'invalid_name',
    });
  }

  if ((kind === 'forum' || kind === 'news') && !state.guild.has_community) {
    throw new SandboxHttpError(
      'Forum and Announcement channels require Discord Community Mode to be enabled on this server.',
      {
        status: 400,
        code: 'community_required',
        data: { code: 'community_required', fallback_kind: 'text' },
      }
    );
  }

  if (!payload.allow_duplicate) {
    const existing = findDuplicateChannel(state, finalName, kind);
    if (existing) {
      throw new SandboxHttpError(
        `Channel #${existing.name} already exists in ${state.guild.guild_name}.`,
        {
          status: 409,
          code: 'channel_already_exists',
          data: { code: 'channel_already_exists', existing_channel: deepClone(existing) },
        }
      );
    }
    const existingStaged = getActiveStagedActions(state).find(
      (a) =>
        a.action_type === 'create_channel' &&
        normalizeChannelName(a.payload?.name || '', a.kind || 'text') === finalName.toLowerCase()
    );
    if (existingStaged) {
      throw new SandboxHttpError(
        `Channel #${finalName} is already staged in your Rehearsal Plan.`,
        {
          status: 409,
          code: 'channel_already_exists',
          data: {
            code: 'channel_already_exists',
            existing_channel: buildStagedChannelPreview(existingStaged, state),
          },
        }
      );
    }
  }

  let createdCategoryAction = null;
  let createdCategoryPreview = null;
  let parentId = payload.parent_id ? String(payload.parent_id) : null;

  if (payload.create_parent_category?.name) {
    const catName = String(payload.create_parent_category.name).trim();
    const existingCat = findDuplicateChannel(state, catName, 'category');
    const existingStagedCat = getActiveStagedActions(state).find(
      (a) =>
        a.action_type === 'create_category' &&
        String(a.payload?.name || '').trim().toLowerCase() === catName.toLowerCase()
    );
    if (existingCat) {
      parentId = existingCat.id;
    } else if (existingStagedCat) {
      parentId = existingStagedCat.synthetic_id;
    } else {
      const catId = `stg-${state.nextStagedSeq++}`;
      createdCategoryAction = {
        id: catId,
        synthetic_id: `staged:${catId}`,
        action_type: 'create_category',
        purpose: 'custom',
        setting_key: null,
        display_name: catName,
        kind: 'category',
        color: null,
        payload: {
          name: catName,
          kind: 'category',
          private_to_staff: Boolean(payload.create_parent_category.private_to_staff),
          privacy_preset: payload.create_parent_category.private_to_staff ? 'staff_only' : 'public_chat',
        },
        preview_summary: buildStagedPreviewSummary(
          'create_category',
          catName,
          payload.create_parent_category,
          state
        ),
        permission_summary: buildStagedPermissionSummary(
          'create_category',
          payload.create_parent_category,
          state
        ),
        status: 'staged',
        created_by: 'sandbox_admin',
        created_at: nowIso,
        applied_at: null,
        applied_resource_id: null,
        error_message: null,
      };
      state.stagedActions.push(createdCategoryAction);
      createdCategoryPreview = buildStagedChannelPreview(createdCategoryAction, state);
      parentId = createdCategoryAction.synthetic_id;
    }
  }

  const normalizedPayload = {
    ...payload,
    name: finalName,
    kind,
    parent_id: parentId,
    create_parent_category: null,
    post_initial_panel: Boolean(payload.post_initial_panel),
  };
  const id = `stg-${state.nextStagedSeq++}`;
  const displayName = finalName;
  const permSummary = buildStagedPermissionSummary('create_channel', normalizedPayload, state);
  if (normalizedPayload.post_initial_panel && kind === 'text') {
    permSummary.push('Posts starter interactive panel immediately after channel creation');
  }
  const stagedAction = {
    id,
    synthetic_id: `staged:${id}`,
    action_type: 'create_channel',
    purpose,
    setting_key: settingKey,
    display_name: displayName,
    kind,
    color: null,
    payload: normalizedPayload,
    preview_summary: buildStagedPreviewSummary('create_channel', displayName, normalizedPayload, state),
    permission_summary: permSummary,
    status: 'staged',
    created_by: 'sandbox_admin',
    created_at: nowIso,
    applied_at: null,
    applied_resource_id: null,
    error_message: null,
  };
  state.stagedActions.push(stagedAction);

  emitSandboxChange(state, 'staged_action_added');

  return {
    ok: true,
    staged_action: deepClone(stagedAction),
    channel: buildStagedChannelPreview(stagedAction, state),
    ...(createdCategoryAction ? { created_category_action: deepClone(createdCategoryAction) } : {}),
    ...(createdCategoryPreview ? { created_category: createdCategoryPreview } : {}),
    warnings,
  };
}

function handleGoLive(state, body = {}) {
  const plan = buildRehearsalStatusResponse(state);
  if (body.review_version !== plan.review_version) {
    throw new SandboxHttpError('Refresh and review the current plan before applying it.', { status: 409 });
  }
  if (plan.readiness.checks.some((check) => check.status === 'block')) {
    throw new SandboxHttpError('Resolve the readiness blockers before applying the plan.', { status: 409 });
  }
  if (plan.readiness.circuit_breaker_warnings.length && !body.acknowledge_sweep_warnings) {
    throw new SandboxHttpError('Review and acknowledge the automated action warnings first.', { status: 409 });
  }
  const applyStaged = body.apply_staged !== false;
  const runInstantCutoff = body.run_instant_cutoff !== false;
  const disableRehearsal = body.disable_rehearsal_mode !== false;
  const completeSetup = body.complete_setup !== false;
  const filterIds = Array.isArray(body.staged_ids)
    ? new Set(body.staged_ids.map((id) => String(id).replace(/^staged:/, '')))
    : null;

  const nowIso = new Date().toISOString();
  const steps = [];
  let failedCount = 0;
  const syntheticToReal = new Map();

  const resolveRef = (raw) => {
    if (!raw) return raw;
    const str = String(raw);
    return syntheticToReal.get(str) || str;
  };

  if (applyStaged) {
    const pending = getActiveStagedActions(state).filter(
      (a) =>
        !filterIds ||
        filterIds.has(String(a.id)) ||
        filterIds.has(String(a.synthetic_id).replace(/^staged:/, ''))
    );

    if (filterIds && pending.length !== body.staged_ids.length) {
      throw new SandboxHttpError('A selected step is missing or duplicated. Review the current plan.', { status: 409 });
    }

    const priorityOrder = {
      create_category: 1,
      create_role: 2,
      create_channel: 3,
      post_panel: 4,
    };
    const ordered = [...pending].sort(
      (a, b) => (priorityOrder[a.action_type] || 9) - (priorityOrder[b.action_type] || 9)
    );

    for (const action of ordered) {
      const payload = action.payload || {};
      if (action.action_type === 'create_category') {
        const name = String(payload.name || action.display_name).trim();
        const existing = findDuplicateChannel(state, name, 'category');
        if (existing && !payload.allow_duplicate) {
          action.status = 'reused_existing';
          action.applied_at = nowIso;
          action.applied_resource_id = existing.id;
          syntheticToReal.set(action.synthetic_id, existing.id);
          replaceSyntheticIdReferences(state, action.synthetic_id, existing.id);
          steps.push({
            id: action.id,
            action_type: action.action_type,
            label: action.display_name,
            status: 'reused_existing',
            resource_id: existing.id,
            setting_key: action.setting_key,
            message: `Bound existing category "${existing.name}" instead of creating a duplicate.`,
          });
        } else {
          const { channel } = createRealChannelInSandbox(state, {
            ...payload,
            name,
            kind: 'category',
            allow_duplicate: true,
          });
          action.status = 'applied';
          action.applied_at = nowIso;
          action.applied_resource_id = channel.id;
          syntheticToReal.set(action.synthetic_id, channel.id);
          replaceSyntheticIdReferences(state, action.synthetic_id, channel.id);
          steps.push({
            id: action.id,
            action_type: action.action_type,
            label: action.display_name,
            status: 'applied',
            resource_id: channel.id,
            setting_key: action.setting_key,
            message: `Created category "${channel.name}".`,
          });
        }
      } else if (action.action_type === 'create_role') {
        const name = String(payload.name || action.display_name).replace(/^@+/, '').trim();
        const existing = findDuplicateRole(state, name);
        if (existing && !payload.allow_duplicate) {
          action.status = 'reused_existing';
          action.applied_at = nowIso;
          action.applied_resource_id = existing.id;
          syntheticToReal.set(action.synthetic_id, existing.id);
          replaceSyntheticIdReferences(state, action.synthetic_id, existing.id);
          if (action.setting_key) applySettingBinding(state, action.setting_key, existing.id);
          steps.push({
            id: action.id,
            action_type: action.action_type,
            label: action.display_name,
            status: 'reused_existing',
            resource_id: existing.id,
            setting_key: action.setting_key,
            message: `Reused existing role @${existing.name}.`,
          });
        } else {
          const { role } = createRealRoleInSandbox(state, {
            ...payload,
            name,
            allow_duplicate: true,
          });
          action.status = 'applied';
          action.applied_at = nowIso;
          action.applied_resource_id = role.id;
          syntheticToReal.set(action.synthetic_id, role.id);
          replaceSyntheticIdReferences(state, action.synthetic_id, role.id);
          if (action.setting_key) applySettingBinding(state, action.setting_key, role.id);
          steps.push({
            id: action.id,
            action_type: action.action_type,
            label: action.display_name,
            status: 'applied',
            resource_id: role.id,
            setting_key: action.setting_key,
            message: `Created role @${role.name}${action.setting_key ? ` and bound ${action.setting_key}` : ''}.`,
          });
        }
      } else if (action.action_type === 'create_channel') {
        const kind = payload.kind || action.kind || 'text';
        const resolvedParentId = resolveRef(payload.parent_id);
        const resolvedSpec = {
          ...payload,
          kind,
          parent_id: resolvedParentId,
          member_role_id: resolveRef(payload.member_role_id),
          unapproved_role_id: resolveRef(payload.unapproved_role_id),
          staff_role_ids: Array.isArray(payload.staff_role_ids)
            ? payload.staff_role_ids.map(resolveRef)
            : payload.staff_role_ids,
        };
        const finalName = normalizeChannelName(resolvedSpec.name || action.display_name, kind);
        const existing = findDuplicateChannel(state, finalName, kind);
        if (existing && !resolvedSpec.allow_duplicate) {
          action.status = 'reused_existing';
          action.applied_at = nowIso;
          action.applied_resource_id = existing.id;
          syntheticToReal.set(action.synthetic_id, existing.id);
          replaceSyntheticIdReferences(state, action.synthetic_id, existing.id);
          if (action.setting_key) applySettingBinding(state, action.setting_key, existing.id);
          steps.push({
            id: action.id,
            action_type: action.action_type,
            label: action.display_name,
            status: 'reused_existing',
            resource_id: existing.id,
            setting_key: action.setting_key,
            message: `Bound existing #${existing.name} instead of duplicating.${
              resolvedSpec.post_initial_panel && kind === 'text' ? ' Posted starter panel.' : ''
            }`,
          });
        } else {
          try {
            const { channel } = createRealChannelInSandbox(state, {
              ...resolvedSpec,
              allow_duplicate: true,
            });
            action.status = 'applied';
            action.applied_at = nowIso;
            action.applied_resource_id = channel.id;
            syntheticToReal.set(action.synthetic_id, channel.id);
            replaceSyntheticIdReferences(state, action.synthetic_id, channel.id);
            if (action.setting_key) applySettingBinding(state, action.setting_key, channel.id);
            steps.push({
              id: action.id,
              action_type: action.action_type,
              label: action.display_name,
              status: 'applied',
              resource_id: channel.id,
              setting_key: action.setting_key,
              message: `Created #${channel.name} with atomic overwrites${action.setting_key ? ` and bound ${action.setting_key}` : ''}.${
                resolvedSpec.post_initial_panel && kind === 'text' ? ' Posted starter panel.' : ''
              }`,
            });
          } catch (err) {
            failedCount += 1;
            action.status = 'failed';
            action.error_message = err.message;
            steps.push({
              id: action.id,
              action_type: action.action_type,
              label: action.display_name,
              status: 'failed',
              resource_id: null,
              setting_key: action.setting_key,
              message: err.message,
            });
          }
        }
      } else if (action.action_type === 'post_panel') {
        const targetChannelId = resolveRef(payload.channel_id);
        action.status = 'applied';
        action.applied_at = nowIso;
        action.applied_resource_id = targetChannelId || null;
        steps.push({
          id: action.id,
          action_type: action.action_type,
          label: action.display_name,
          status: 'applied',
          resource_id: targetChannelId || null,
          setting_key: null,
          message: `Posted starter interactive panel in ${action.display_name}.`,
        });
      }
    }
  }

  let cutoffBefore = state.config.approval_grandfathered_before || null;
  let markedApprovedCount = 0;

  if (runInstantCutoff && failedCount === 0) {
    cutoffBefore = nowIso;
    state.config.approval_grandfathered_before = cutoffBefore;
    state.config.approval_existing_member_policy = 'new_joins_only';
    if (body.member_role_id) {
      state.config.approval_member_role_id = resolveRef(body.member_role_id);
    }
    if (body.unapproved_role_id) {
      state.config.approval_unapproved_role_id = resolveRef(body.unapproved_role_id);
    }
    markedApprovedCount = Math.max(
      0,
      state.memberStats.non_staff_humans - state.memberStats.holding_waiting_role
    );
    steps.push({
      id: 'instant-cutoff',
      action_type: 'grandfather_cutoff',
      label: 'Instant Grandfathering Cutoff',
      status: 'applied',
      resource_id: null,
      setting_key: 'approval_grandfathered_before',
      message: `Grandfathered ${markedApprovedCount.toLocaleString()} existing members with 0 Discord API calls.`,
    });
  }

  if (failedCount === 0) {
    if (disableRehearsal) {
      state.rehearsal.rehearsal_mode = false;
      state.rehearsal.rehearsal_ended_at = nowIso;
      state.config.rehearsal_mode = false;
      state.config.rehearsal_ended_at = nowIso;
    }

    if (completeSetup) {
      state.config.setup_completed = true;
      state.config.setup_completed_at = nowIso;
    }
  }

  state.config.updated_at = nowIso;
  emitSandboxChange(state, 'go_live');

  return {
    ok: failedCount === 0,
    rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
    setup_completed: Boolean(state.config.setup_completed),
    cutoff_before: cutoffBefore,
    marked_approved_count: markedApprovedCount,
    steps,
    failed_count: failedCount,
  };
}

function normalizeSandboxPath(rawPath) {
  const input = String(rawPath || '/');
  const [pathnameRaw, queryStr = ''] = input.split('?');
  const guildPrefix = `/api/guilds/${SANDBOX_GUILD_ID}`;
  let pathname = pathnameRaw;
  if (pathname.startsWith(`${guildPrefix}/`)) {
    pathname = `/api/${pathname.slice(guildPrefix.length + 1)}`;
  } else if (pathname === guildPrefix) {
    pathname = '/api';
  }
  return {
    pathname: pathname.replace(/\/+$/, '') || '/',
    searchParams: new URLSearchParams(queryStr),
  };
}

/**
 * Primary sandbox fetch interceptor invoked by `api.js` whenever a request
 * targets `SANDBOX_GUILD_ID`.
 */
export async function handleSandboxApiFetch({
  path,
  resolvedPath,
  method = 'GET',
  body = null,
  headers = {},
  signal = null,
}) {
  if (signal?.aborted) {
    throw new DOMException('The operation was aborted.', 'AbortError');
  }

  const state = loadState();
  const { pathname, searchParams } = normalizeSandboxPath(resolvedPath || path);
  const verb = String(method || 'GET').toUpperCase();

  // ── 1. Guild Metadata ──────────────────────────────────────────────────────
  if (verb === 'GET' && pathname === '/api/guild/metadata') {
    return buildGuildMetadataResponse(state);
  }

  // ── 2. Config & Pronoun Regex Dry-Run ──────────────────────────────────────
  if (verb === 'GET' && pathname === '/api/config') {
    return deepClone({
      ...state.config,
      rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
      rehearsal_started_at: state.rehearsal.rehearsal_started_at,
      rehearsal_ended_at: state.rehearsal.rehearsal_ended_at,
    });
  }

  if (verb === 'PUT' && pathname === '/api/config') {
    const patch = body && typeof body === 'object' ? body : {};
    const isStagedVal = (v) => typeof v === 'string' && v.trim().startsWith('staged:');
    for (const [key, val] of Object.entries(patch)) {
      if (key === 'complete_setup') {
        if (val) {
          state.config.setup_completed = true;
          state.config.setup_completed_at = new Date().toISOString();
        }
        continue;
      }
      if (!Object.prototype.hasOwnProperty.call(state.config, key)) {
        continue;
      }
      // Mirror Rust `src/api/routes/config/mod.rs`: preserve existing DB bindings when
      // a `staged:<id>` placeholder is sent while saving other settings.
      if (isStagedVal(val)) {
        continue;
      }
      if (Array.isArray(val)) {
        const hadStaged = val.some(isStagedVal);
        const realOnly = val.filter((item) => !isStagedVal(item));
        if (realOnly.length === 0 && hadStaged) {
          continue;
        }
        state.config[key] = realOnly;
        continue;
      }
      state.config[key] = val === '' ? null : val;
    }
    state.config.updated_at = new Date().toISOString();
    emitSandboxChange(state, 'config_updated');
    return deepClone({
      ...state.config,
      rehearsal_mode: Boolean(state.rehearsal.rehearsal_mode),
      rehearsal_started_at: state.rehearsal.rehearsal_started_at,
      rehearsal_ended_at: state.rehearsal.rehearsal_ended_at,
    });
  }

  if (verb === 'PUT' && pathname === '/api/config/bot-nickname') {
    const nick = body?.nickname ? String(body.nickname).trim() : null;
    state.guild.bot_nickname = nick;
    state.guild.bot_display_name = nick || SANDBOX_BOT_NAME;
    state.config.bot_nickname = nick;
    state.config.bot_display_name = nick || SANDBOX_BOT_NAME;
    emitSandboxChange(state, 'bot_nickname_updated');
    return {
      ok: true,
      bot_nickname: state.guild.bot_nickname,
      bot_display_name: state.guild.bot_display_name,
      bot_global_name: state.guild.bot_global_name,
    };
  }

  if (verb === 'POST' && pathname === '/api/config/test-pronoun-regex') {
    const pattern = body?.pattern ?? body?.pronoun_regex ?? state.config.pronoun_regex;
    const compiled = compilePronounRegex(pattern);
    if (!compiled.valid) {
      return {
        valid: false,
        error: compiled.error,
        sample_results: [],
        guild_checked: 0,
        guild_would_fail_count: 0,
        sample_failing_members: [],
        total_non_staff_humans: 0,
        holding_member_role: 0,
        missing_member_role: 0,
        grandfathered_count: 0,
      };
    }

    const samples =
      Array.isArray(body?.sample_nicknames) && body.sample_nicknames.length > 0
        ? body.sample_nicknames.slice(0, 20)
        : [
            'Alex (they/them)',
            'Sam (she/her)',
            'Kai (she/her, they/them)',
            'Riley (he/they)',
            'Jo (none)',
            'Jordan',
          ];

    const sampleResults = samples.map((input) => ({
      input: String(input),
      matches: matchesPronounPolicy(input, compiled.regex),
    }));

    const dryRun = Boolean(body?.dry_run_guild);
    const scopeAll = String(body?.scope || '').toLowerCase() === 'all_non_staff';
    const stats = state.memberStats;

    if (!dryRun) {
      return {
        valid: true,
        error: null,
        sample_results: sampleResults,
        guild_checked: 0,
        guild_would_fail_count: 0,
        sample_failing_members: [],
        total_non_staff_humans: 0,
        holding_member_role: 0,
        missing_member_role: 0,
        grandfathered_count: 0,
      };
    }

    const guildChecked = scopeAll ? stats.non_staff_humans : stats.holding_member_role;
    const failingSamples = state.sampleMembers
      .filter((m) => !m.is_staff && !matchesPronounPolicy(m.nick || m.display_name, compiled.regex))
      .slice(0, 10)
      .map((m) => m.display_name);

    const wouldFail = scopeAll
      ? stats.missing_pronoun_regex
      : Math.max(0, stats.holding_member_role - stats.matching_pronoun_regex);

    return {
      valid: true,
      error: null,
      sample_results: sampleResults,
      guild_checked: guildChecked,
      guild_would_fail_count: wouldFail,
      sample_failing_members: failingSamples,
      total_non_staff_humans: stats.non_staff_humans,
      holding_member_role: stats.holding_member_role,
      missing_member_role: stats.missing_member_role_non_staff,
      grandfathered_count: state.config.approval_grandfathered_before ? stats.non_staff_humans : 0,
    };
  }

  // ── 3. Onboarding Discovery, Provisioning, Grandfathering, Complete ────────
  if (verb === 'GET' && pathname === '/api/onboarding/discovery') {
    return computeSandboxDiscovery(state);
  }

  if (verb === 'POST' && pathname === '/api/onboarding/provision/channel') {
    const spec = body && typeof body === 'object' ? body : {};
    const { channel, createdCategory } = createRealChannelInSandbox(state, spec);
    const boundSetting = resolveSettingKeyParam(spec.bind_to_setting, spec.purpose);
    if (boundSetting) {
      applySettingBinding(state, boundSetting, channel.id);
    }
    emitSandboxChange(state, 'provision_channel');
    return {
      ok: true,
      channel: deepClone(channel),
      created_category: createdCategory ? deepClone(createdCategory) : null,
      bound_setting: boundSetting,
      panel_posted: Boolean(spec.post_initial_panel),
      warnings: [],
    };
  }

  if (verb === 'POST' && pathname === '/api/onboarding/provision/role') {
    const spec = body && typeof body === 'object' ? body : {};
    const { role, positionWarning } = createRealRoleInSandbox(state, spec);
    const boundSetting = resolveSettingKeyParam(spec.bind_to_setting, spec.purpose);
    if (boundSetting) {
      applySettingBinding(state, boundSetting, role.id);
    }
    emitSandboxChange(state, 'provision_role');
    return {
      ok: true,
      role: deepClone(role),
      bound_setting: boundSetting,
      position_warning: positionWarning,
    };
  }

  if (verb === 'POST' && pathname === '/api/onboarding/grandfather/preview') {
    const strategy = body?.mode || body?.strategy || 'set_cutoff_only';
    const targetRoleId =
      body?.target_role_id ||
      body?.member_role_id ||
      state.config.approval_member_role_id ||
      SANDBOX_IDS.ROLE_MEMBER;
    const targetRole = state.roles.find((r) => String(r.id) === String(targetRoleId));
    const hierarchy = syncRoleManageability(state);
    const hierarchyOk = !targetRole || Number(targetRole.position) < hierarchy.botTopRolePosition;
    const excludeUnapproved = body?.exclude_unapproved !== false && body?.exclude_unapproved_role !== false;
    const skippedUnapproved = excludeUnapproved ? state.memberStats.holding_waiting_role : 0;

    const affected =
      strategy === 'grant_member_role'
        ? Math.max(0, state.memberStats.missing_member_role_non_staff - skippedUnapproved)
        : Math.max(0, state.memberStats.non_staff_humans - skippedUnapproved);

    const activeJob =
      Object.values(state.grandfatherJobs).find(
        (j) => j.status === 'running' || j.status === 'pending'
      ) || null;

    return {
      mode: strategy,
      strategy,
      cutoff_before: body?.cutoff_before || new Date().toISOString(),
      target_role_id: targetRole ? targetRole.id : targetRoleId,
      target_role_name: targetRole?.name || 'Member',
      affected_members: affected,
      already_have_role: state.memberStats.holding_member_role,
      skipped_unapproved: skippedUnapproved,
      skipped_staff: state.memberStats.staff_members,
      estimated_duration_seconds: strategy === 'grant_member_role' ? Math.ceil(affected * 0.45) : 0,
      hierarchy_ok: hierarchyOk,
      hierarchy_warning: hierarchyOk
        ? null
        : `@${targetRole?.name || 'Member'} sits above @${hierarchy.botTopRoleName}. Drag the bot role up before running a role backfill.`,
      sample_members: state.sampleMembers
        .filter((m) => !m.is_staff)
        .slice(0, 6)
        .map((m) => ({
          user_id: m.user_id,
          display_name: m.display_name,
          joined_at: m.joined_at,
        })),
      active_job: activeJob ? deepClone(activeJob) : null,
    };
  }

  if (verb === 'POST' && pathname === '/api/onboarding/grandfather') {
    const strategy = body?.mode || body?.strategy || 'set_cutoff_only';
    const cutoff = body?.cutoff_before || new Date().toISOString();
    const policy = body?.policy || 'new_joins_only';
    state.config.approval_grandfathered_before = cutoff;
    state.config.approval_existing_member_policy = policy;

    if (strategy === 'grant_member_role') {
      const targetCount = Math.max(
        0,
        state.memberStats.missing_member_role_non_staff - state.memberStats.holding_waiting_role
      );
      const jobId = `sbx-job-${state.nextJobSeq++}`;
      const job = {
        id: jobId,
        job_id: jobId,
        guild_id: SANDBOX_GUILD_ID,
        status: 'running',
        total_targets: targetCount,
        processed: Math.min(targetCount, 120),
        succeeded: Math.min(targetCount, 120),
        skipped: state.memberStats.holding_waiting_role,
        failed: 0,
        cutoff_before: cutoff,
        last_error: null,
        created_at: cutoff,
      };
      state.grandfatherJobs[jobId] = job;
      emitSandboxChange(state, 'grandfather_job_started');
      return {
        ok: true,
        mode: strategy,
        strategy,
        cutoff_before: cutoff,
        policy,
        marked_approved_count: targetCount,
        job: deepClone(job),
      };
    }

    const markedCount = Math.max(
      0,
      state.memberStats.non_staff_humans - state.memberStats.holding_waiting_role
    );
    emitSandboxChange(state, 'grandfather_cutoff_applied');
    return {
      ok: true,
      mode: strategy,
      strategy,
      cutoff_before: cutoff,
      policy,
      marked_approved_count: markedCount,
      job: null,
    };
  }

  if (pathname.startsWith('/api/onboarding/grandfather/')) {
    const jobId = decodeURIComponent(pathname.slice('/api/onboarding/grandfather/'.length));
    const job = state.grandfatherJobs[jobId];
    if (!job) {
      throw new SandboxHttpError('Grandfathering job not found.', {
        status: 404,
        code: 'not_found',
      });
    }
    if (verb === 'DELETE') {
      job.status = 'cancelled';
      emitSandboxChange(state, 'grandfather_job_cancelled');
      return { ok: true, cancelled: true, job: deepClone(job) };
    }
    if (verb === 'GET') {
      if (job.status === 'running') {
        const nextProcessed = Math.min(job.total_targets, job.processed + 150);
        job.processed = nextProcessed;
        job.succeeded = nextProcessed;
        if (nextProcessed >= job.total_targets) {
          job.status = 'completed';
          state.memberStats.holding_member_role += job.total_targets;
          state.memberStats.missing_member_role_non_staff = Math.max(
            0,
            state.memberStats.missing_member_role_non_staff - job.total_targets
          );
          const memberRole = state.roles.find((r) => r.id === SANDBOX_IDS.ROLE_MEMBER);
          if (memberRole) memberRole.member_count = state.memberStats.holding_member_role;
        }
        persistState(state);
      }
      return { job: deepClone(job), ...deepClone(job) };
    }
  }

  if (verb === 'POST' && pathname === '/api/onboarding/complete') {
    const nowIso = new Date().toISOString();
    state.config.setup_completed = true;
    state.config.setup_completed_at = nowIso;
    if (body?.onboarding_mode) {
      state.config.onboarding_mode = String(body.onboarding_mode);
    }
    emitSandboxChange(state, 'onboarding_completed');
    return {
      ok: true,
      setup_completed: true,
      setup_completed_at: nowIso,
      onboarding_mode: state.config.onboarding_mode,
    };
  }

  // ── 4. Rehearsal Mode Endpoints ────────────────────────────────────────────
  if (verb === 'GET' && pathname === '/api/rehearsal/status') {
    return buildRehearsalStatusResponse(state);
  }

  if (verb === 'PUT' && pathname === '/api/rehearsal/mode') {
    const enabled = Boolean(body?.enabled);
    const nowIso = new Date().toISOString();
    const activeStagedCount = getActiveStagedActions(state).length;
    state.rehearsal.rehearsal_mode = enabled;
    state.config.rehearsal_mode = enabled;
    if (enabled) {
      state.rehearsal.rehearsal_started_at = nowIso;
      state.config.rehearsal_started_at = nowIso;
    } else {
      state.rehearsal.rehearsal_ended_at = nowIso;
      state.config.rehearsal_ended_at = nowIso;
    }
    const warning =
      !enabled && activeStagedCount > 0
        ? `You still have ${activeStagedCount} unapplied staged ${
            activeStagedCount === 1 ? 'item' : 'items'
          }. Use Go Live to apply them cleanly.`
        : null;
    emitSandboxChange(state, 'rehearsal_mode_toggled');
    return {
      ok: true,
      rehearsal_mode: enabled,
      rehearsal_started_at: state.rehearsal.rehearsal_started_at,
      rehearsal_ended_at: state.rehearsal.rehearsal_ended_at,
      staged_count: activeStagedCount,
      warning,
    };
  }

  if (verb === 'GET' && pathname === '/api/rehearsal/staged') {
    const list = getActiveStagedActions(state);
    return { staged_actions: deepClone(list), total: list.length };
  }

  if (verb === 'POST' && pathname === '/api/rehearsal/staged') {
    return handleStageAction(state, body);
  }

  if (verb === 'DELETE' && pathname === '/api/rehearsal/staged') {
    const active = getActiveStagedActions(state);
    for (const a of active) {
      clearSyntheticIdReferences(state, a.synthetic_id);
    }
    state.stagedActions = state.stagedActions.filter((a) => a.status !== 'staged');
    emitSandboxChange(state, 'staged_cleared');
    return { ok: true, deleted: active.length };
  }

  if (verb === 'DELETE' && pathname.startsWith('/api/rehearsal/staged/')) {
    const rawId = decodeURIComponent(pathname.slice('/api/rehearsal/staged/'.length));
    const idx = state.stagedActions.findIndex(
      (a) => a.status === 'staged' && (a.id === rawId || a.synthetic_id === rawId)
    );
    if (idx === -1) {
      throw new SandboxHttpError('Staged item not found.', { status: 404, code: 'not_found' });
    }
    const [removed] = state.stagedActions.splice(idx, 1);
    clearSyntheticIdReferences(state, removed.synthetic_id);
    emitSandboxChange(state, 'staged_deleted');
    return { ok: true, deleted: 1 };
  }

  if (verb === 'POST' && pathname === '/api/rehearsal/simulate/sweeps') {
    return simulateSandboxSweeps(state, body || {});
  }

  if (verb === 'POST' && pathname === '/api/rehearsal/simulate/member') {
    return simulateSandboxMember(state, body || {});
  }

  if (verb === 'GET' && pathname === '/api/rehearsal/events') {
    const eventType = (searchParams.get('event_type') || '').trim();
    const severity = (searchParams.get('severity') || '').trim();
    const q = (searchParams.get('q') || '').trim().toLowerCase();
    const limit = Math.min(200, Math.max(1, Number(searchParams.get('limit') || 50)));
    const offset = Math.max(0, Number(searchParams.get('offset') || 0));

    let filtered = state.shadowEvents;
    if (eventType) {
      const allowedTypes = new Set(eventType.split(',').map((t) => t.trim()).filter(Boolean));
      filtered = filtered.filter((e) => allowedTypes.has(e.event_type));
    }
    if (severity) {
      filtered = filtered.filter((e) => e.severity === severity);
    }
    if (q) {
      filtered = filtered.filter(
        (e) =>
          e.summary.toLowerCase().includes(q) ||
          String(e.actor_username || '').toLowerCase().includes(q) ||
          e.planned_actions.some((a) => {
            const text =
              typeof a === 'string'
                ? a
                : a && typeof a === 'object'
                  ? a.note || a.detail || a.summary || JSON.stringify(a)
                  : String(a ?? '');
            return String(text).toLowerCase().includes(q);
          })
      );
    }

    return {
      events: deepClone(filtered.slice(offset, offset + limit)),
      total: filtered.length,
      limit,
      offset,
    };
  }

  if (verb === 'DELETE' && pathname === '/api/rehearsal/events') {
    const deleted = state.shadowEvents.length;
    state.shadowEvents = [];
    emitSandboxChange(state, 'events_cleared');
    return { ok: true, deleted };
  }

  if (verb === 'POST' && pathname === '/api/rehearsal/go-live') {
    return handleGoLive(state, body || {});
  }

  // ── 4b. Step-Up Re-Confirmation & Guarded Destructive Sandbox Mutations ───
  if (verb === 'POST' && pathname === '/api/admin/step-up/request') {
    return issueSandboxStepUpChallenge(body || {});
  }

  const dsrExecuteMatch = pathname.match(/^\/api\/admin\/privacy\/dsrs\/(\d+)\/execute$/);
  if (verb === 'POST' && dsrExecuteMatch) {
    const dsrId = dsrExecuteMatch[1];
    const confirm = searchParams.get('confirm') === 'true';
    if (confirm) {
      consumeSandboxStepUpToken(headers, body, 'privacy_erasure', dsrId);
    }
    return {
      executed: confirm,
      dsr_id: Number(dsrId),
      summary: {
        total_deleted: 0,
        total_anonymized: 0,
        total_exempt: 0,
        steps: [],
      },
    };
  }

  const revokeSessionMatch = pathname.match(/^\/api\/admin\/sessions\/user\/(\d+)$/);
  if (verb === 'DELETE' && revokeSessionMatch) {
    consumeSandboxStepUpToken(headers, body, 'session_revoke', revokeSessionMatch[1]);
    return { revoked_count: 1, sandbox: true };
  }

  if (verb === 'POST' && pathname === '/api/roles') {
    const name = String(body?.name || '').trim() || 'New Sandbox Role';
    if (hasAdminBit(body?.permissions)) {
      consumeSandboxStepUpToken(headers, body, 'role_grant_administrator', `create:${name}`);
    }
    const newId = String(999999999999995000n + BigInt(state.roles.length + 1));
    const role = {
      id: newId,
      name,
      color: Number(body?.color || 0),
      position: Number(body?.position || 3),
      managed: false,
      hoist: Boolean(body?.hoist),
      mentionable: Boolean(body?.mentionable),
      is_everyone: false,
      is_staff: hasAdminBit(body?.permissions),
      member_count: 0,
      permissions: String(body?.permissions || '0'),
    };
    state.roles.push(role);
    emitSandboxChange(state, 'role_created');
    return { ok: true, role: deepClone(role), position_warning: null };
  }

  const roleCloneMatch = pathname.match(/^\/api\/roles\/(\d+)\/clone$/);
  if (verb === 'POST' && roleCloneMatch) {
    const srcId = roleCloneMatch[1];
    const srcRole = state.roles.find((r) => r.id === srcId);
    const srcPerms = srcRole?.permissions || (srcRole?.is_staff ? '8' : '104324673');
    if (hasAdminBit(srcPerms)) {
      consumeSandboxStepUpToken(headers, body, 'role_grant_administrator', `clone:${srcId}`);
    }
    const newId = String(999999999999995000n + BigInt(state.roles.length + 1));
    const cloned = {
      id: newId,
      name: String(body?.name || '').trim() || `${srcRole?.name || 'Role'} (Copy)`,
      color: Number(body?.color ?? srcRole?.color ?? 0),
      position: Number(body?.position || 3),
      managed: false,
      hoist: Boolean(body?.hoist ?? srcRole?.hoist),
      mentionable: Boolean(body?.mentionable ?? srcRole?.mentionable),
      is_everyone: false,
      is_staff: Boolean(srcRole?.is_staff),
      member_count: 0,
      permissions: srcPerms,
    };
    state.roles.push(cloned);
    emitSandboxChange(state, 'role_cloned');
    return {
      ok: true,
      role: deepClone(cloned),
      overwrites_copied: 0,
      overwrites_skipped: 0,
      skipped_unviewable_count: 0,
      overwrite_failures: [],
      position_warning: null,
    };
  }

  const roleItemMatch = pathname.match(/^\/api\/roles\/(\d+)$/);
  if (roleItemMatch) {
    const roleId = roleItemMatch[1];
    const existing = state.roles.find((r) => r.id === roleId);
    if (verb === 'DELETE') {
      consumeSandboxStepUpToken(headers, body, 'role_delete', roleId);
      state.roles = state.roles.filter((r) => r.id !== roleId);
      emitSandboxChange(state, 'role_deleted');
      return { ok: true, role_id: roleId, name: existing?.name || 'Role' };
    }
    if (verb === 'PATCH') {
      const hadAdmin = existing
        ? hasAdminBit(existing.permissions ?? (existing.is_staff ? '8' : '0'))
        : false;
      const addingAdmin = !hadAdmin && hasAdminBit(body?.permissions);
      if (addingAdmin) {
        consumeSandboxStepUpToken(headers, body, 'role_grant_administrator', roleId);
      }
      if (existing && body && typeof body === 'object') {
        if (typeof body.name === 'string' && body.name.trim()) existing.name = body.name.trim();
        if (typeof body.color === 'number') existing.color = body.color;
        if (typeof body.hoist === 'boolean') existing.hoist = body.hoist;
        if (typeof body.mentionable === 'boolean') existing.mentionable = body.mentionable;
        if (typeof body.permissions === 'string') {
          existing.permissions = body.permissions;
          if (hasAdminBit(body.permissions)) existing.is_staff = true;
        }
        emitSandboxChange(state, 'role_updated');
      }
      return {
        ok: true,
        role: deepClone(existing || { id: roleId, name: body?.name || 'Role' }),
        changed_fields: Object.keys(body || {}),
      };
    }
  }

  const channelDeleteMatch = pathname.match(/^\/api\/channels\/(\d+)$/);
  if (verb === 'DELETE' && channelDeleteMatch) {
    const channelId = channelDeleteMatch[1];
    consumeSandboxStepUpToken(headers, body, 'channel_delete', channelId);
    const existing = state.channels.find((c) => c.id === channelId);
    let orphanedChildrenCount = 0;
    if (existing?.kind === 'category') {
      for (const ch of state.channels) {
        if (ch.parent_id === channelId) {
          ch.parent_id = null;
          ch.parent_name = null;
          orphanedChildrenCount += 1;
        }
      }
    }
    state.channels = state.channels.filter((c) => c.id !== channelId);
    emitSandboxChange(state, 'channel_deleted');
    return {
      ok: true,
      channel_id: channelId,
      name: existing?.name || 'channel',
      kind: existing?.kind || 'text',
      orphaned_children_count: orphanedChildrenCount,
      cleaned_lock: false,
    };
  }

  // ── 4c. Portable Guild Config Export / Import ─────────────────────────────
  if (verb === 'GET' && pathname === '/api/config/export') {
    return buildSandboxPortableConfigExport(state);
  }

  if (verb === 'POST' && pathname === '/api/config/import/preview') {
    return previewSandboxConfigImport(state, body || {}, SandboxHttpError);
  }

  if (verb === 'POST' && pathname === '/api/config/import') {
    const applied = applySandboxConfigImport(state, body || {}, SandboxHttpError);
    emitSandboxChange(state, 'config_portable_imported');
    return applied;
  }

  if (verb === 'GET' && pathname === '/api/status') {
    return {
      ok: true,
      status: 'ok',
      bot_connected: true,
      missing_config: [],
      oauth_configured: true,
      rehearsal_sandbox: true,
      guild_id: SANDBOX_GUILD_ID,
    };
  }

  // ── 5. Supporting Console Routes ───────────────────────────────────────────
  const supporting = handleSupportingSandboxRoute(state, {
    pathname,
    searchParams,
    method: verb,
    body,
  });
  if (supporting.handled) {
    if (supporting.mutated) {
      emitSandboxChange(state, `supporting:${pathname}`);
    }
    return deepClone(supporting.data);
  }

  // Graceful catch-all for read-only auxiliary endpoints so Sandbox exploration never crashes
  if (verb === 'GET') {
    return { ok: true, sandbox: true, items: [], total: 0 };
  }
  throw new SandboxHttpError('This action is unavailable in the training sandbox.', {
    status: 501,
    code: 'sandbox_action_unavailable',
  });
}

function escapeSandboxCsvCell(value) {
  let str = String(value ?? '');
  if (/^[=+\-@\t\r]/.test(str)) {
    str = `'${str}`;
  }
  if (/[",\r\n]/.test(str)) {
    return `"${str.replace(/"/g, '""')}"`;
  }
  return str;
}

function buildCsvRows(headers, rows) {
  const lines = [headers.map(escapeSandboxCsvCell).join(',')];
  for (const row of rows) {
    lines.push(row.map(escapeSandboxCsvCell).join(','));
  }
  return `${lines.join('\n')}\n`;
}

/**
 * Local download interceptor invoked by `apiDownload()` whenever a download
 * targets `SANDBOX_GUILD_ID` so exports never touch the live backend.
 */
export async function handleSandboxApiDownload({
  path,
  resolvedPath,
  filenameFallback = 'sandbox-export.csv',
  signal = null,
}) {
  if (signal?.aborted) {
    throw new DOMException('The operation was aborted.', 'AbortError');
  }

  const state = loadState();
  const { pathname, searchParams } = normalizeSandboxPath(resolvedPath || path);

  if (pathname === '/api/members/directory.csv') {
    const directory = sandboxDirectory(state, searchParams, { exportAll: true });
    const csv = buildCsvRows(
      ['user_id', 'username', 'display_name', 'joined_at', 'message_count', 'level'],
      directory.members.map((m) => [
        m.id,
        m.username,
        m.display_name,
        m.joined_at,
        m.message_count,
        m.level,
      ])
    );
    return {
      blob: new Blob([csv], { type: 'text/csv;charset=utf-8' }),
      contentType: 'text/csv;charset=utf-8',
      filename: directory.cached_members < directory.total_guild_members
        ? 'northwind-makers-members-sandbox-partial.csv'
        : 'northwind-makers-members-sandbox.csv',
      truncated: directory.cached_members < directory.total_guild_members,
    };
  }

  if (pathname === '/api/xp/export.csv') {
    const { rows, window } = sandboxXpRanking(state, searchParams.get('window'));
    const csv = buildCsvRows(
      ['rank', 'user_id', 'display_name', 'level', 'total_xp', 'period_xp', 'window'],
      rows.map((m) => [m.rank, "'" + m.user_id, m.display_name, m.level, m.xp, m.period_xp, window])
    );
    return {
      blob: new Blob([csv], { type: 'text/csv;charset=utf-8' }),
      contentType: 'text/csv;charset=utf-8',
      filename: 'northwind-makers-xp-sandbox.csv',
      truncated: false,
    };
  }

  if (pathname === '/api/sam/reports.csv') {
    const csv = buildCsvRows(
      ['channel', 'kind', 'private', 'status'],
      state.channels
        .filter((c) => c.kind !== 'category')
        .map((c) => [`#${c.name}`, c.kind, c.is_private ? 'yes' : 'no', 'monitored'])
    );
    return {
      blob: new Blob([csv], { type: 'text/csv;charset=utf-8' }),
      contentType: 'text/csv;charset=utf-8',
      filename: 'northwind-makers-sam-reports-sandbox.csv',
      truncated: false,
    };
  }

  if (pathname === '/api/audit-log/export.csv') {
    const csv = buildCsvRows(
      ['created_at', 'event_type', 'severity', 'actor', 'summary'],
      state.shadowEvents.map((ev) => [
        ev.created_at,
        ev.event_type,
        ev.severity,
        ev.actor_username || 'system',
        ev.summary,
      ])
    );
    return {
      blob: new Blob([csv], { type: 'text/csv;charset=utf-8' }),
      contentType: 'text/csv;charset=utf-8',
      filename: 'northwind-makers-audit-log-sandbox.csv',
      truncated: false,
    };
  }

  if (pathname === '/api/config/export') {
    const payload = JSON.stringify(buildSandboxPortableConfigExport(state), null, 2);
    return {
      blob: new Blob([payload], { type: 'application/json;charset=utf-8' }),
      contentType: 'application/json;charset=utf-8',
      filename: 'wlm-guild-config-northwind-makers-sandbox.json',
      truncated: false,
    };
  }

  if (
    pathname === '/api/owner/backup' ||
    pathname.includes('/privacy/export') ||
    filenameFallback.endsWith('.json')
  ) {
    const payload = JSON.stringify(
      {
        sandbox: true,
        guild_id: SANDBOX_GUILD_ID,
        guild_name: state.guild.guild_name,
        exported_at: new Date().toISOString(),
        config: state.config,
      },
      null,
      2
    );
    return {
      blob: new Blob([payload], { type: 'application/json;charset=utf-8' }),
      contentType: 'application/json;charset=utf-8',
      filename: filenameFallback || 'northwind-makers-sandbox-export.json',
      truncated: false,
    };
  }

  const fallbackCsv = buildCsvRows(
    ['guild_id', 'guild_name', 'note'],
    [[SANDBOX_GUILD_ID, state.guild.guild_name, 'Simulated Sandbox export (zero network requests)']]
  );
  return {
    blob: new Blob([fallbackCsv], { type: 'text/csv;charset=utf-8' }),
    contentType: 'text/csv;charset=utf-8',
    filename: filenameFallback || 'northwind-makers-sandbox-export.csv',
    truncated: false,
  };
}

// ── Exported Direct Sandbox Helper Actions ───────────────────────────────────

/**
 * Return the current connected-guild descriptor for Northwind Makers Sandbox.
 */
export function getSandboxGuildSummary() {
  const state = loadState();
  return buildCurrentGuildSummary(state);
}

/**
 * Return a read-only deep clone snapshot of the current Sandbox state.
 */
export function getSandboxSnapshot() {
  const state = loadState();
  const hierarchy = syncRoleManageability(state);
  return {
    ...deepClone(state),
    hierarchy,
    guildSummary: buildCurrentGuildSummary(state),
  };
}

/**
 * Reset the Sandbox back to the initial 2,500-member Northwind Makers preset.
 */
export function resetSandboxState() {
  sandboxStepUpTokens.clear();
  cachedState = createInitialSandboxState();
  emitSandboxChange(cachedState, 'reset');
  return getSandboxSnapshot();
}

/**
 * Simulate dragging `@Community Bot` above `@Admin`, `@Moderator`, and `@Member`
 * in Discord Server Settings > Roles so Stage 0 Preflight turns green live.
 */
export function simulateSandboxDragBotRoleUp() {
  const state = loadState();
  const botRole = state.roles.find((r) => r.id === SANDBOX_IDS.ROLE_BOT);
  if (botRole) {
    const highestNonBot = state.roles.reduce(
      (max, r) => (r.id === botRole.id ? max : Math.max(max, Number(r.position || 0))),
      10
    );
    botRole.position = Math.max(12, highestNonBot + 2);
  }
  const hierarchy = syncRoleManageability(state);
  emitSandboxChange(state, 'drag_bot_role_up');
  return {
    ok: true,
    bot_top_role_position: hierarchy.botTopRolePosition,
    roles_above_bot_count: hierarchy.rolesAboveBotCount,
    roles_above_bot_sample: hierarchy.rolesAboveBotSample,
  };
}

/**
 * Append 4 fresh realistic Quiet Observation shadow events so admins can explore
 * the Shadow Log feed inside the Sandbox without connecting Discord.
 */
export function simulateSandboxTrafficBurst() {
  const state = loadState();
  const now = Date.now();
  const makeIso = (offsetSecs) => new Date(now - offsetSecs * 1000).toISOString();

  const burst = [
    {
      id: state.nextEventId++,
      guild_id: SANDBOX_GUILD_ID,
      event_type: 'member_join',
      severity: 'action',
      actor_user_id: '999999999999990105',
      actor_username: 'casey_print3d',
      channel_id: SANDBOX_IDS.CH_WAITING_ROOM,
      summary: 'Casey joined without pronouns; waiting-room guidance queued in dry-run.',
      planned_actions: [
        'Assign @Waiting role',
        'Post pronoun onboarding prompt in #waiting-room',
      ],
      blocked_reason: 'Rehearsal Mode active: simulated join burst only.',
      created_at: makeIso(5),
    },
    {
      id: state.nextEventId++,
      guild_id: SANDBOX_GUILD_ID,
      event_type: 'nickname_update',
      severity: 'action',
      actor_user_id: '999999999999990108',
      actor_username: 'priya_synth',
      channel_id: SANDBOX_IDS.CH_INTRODUCTIONS,
      summary: 'Priya (she/her) confirmed pronoun format after nickname update.',
      planned_actions: [
        'Grant @Member and @Fresh Faces',
        'Remove @Waiting',
        'Queue Welcome Wagon introduction card',
      ],
      blocked_reason: 'Rehearsal Mode active: zero role edits performed.',
      created_at: makeIso(40),
    },
    {
      id: state.nextEventId++,
      guild_id: SANDBOX_GUILD_ID,
      event_type: 'automod_trigger',
      severity: 'warning',
      actor_user_id: '999999999999990115',
      actor_username: 'noah_welds',
      channel_id: SANDBOX_IDS.CH_GENERAL,
      summary: 'Automod rule "Repeated Mention Burst" matched 6 pings in #general.',
      planned_actions: [
        'Delete message in #general',
        'Apply 10-minute timeout warning to noah_welds',
        'Log Automod incident in #mod-log',
      ],
      blocked_reason: 'Rehearsal Mode active: message not deleted and no timeout issued.',
      created_at: makeIso(95),
    },
    {
      id: state.nextEventId++,
      guild_id: SANDBOX_GUILD_ID,
      event_type: 'welcome_graduation',
      severity: 'info',
      actor_user_id: '999999999999990116',
      actor_username: 'harper_stainedglass',
      channel_id: SANDBOX_IDS.CH_INTRODUCTIONS,
      summary: 'Harper (she/they) reached 52 messages and qualified for Welcome Wagon graduation.',
      planned_actions: [
        'Suggest graduation in Welcome Wagon staff report',
        'Prepare celebration shout-out for #introductions once approved',
      ],
      blocked_reason: 'Rehearsal Mode active: zero messages posted.',
      created_at: makeIso(180),
    },
  ];

  state.shadowEvents = [...burst, ...state.shadowEvents].slice(0, 200);
  emitSandboxChange(state, 'traffic_burst');
  return deepClone(burst);
}
