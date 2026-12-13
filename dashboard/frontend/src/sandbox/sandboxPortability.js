import { SANDBOX_GUILD_ID } from './constants';

export const SANDBOX_PORTABLE_CONFIG_FORMAT = 'wlm-guild-config-v1';

const CHANNEL_FIELDS = [
  'approval_waiting_room_channel_id',
  'welcome_wagon_report_channel_id',
  'welcome_celebration_channel_id',
  'mod_log_channel_id',
  'flag_alert_channel_id',
  'level_up_channel_id',
  'sam_report_channel_id',
];

const CHANNEL_LIST_FIELDS = [
  'xp_excluded_channel_ids',
  'sam_excluded_channel_ids',
  'busy_exempt_channel_ids',
];

const CATEGORY_LIST_FIELDS = [
  'xp_excluded_category_ids',
  'sam_excluded_category_ids',
  'busy_exempt_category_ids',
];

const ROLE_FIELDS = [
  'approval_unapproved_role_id',
  'approval_member_role_id',
  'welcome_wagon_role_id',
  'welcome_new_in_town_role_id',
  'tomato_splatted_role_id',
];

const ROLE_LIST_FIELDS = ['flag_moderator_role_ids', 'restricted_role_ids'];

function buildGuildSettingsExport(cfg) {
  return {
    organization_name: cfg.organization_name || null,
    onboarding_mode: cfg.onboarding_mode || 'existing_server',
    approval_enabled: Boolean(cfg.approval_enabled),
    approval_existing_member_policy: cfg.approval_existing_member_policy || 'new_joins_only',
    approval_waiting_room_channel_id: cfg.approval_waiting_room_channel_id || null,
    approval_unapproved_role_id: cfg.approval_unapproved_role_id || null,
    approval_member_role_id: cfg.approval_member_role_id || null,
    pronoun_regex: cfg.pronoun_regex || '\\([^/\\)]+/[^/\\)]+\\)',
    pronoun_format_hint: cfg.pronoun_format_hint || null,
    welcome_wagon_enabled: Boolean(cfg.welcome_wagon_enabled),
    welcome_graduation_threshold: Number(cfg.welcome_graduation_threshold ?? 50),
    welcome_wagon_role_id: cfg.welcome_wagon_role_id || null,
    welcome_new_in_town_role_id: cfg.welcome_new_in_town_role_id || null,
    welcome_wagon_report_channel_id: cfg.welcome_wagon_report_channel_id || null,
    welcome_celebration_channel_id: cfg.welcome_celebration_channel_id || null,
    mod_log_channel_id: cfg.mod_log_channel_id || null,
    flag_alert_channel_id: cfg.flag_alert_channel_id || null,
    flag_moderator_role_ids: [...(cfg.flag_moderator_role_ids || [])].sort(),
    restricted_role_ids: [...(cfg.restricted_role_ids || [])].sort(),
    level_up_channel_id: cfg.level_up_channel_id || null,
    level_up_announcements: Boolean(cfg.level_up_announcements),
    level_up_overflow_only: Boolean(cfg.level_up_overflow_only),
    xp_excluded_channel_ids: [...(cfg.xp_excluded_channel_ids || [])].sort(),
    xp_excluded_category_ids: [...(cfg.xp_excluded_category_ids || [])].sort(),
    sam_enabled: Boolean(cfg.sam_enabled),
    sam_report_channel_id: cfg.sam_report_channel_id || null,
    sam_digest_cadence: cfg.sam_digest_cadence || 'off',
    sam_excluded_channel_ids: [...(cfg.sam_excluded_channel_ids || [])].sort(),
    sam_excluded_category_ids: [...(cfg.sam_excluded_category_ids || [])].sort(),
    tomato_enabled: Boolean(cfg.tomato_enabled),
    tomato_splatted_role_id: cfg.tomato_splatted_role_disabled
      ? null
      : cfg.tomato_splatted_role_id || null,
    tomato_splatted_role_enabled: Boolean(cfg.tomato_splatted_role_enabled),
    tomato_chat_drops_enabled: Boolean(cfg.tomato_chat_drops_enabled),
    busy_mode: cfg.busy_mode || 'balanced',
    busy_exempt_channel_ids: [...(cfg.busy_exempt_channel_ids || [])].sort(),
    busy_exempt_category_ids: [...(cfg.busy_exempt_category_ids || [])].sort(),
  };
}

/**
 * Build a sanitized `wlm-guild-config-v1` export payload from the current Sandbox state.
 */
export function buildSandboxPortableConfigExport(state) {
  const guildSettings = buildGuildSettingsExport(state.config || {});
  const xpMod = state.modules?.xp || {};
  const xp = {
    settings: {
      message_xp_enabled: Boolean(xpMod.settings?.message_xp_enabled ?? true),
      message_xp_min: Number(xpMod.settings?.message_xp_min ?? 15),
      message_xp_max: Number(xpMod.settings?.message_xp_max ?? 25),
      message_cooldown_seconds: Number(xpMod.settings?.message_cooldown_seconds ?? 60),
      message_min_length: Number(xpMod.settings?.message_min_length ?? 1),
      message_daily_cap: Number(xpMod.settings?.message_daily_cap ?? 1500),
      voice_xp_enabled: Boolean(xpMod.settings?.voice_xp_enabled ?? false),
      voice_xp_per_interval: Number(xpMod.settings?.voice_xp_per_interval ?? 10),
      voice_interval_minutes: Number(xpMod.settings?.voice_interval_minutes ?? 5),
      voice_daily_cap: Number(xpMod.settings?.voice_daily_cap ?? 500),
      voice_min_channel_members: Number(xpMod.settings?.voice_min_channel_members ?? 2),
      reaction_xp_enabled: Boolean(xpMod.settings?.reaction_xp_enabled ?? false),
      reaction_xp_min: Number(xpMod.settings?.reaction_xp_min ?? 2),
      reaction_xp_max: Number(xpMod.settings?.reaction_xp_max ?? 5),
      reaction_cooldown_seconds: Number(xpMod.settings?.reaction_cooldown_seconds ?? 30),
      reaction_daily_cap: Number(xpMod.settings?.reaction_daily_cap ?? 300),
      admin_daily_award_cap: Number(xpMod.settings?.admin_daily_award_cap ?? 50000),
      excluded_role_ids: [...(xpMod.excluded_role_ids || [])].sort(),
    },
    level_rewards: (xpMod.level_rewards || []).map((r) => ({
      level: Number(r.level),
      role_id: String(r.role_id),
      bonus_coins: Number(r.bonus_coins || 0),
    })),
    role_multipliers: (xpMod.multipliers || []).map((m) => ({
      role_id: String(m.role_id),
      multiplier: Number(m.multiplier),
    })),
  };

  const qa = { ...(state.modules?.qa || {}) };
  const suggestions = { ...(state.modules?.suggestions || {}) };
  const askMod = { ...(state.modules?.askMod || {}) };

  const channelsMap = new Map((state.channels || []).map((c) => [String(c.id), c]));
  const rolesMap = new Map((state.roles || []).map((r) => [String(r.id), r]));
  const refNames = { channels: {}, categories: {}, roles: {} };

  const addChRef = (id) => {
    if (!id) return;
    const ch = channelsMap.get(String(id));
    if (ch && ch.kind !== 'category') refNames.channels[String(id)] = `#${ch.name}`;
  };
  const addCatRef = (id) => {
    if (!id) return;
    const ch = channelsMap.get(String(id));
    if (ch && ch.kind === 'category') refNames.categories[String(id)] = ch.name;
  };
  const addRoleRef = (id) => {
    if (!id) return;
    const role = rolesMap.get(String(id));
    if (role && !role.is_everyone) refNames.roles[String(id)] = `@${role.name}`;
  };

  for (const k of CHANNEL_FIELDS) addChRef(guildSettings[k]);
  for (const k of CHANNEL_LIST_FIELDS) (guildSettings[k] || []).forEach(addChRef);
  for (const k of CATEGORY_LIST_FIELDS) (guildSettings[k] || []).forEach(addCatRef);
  for (const k of ROLE_FIELDS) addRoleRef(guildSettings[k]);
  for (const k of ROLE_LIST_FIELDS) (guildSettings[k] || []).forEach(addRoleRef);
  xp.level_rewards.forEach((r) => addRoleRef(r.role_id));
  xp.role_multipliers.forEach((m) => addRoleRef(m.role_id));
  addChRef(qa.mod_alert_channel_id);
  addChRef(qa.helper_channel_id);
  addChRef(qa.default_forum_channel_id);
  addRoleRef(qa.helper_role_id);
  addChRef(suggestions.board_channel_id);
  addChRef(suggestions.mod_alert_channel_id);
  addChRef(askMod.parent_channel_id);
  addChRef(askMod.staff_alert_channel_id);
  addChRef(askMod.sla_alert_channel_id);
  (askMod.ping_role_ids || []).forEach(addRoleRef);
  addRoleRef(askMod.sla_alert_role_id);

  return {
    format: SANDBOX_PORTABLE_CONFIG_FORMAT,
    exported_at: new Date().toISOString(),
    source_guild_name: state.guild?.guild_name || 'Northwind Makers',
    discord_reference_names: refNames,
    guild_settings: guildSettings,
    xp,
    qa,
    suggestions,
    ask_mod: askMod,
    public_leaderboard: {
      enabled: Boolean(state.modules?.publicLeaderboard?.enabled ?? false),
      show_xp: Boolean(state.modules?.publicLeaderboard?.show_xp ?? true),
      show_tomato: Boolean(state.modules?.publicLeaderboard?.show_tomato ?? true),
    },
  };
}

function normalizeEnvelope(body, HttpErrorClass) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) {
    throw new HttpErrorClass('Expected a JSON object containing a portable guild config.', {
      status: 400,
      code: 'invalid_config_payload',
    });
  }
  const policy = body.missing_ref_policy || 'skip_missing';
  if (policy !== 'skip_missing' && policy !== 'reject') {
    throw new HttpErrorClass("missing_ref_policy must be 'skip_missing' or 'reject'.", {
      status: 400,
      code: 'invalid_missing_ref_policy',
    });
  }
  const config = body.config && typeof body.config === 'object' ? body.config : body;
  if (config.format !== SANDBOX_PORTABLE_CONFIG_FORMAT) {
    throw new HttpErrorClass(
      `Unsupported config format '${config.format || '(missing)'}': expected '${SANDBOX_PORTABLE_CONFIG_FORMAT}'.`,
      { status: 400, code: 'invalid_config_format' }
    );
  }
  return { config, policy };
}

function evaluateSandboxImport(state, body, HttpErrorClass) {
  const { config, policy } = normalizeEnvelope(body, HttpErrorClass);
  const current = buildSandboxPortableConfigExport(state);
  const channelsMap = new Map((state.channels || []).map((c) => [String(c.id), c]));
  const rolesMap = new Map(
    (state.roles || []).filter((r) => !r.is_everyone).map((r) => [String(r.id), r])
  );
  const sourceNames = config.discord_reference_names || {};

  const missingRefs = [];
  const warnings = [];
  const changes = [];
  const sectionsIncluded = [];

  if (state.rehearsal?.rehearsal_mode) {
    warnings.push(
      'Rehearsal Mode is active on this server. Importing updates saved configuration only and never mutates Discord channels or roles.'
    );
  }

  const checkCh = (section, field, rawId, expectCategory = false) => {
    if (!rawId) return null;
    const id = String(rawId).trim();
    if (!id) return null;
    const found = channelsMap.get(id);
    if (found && (expectCategory ? found.kind === 'category' : found.kind !== 'category')) {
      return id;
    }
    const expectedName = expectCategory
      ? sourceNames.categories?.[id] || null
      : sourceNames.channels?.[id] || null;
    missingRefs.push({
      section,
      field,
      kind: expectCategory ? 'category' : 'channel',
      id,
      expected_name: expectedName,
      reason: found
        ? `Channel #${found.name} has incompatible type.`
        : expectCategory
          ? 'Category was not found on the target Discord server.'
          : 'Channel was not found on the target Discord server.',
    });
    return policy === 'skip_missing' ? null : id;
  };

  const checkRole = (section, field, rawId) => {
    if (!rawId) return null;
    const id = String(rawId).trim();
    if (!id) return null;
    if (id === SANDBOX_GUILD_ID) {
      throw new HttpErrorClass(`${section}.${field} cannot be the @everyone role.`, {
        status: 400,
        code: 'invalid_config_value',
      });
    }
    if (rolesMap.has(id)) return id;
    missingRefs.push({
      section,
      field,
      kind: 'role',
      id,
      expected_name: sourceNames.roles?.[id] || null,
      reason: 'Role was not found on the target Discord server.',
    });
    return policy === 'skip_missing' ? null : id;
  };

  const resolved = {};

  if (config.guild_settings && typeof config.guild_settings === 'object') {
    sectionsIncluded.push('guild_settings');
    const nextGs = { ...current.guild_settings, ...config.guild_settings };
    for (const k of CHANNEL_FIELDS) {
      nextGs[k] = checkCh('guild_settings', k, nextGs[k], false);
    }
    for (const k of CHANNEL_LIST_FIELDS) {
      nextGs[k] = (nextGs[k] || []).map((id) => checkCh('guild_settings', k, id, false)).filter(Boolean).sort();
    }
    for (const k of CATEGORY_LIST_FIELDS) {
      nextGs[k] = (nextGs[k] || []).map((id) => checkCh('guild_settings', k, id, true)).filter(Boolean).sort();
    }
    for (const k of ROLE_FIELDS) {
      nextGs[k] = checkRole('guild_settings', k, nextGs[k]);
    }
    for (const k of ROLE_LIST_FIELDS) {
      nextGs[k] = (nextGs[k] || []).map((id) => checkRole('guild_settings', k, id)).filter(Boolean).sort();
    }
    if (nextGs.sam_digest_cadence !== 'off' && !nextGs.sam_report_channel_id) {
      nextGs.sam_digest_cadence = 'off';
      warnings.push(
        "SAM digest cadence was reset to 'off' because sam_report_channel_id was missing on this server."
      );
    }
    resolved.guild_settings = nextGs;
    for (const key of Object.keys(nextGs).sort()) {
      if (JSON.stringify(current.guild_settings[key]) !== JSON.stringify(nextGs[key])) {
        changes.push({
          section: 'guild_settings',
          field: key,
          before: current.guild_settings[key],
          after: nextGs[key],
        });
      }
    }
  }

  if (config.qa && typeof config.qa === 'object') {
    sectionsIncluded.push('qa');
    const nextQa = { ...current.qa, ...config.qa };
    nextQa.mod_alert_channel_id = checkCh('qa', 'mod_alert_channel_id', nextQa.mod_alert_channel_id);
    nextQa.helper_channel_id = checkCh('qa', 'helper_channel_id', nextQa.helper_channel_id);
    nextQa.default_forum_channel_id = checkCh(
      'qa',
      'default_forum_channel_id',
      nextQa.default_forum_channel_id
    );
    nextQa.helper_role_id = checkRole('qa', 'helper_role_id', nextQa.helper_role_id);
    resolved.qa = nextQa;
    for (const key of Object.keys(nextQa).sort()) {
      if (JSON.stringify(current.qa[key]) !== JSON.stringify(nextQa[key])) {
        changes.push({ section: 'qa', field: key, before: current.qa[key], after: nextQa[key] });
      }
    }
  }

  if (config.suggestions && typeof config.suggestions === 'object') {
    sectionsIncluded.push('suggestions');
    const nextSug = { ...current.suggestions, ...config.suggestions };
    nextSug.board_channel_id = checkCh('suggestions', 'board_channel_id', nextSug.board_channel_id);
    nextSug.mod_alert_channel_id = checkCh(
      'suggestions',
      'mod_alert_channel_id',
      nextSug.mod_alert_channel_id
    );
    resolved.suggestions = nextSug;
    for (const key of Object.keys(nextSug).sort()) {
      if (JSON.stringify(current.suggestions[key]) !== JSON.stringify(nextSug[key])) {
        changes.push({
          section: 'suggestions',
          field: key,
          before: current.suggestions[key],
          after: nextSug[key],
        });
      }
    }
  }

  if (config.ask_mod && typeof config.ask_mod === 'object') {
    sectionsIncluded.push('ask_mod');
    const nextAm = { ...current.ask_mod, ...config.ask_mod };
    nextAm.parent_channel_id = checkCh('ask_mod', 'parent_channel_id', nextAm.parent_channel_id);
    nextAm.staff_alert_channel_id = checkCh(
      'ask_mod',
      'staff_alert_channel_id',
      nextAm.staff_alert_channel_id
    );
    nextAm.sla_alert_channel_id = checkCh(
      'ask_mod',
      'sla_alert_channel_id',
      nextAm.sla_alert_channel_id
    );
    nextAm.ping_role_ids = (nextAm.ping_role_ids || [])
      .map((id) => checkRole('ask_mod', 'ping_role_ids', id))
      .filter(Boolean)
      .sort();
    nextAm.sla_alert_role_id = checkRole(
      'ask_mod',
      'sla_alert_role_id',
      nextAm.sla_alert_role_id
    );
    resolved.ask_mod = nextAm;
    for (const key of Object.keys(nextAm).sort()) {
      if (JSON.stringify(current.ask_mod[key]) !== JSON.stringify(nextAm[key])) {
        changes.push({
          section: 'ask_mod',
          field: key,
          before: current.ask_mod[key],
          after: nextAm[key],
        });
      }
    }
  }

  if (config.xp && typeof config.xp === 'object') {
    sectionsIncluded.push('xp');
    const nextSettings = { ...current.xp.settings, ...(config.xp.settings || {}) };
    nextSettings.excluded_role_ids = (nextSettings.excluded_role_ids || [])
      .map((id) => checkRole('xp.settings', 'excluded_role_ids', id))
      .filter(Boolean)
      .sort();
    const nextRewards = (config.xp.level_rewards || [])
      .map((r) => {
        const rid = checkRole('xp.level_rewards', `level_${r.level}.role_id`, r.role_id);
        return rid ? { level: Number(r.level), role_id: rid, bonus_coins: Number(r.bonus_coins || 0) } : null;
      })
      .filter(Boolean);
    const nextMults = (config.xp.role_multipliers || [])
      .map((m) => {
        const rid = checkRole('xp.role_multipliers', 'role_id', m.role_id);
        return rid ? { role_id: rid, multiplier: Number(m.multiplier) } : null;
      })
      .filter(Boolean);
    resolved.xp = { settings: nextSettings, level_rewards: nextRewards, role_multipliers: nextMults };
    for (const key of Object.keys(nextSettings).sort()) {
      if (JSON.stringify(current.xp.settings[key]) !== JSON.stringify(nextSettings[key])) {
        changes.push({
          section: 'xp.settings',
          field: key,
          before: current.xp.settings[key],
          after: nextSettings[key],
        });
      }
    }
  }

  if (config.public_leaderboard && typeof config.public_leaderboard === 'object') {
    sectionsIncluded.push('public_leaderboard');
    const nextPlb = { ...current.public_leaderboard, ...config.public_leaderboard };
    resolved.public_leaderboard = nextPlb;
    for (const key of Object.keys(nextPlb).sort()) {
      if (current.public_leaderboard[key] !== nextPlb[key]) {
        changes.push({
          section: 'public_leaderboard',
          field: key,
          before: current.public_leaderboard[key],
          after: nextPlb[key],
        });
      }
    }
  }

  if (sectionsIncluded.length === 0) {
    throw new HttpErrorClass('Portable config contains no recognized configuration sections.', {
      status: 400,
      code: 'invalid_config_value',
    });
  }

  if (missingRefs.length > 0) {
    warnings.push(
      policy === 'skip_missing'
        ? `${missingRefs.length} Discord reference(s) do not exist on this server and will be skipped.`
        : `${missingRefs.length} Discord reference(s) do not exist on this server. Import is blocked while policy is 'reject'.`
    );
  }

  return {
    policy,
    config,
    resolved,
    sectionsIncluded,
    changes,
    missingRefs,
    warnings,
    canApply: !(policy === 'reject' && missingRefs.length > 0),
  };
}

export function previewSandboxConfigImport(state, body, HttpErrorClass) {
  const evalResult = evaluateSandboxImport(state, body, HttpErrorClass);
  return {
    valid: true,
    format: SANDBOX_PORTABLE_CONFIG_FORMAT,
    source_guild_name: evalResult.config.source_guild_name || null,
    missing_ref_policy: evalResult.policy,
    discord_cache_available: true,
    rehearsal_mode: Boolean(state.rehearsal?.rehearsal_mode),
    sections_included: evalResult.sectionsIncluded,
    changes: evalResult.changes,
    missing_discord_refs: evalResult.missingRefs,
    warnings: evalResult.warnings,
    can_apply: evalResult.canApply,
  };
}

export function applySandboxConfigImport(state, body, HttpErrorClass) {
  const evalResult = evaluateSandboxImport(state, body, HttpErrorClass);
  if (!evalResult.canApply) {
    throw new HttpErrorClass(
      `Import rejected because ${evalResult.missingRefs.length} referenced Discord channel, category, or role ID(s) were not found on this server.`,
      { status: 400, code: 'missing_discord_refs' }
    );
  }

  if (evalResult.resolved.guild_settings) {
    Object.assign(state.config, evalResult.resolved.guild_settings, {
      updated_at: new Date().toISOString(),
    });
  }
  if (evalResult.resolved.qa) {
    state.modules.qa = { ...state.modules.qa, ...evalResult.resolved.qa };
  }
  if (evalResult.resolved.suggestions) {
    state.modules.suggestions = { ...state.modules.suggestions, ...evalResult.resolved.suggestions };
  }
  if (evalResult.resolved.ask_mod) {
    state.modules.askMod = { ...state.modules.askMod, ...evalResult.resolved.ask_mod };
  }
  if (evalResult.resolved.xp) {
    state.modules.xp.settings = {
      ...state.modules.xp.settings,
      ...evalResult.resolved.xp.settings,
    };
    state.modules.xp.excluded_role_ids = evalResult.resolved.xp.settings.excluded_role_ids || [];
    state.modules.xp.level_rewards = evalResult.resolved.xp.level_rewards;
    state.modules.xp.multipliers = evalResult.resolved.xp.role_multipliers;
  }
  if (evalResult.resolved.public_leaderboard) {
    state.modules.publicLeaderboard = { ...evalResult.resolved.public_leaderboard };
  }

  return {
    ok: true,
    format: SANDBOX_PORTABLE_CONFIG_FORMAT,
    missing_ref_policy: evalResult.policy,
    rehearsal_mode: Boolean(state.rehearsal?.rehearsal_mode),
    sections_applied: evalResult.sectionsIncluded,
    changes_applied: evalResult.changes.length,
    skipped_discord_refs: evalResult.missingRefs,
    warnings: evalResult.warnings,
  };
}
