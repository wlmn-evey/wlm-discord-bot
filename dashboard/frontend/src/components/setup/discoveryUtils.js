import { guildPath } from '../../api';
import { isRoleManageableByBot } from '../pickers';

export const CORE_PERMISSION_ITEMS = [
  { key: 'manage_roles', label: 'Manage Roles', requiredFor: 'Member, newcomer, supporter, and self-roles' },
  { key: 'manage_channels', label: 'Manage Channels', requiredFor: 'Inline channel setup and channel locks' },
  { key: 'manage_nicknames', label: 'Manage Nicknames', requiredFor: 'Pronoun nickname updates' },
  { key: 'create_private_threads', label: 'Create Private Threads', requiredFor: 'Ask a Mod private threads' },
  { key: 'manage_threads', label: 'Manage Threads', requiredFor: 'Q&A, Suggestions, and Ask a Mod threads' },
  { key: 'moderate_members', label: 'Moderate Members', requiredFor: 'Timeouts and Automod escalation' },
  { key: 'embed_links', label: 'Embed Links', requiredFor: 'Panels, welcome cards, and mod logs' },
  { key: 'view_audit_log', label: 'View Audit Log', requiredFor: 'Moderation and role audit diagnostics' },
];

export const CORE_SETUP_SUGGESTION_META = [
  { key: 'approval_waiting_room_channel_id', label: 'Waiting Room Channel', kind: 'channel', step: 'onboarding' },
  { key: 'approval_unapproved_role_id', label: 'Waiting Room Role', kind: 'role', mustBeManageable: true, step: 'onboarding' },
  { key: 'approval_member_role_id', label: 'Approved Member Role', kind: 'role', mustBeManageable: true, step: 'onboarding' },
  { key: 'welcome_wagon_role_id', label: 'Welcome Team Role', kind: 'role', step: 'welcome' },
  { key: 'welcome_new_in_town_role_id', label: 'Newcomer Role', kind: 'role', mustBeManageable: true, step: 'welcome' },
  { key: 'welcome_wagon_report_channel_id', label: 'Graduation Report Channel', kind: 'channel', step: 'welcome' },
  { key: 'welcome_celebration_channel_id', label: 'Celebration Channel', kind: 'channel', step: 'welcome' },
  { key: 'mod_log_channel_id', label: 'Moderation Log Channel', kind: 'channel', step: 'moderation' },
  { key: 'flag_alert_channel_id', label: 'Flag Alerts Channel', kind: 'channel', step: 'moderation' },
  { key: 'flag_moderator_role_ids', label: 'Moderator Roles', kind: 'role_multi', step: 'moderation' },
  { key: 'restricted_role_ids', label: 'Restricted / Mute Roles', kind: 'role_multi', step: 'moderation' },
  { key: 'level_up_channel_id', label: 'Level-Up Channel', kind: 'channel', step: 'leveling' },
  { key: 'tomato_splatted_role_id', label: 'Splatted Role', kind: 'role', mustBeManageable: true, step: 'leveling' },
  { key: 'sam_report_channel_id', label: 'Channel Health Digest Channel', kind: 'channel', step: 'sam' },
];

function normalizeCandidate(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const id = raw.id ?? raw.channel_id ?? raw.role_id ?? null;
  if (!id) return null;
  const confidence = String(raw.confidence || 'medium').toLowerCase();
  return {
    id: String(id),
    name: String(raw.name || ''),
    confidence: confidence === 'high' || confidence === 'low' ? confidence : 'medium',
    reason: String(raw.reason || ''),
    manageable:
      typeof raw.manageable === 'boolean'
        ? raw.manageable
        : typeof raw.manageable_by_bot === 'boolean'
          ? raw.manageable_by_bot
          : typeof raw.bot_can_manage === 'boolean'
            ? raw.bot_can_manage
            : true,
    memberCount: typeof raw.current_member_count === 'number'
      ? raw.current_member_count
      : typeof raw.member_count === 'number'
        ? raw.member_count
        : null,
    warnings: Array.isArray(raw.warnings) ? raw.warnings.filter(Boolean) : [],
  };
}

/**
 * Extract the top auto-discovered suggestion(s) for a config field key from
 * `discovery.suggestions`, tolerating single-object, slot-with-candidates, and
 * array payload shapes.
 */
export function extractSuggestion(suggestions, key) {
  if (!suggestions || typeof suggestions !== 'object' || !key) return null;
  const slot = suggestions[key];
  if (!slot) return null;

  let candidates = [];
  let alreadyBoundId = null;

  if (Array.isArray(slot)) {
    candidates = slot.map(normalizeCandidate).filter(Boolean);
  } else if (typeof slot === 'object') {
    const rawBoundId = slot.already_bound_id ?? slot.current_id ?? null;
    alreadyBoundId = rawBoundId ? String(rawBoundId) : null;
    if (Array.isArray(slot.candidates) && slot.candidates.length > 0) {
      candidates = slot.candidates.map(normalizeCandidate).filter(Boolean);
    } else if (Array.isArray(slot.matches) && slot.matches.length > 0) {
      candidates = slot.matches.map(normalizeCandidate).filter(Boolean);
    } else if (slot.top_suggestion && typeof slot.top_suggestion === 'object') {
      const topSug = normalizeCandidate(slot.top_suggestion);
      if (topSug) candidates = [topSug];
    } else if (slot.best && typeof slot.best === 'object') {
      const best = normalizeCandidate(slot.best);
      if (best) candidates = [best];
    } else if (slot.suggested && typeof slot.suggested === 'object') {
      const sug = normalizeCandidate(slot.suggested);
      if (sug) candidates = [sug];
    } else {
      const direct = normalizeCandidate(slot);
      if (direct) candidates = [direct];
    }
  }

  if (candidates.length === 0) return null;
  const top = candidates[0];
  return {
    id: top.id,
    ids: candidates.map((c) => c.id),
    name: top.name,
    confidence: top.confidence,
    reason: top.reason,
    manageable: top.manageable,
    memberCount: top.memberCount,
    warnings: top.warnings,
    alreadyBoundId,
    candidates,
  };
}

/**
 * Compute a safe auto-fill patch for ONLY currently empty fields in the setup
 * draft form using high/medium-confidence suggestions. Never overwrites
 * deliberate user choices or introduces member/unapproved role collisions.
 */
export function buildAutoFillPatch(form, discovery, guildMeta = null) {
  if (!form || !discovery?.suggestions) {
    return { patch: {}, appliedFields: [], skippedWarnings: [] };
  }

  const patch = {};
  const appliedFields = [];
  const skippedWarnings = [];

  const assignedApprovalRoles = new Set(
    [form.approval_unapproved_role_id, form.approval_member_role_id].filter(Boolean).map(String)
  );
  const assignedWelcomeRoles = new Set(
    [form.welcome_wagon_role_id, form.welcome_new_in_town_role_id].filter(Boolean).map(String)
  );

  for (const meta of CORE_SETUP_SUGGESTION_META) {
    const sug = extractSuggestion(discovery.suggestions, meta.key);
    if (!sug) continue;
    if (sug.confidence === 'low') continue;

    if (meta.kind === 'role_multi') {
      const current = Array.isArray(form[meta.key]) ? form[meta.key] : [];
      if (current.length > 0) continue;
      const eligible = sug.candidates
        .filter((c) => c.confidence !== 'low')
        .map((c) => c.id);
      if (eligible.length === 0) continue;
      patch[meta.key] = eligible;
      appliedFields.push({
        key: meta.key,
        label: meta.label,
        targetLabel: sug.candidates
          .filter((c) => eligible.includes(c.id))
          .map((c) => `@${c.name || c.id}`)
          .join(', '),
        confidence: sug.confidence,
      });
      continue;
    }

    const currentVal = form[meta.key];
    const isEmpty =
      meta.key === 'tomato_splatted_role_id'
        ? !currentVal || currentVal === 'auto'
        : !currentVal;
    if (!isEmpty) continue;

    // Prevent role collisions between paired roles
    if (
      (meta.key === 'approval_unapproved_role_id' || meta.key === 'approval_member_role_id') &&
      assignedApprovalRoles.has(sug.id)
    ) {
      skippedWarnings.push(`Skipped ${meta.label} to avoid reusing the same role.`);
      continue;
    }
    if (
      (meta.key === 'welcome_wagon_role_id' || meta.key === 'welcome_new_in_town_role_id') &&
      assignedWelcomeRoles.has(sug.id)
    ) {
      skippedWarnings.push(`Skipped ${meta.label} to avoid reusing the same role.`);
      continue;
    }

    // Respect a negative manageability check from either source.
    if (meta.kind === 'role' && meta.mustBeManageable) {
      const liveRole = guildMeta?.getRole?.(sug.id);
      const manageable = sug.manageable &&
        (!liveRole || isRoleManageableByBot(liveRole, guildMeta?.botTopPosition));
      if (!manageable) {
        skippedWarnings.push(
          `Matched @${sug.name || sug.id} for ${meta.label}, but it currently cannot be assigned by the bot. Check Discord role order and permissions.`
        );
        continue;
      }
    }

    patch[meta.key] = sug.id;
    if (meta.key === 'approval_unapproved_role_id' || meta.key === 'approval_member_role_id') {
      assignedApprovalRoles.add(sug.id);
    }
    if (meta.key === 'welcome_wagon_role_id' || meta.key === 'welcome_new_in_town_role_id') {
      assignedWelcomeRoles.add(sug.id);
    }

    const prefix = meta.kind === 'channel' ? '#' : '@';
    appliedFields.push({
      key: meta.key,
      label: meta.label,
      targetLabel: `${prefix}${sug.name || sug.id}`,
      confidence: sug.confidence,
    });
  }

  return { patch, appliedFields, skippedWarnings };
}

const CORE_PERMISSION_KEY_BY_ALIAS = {
  manage_roles: 'manage_roles',
  'manage roles': 'manage_roles',
  manage_channels: 'manage_channels',
  'manage channels': 'manage_channels',
  manage_nicknames: 'manage_nicknames',
  'manage nicknames': 'manage_nicknames',
  create_private_threads: 'create_private_threads',
  'create private threads': 'create_private_threads',
  manage_threads: 'manage_threads',
  'manage threads': 'manage_threads',
  moderate_members: 'moderate_members',
  'moderate members': 'moderate_members',
  'timeout / moderate members': 'moderate_members',
  embed_links: 'embed_links',
  'embed links': 'embed_links',
  view_audit_log: 'view_audit_log',
  'view audit log': 'view_audit_log',
};

function resolveCorePermissionKey(raw) {
  const lowered = String(raw || '').trim().toLowerCase();
  if (!lowered) return null;
  if (CORE_PERMISSION_KEY_BY_ALIAS[lowered]) return CORE_PERMISSION_KEY_BY_ALIAS[lowered];
  const underscored = lowered.replace(/[\s/-]+/g, '_').replace(/^_|_$/g, '');
  return CORE_PERMISSION_KEY_BY_ALIAS[underscored] || null;
}

/**
 * Merge `discovery.preflight` and live `GuildMetadataProvider` state into a
 * single normalized readiness summary.
 */
export function normalizePreflight(discovery, guildMeta) {
  const pre = discovery?.preflight || {};
  const metaPerms = guildMeta?.botPermissions || null;
  const rawPerms = pre.permissions && typeof pre.permissions === 'object' ? pre.permissions : null;

  const missingMap = new Map();
  const extraMissingMap = new Map();
  if (Array.isArray(pre.missing_permissions)) {
    for (const item of pre.missing_permissions) {
      if (typeof item === 'string') {
        const label = item.trim();
        if (!label) continue;
        const coreKey = resolveCorePermissionKey(label);
        if (coreKey) {
          missingMap.set(coreKey, { key: coreKey, label, severity: 'warning' });
        } else {
          const extraKey = label.toLowerCase().replace(/[^a-z0-9]+/g, '_').replace(/^_|_$/g, '');
          if (extraKey && !extraMissingMap.has(extraKey)) {
            extraMissingMap.set(extraKey, {
              key: extraKey,
              label,
              granted: false,
              severity: 'warning',
              requiredFor: 'Recommended Discord permission for full bot features',
              extra: true,
            });
          }
        }
      } else if (item && typeof item === 'object' && (item.key || item.label)) {
        const rawIdentifier = String(item.key || item.label).trim();
        const coreKey = resolveCorePermissionKey(rawIdentifier) || resolveCorePermissionKey(item.label);
        if (coreKey) {
          missingMap.set(coreKey, { ...item, key: coreKey });
        } else {
          const extraKey = rawIdentifier
            .toLowerCase()
            .replace(/[^a-z0-9]+/g, '_')
            .replace(/^_|_$/g, '');
          if (extraKey && !extraMissingMap.has(extraKey)) {
            extraMissingMap.set(extraKey, {
              key: extraKey,
              label: String(item.label || item.key),
              granted: false,
              severity: item.severity || 'warning',
              requiredFor:
                Array.isArray(item.required_for) && item.required_for.length > 0
                  ? item.required_for.join(', ')
                  : 'Recommended Discord permission for full bot features',
              extra: true,
            });
          }
        }
      }
    }
  }

  const permissionChecks = CORE_PERMISSION_ITEMS.map((item) => {
    let granted = null;
    if (rawPerms && typeof rawPerms[item.key] === 'boolean') {
      granted = rawPerms[item.key];
    } else if (missingMap.has(item.key)) {
      granted = false;
    } else if (metaPerms && typeof metaPerms[item.key] === 'boolean') {
      granted = metaPerms[item.key];
    }
    const missingInfo = missingMap.get(item.key) || null;
    return {
      ...item,
      granted,
      severity: missingInfo?.severity || (granted === false ? 'warning' : 'ok'),
      requiredFor:
        Array.isArray(missingInfo?.required_for) && missingInfo.required_for.length > 0
          ? missingInfo.required_for.join(', ')
          : item.requiredFor,
    };
  });

  const extraMissingPermissions = Array.from(extraMissingMap.values());
  const missingPermissions = [
    ...permissionChecks.filter((p) => p.granted === false),
    ...extraMissingPermissions,
  ];

  const botTopPosition =
    typeof pre.bot_top_role_position === 'number'
      ? pre.bot_top_role_position
      : typeof guildMeta?.botTopPosition === 'number'
        ? guildMeta.botTopPosition
        : null;

  const botTopRoleId = pre.bot_top_role_id
    ? String(pre.bot_top_role_id)
    : guildMeta?.botTopRoleId || null;

  const botTopRole = botTopRoleId ? guildMeta?.getRole?.(botTopRoleId) || null : null;

  const rolesAboveBotFromMeta =
    typeof botTopPosition === 'number' && Array.isArray(guildMeta?.roles)
      ? guildMeta.roles.filter(
          (r) =>
            !r.managed &&
            r.name !== '@everyone' &&
            String(r.id) !== String(guildMeta?.guildId || '') &&
            typeof r.position === 'number' &&
            r.position >= botTopPosition
        )
      : [];

  const rolesAboveBotCount =
    typeof pre.roles_above_bot_count === 'number'
      ? pre.roles_above_bot_count
      : rolesAboveBotFromMeta.length;

  const rolesAboveBotSample = Array.isArray(pre.roles_above_bot_sample)
    ? pre.roles_above_bot_sample.map((entry) =>
        typeof entry === 'string' ? entry : entry?.name || String(entry?.id || '')
      ).filter(Boolean)
    : rolesAboveBotFromMeta.slice(0, 5).map((r) => r.name);

  const botCeilingCompressed = Boolean(
    pre.bot_ceiling_compressed ?? guildMeta?.botCeilingCompressed ?? (botTopPosition !== null && botTopPosition <= 1)
  );

  const totalMembers =
    typeof pre.total_members === 'number'
      ? pre.total_members
      : typeof guildMeta?.memberCount === 'number'
        ? guildMeta.memberCount
        : 0;

  const humanMembers =
    typeof pre.human_members === 'number' ? pre.human_members : totalMembers;

  const guildSizeClass =
    pre.guild_size_class ||
    (humanMembers >= 500 ? 'established' : humanMembers >= 50 ? 'growing' : 'new');

  const recommendedMode =
    discovery?.onboarding_mode === 'new_server' || discovery?.onboarding_mode === 'existing_server'
      ? discovery.onboarding_mode
      : humanMembers >= 25 || (guildMeta?.channels?.length || 0) >= 10
        ? 'existing_server'
        : 'new_server';

  return {
    guildSizeClass,
    totalMembers,
    humanMembers,
    cachedMembers: typeof pre.cached_members === 'number' ? pre.cached_members : humanMembers,
    staffMembers: typeof pre.staff_members === 'number' ? pre.staff_members : 0,
    hasCommunity: Boolean(pre.has_community ?? guildMeta?.hasCommunity),
    hasNewsFeature: Boolean(pre.has_news_feature ?? guildMeta?.hasNewsFeature),
    botTopPosition,
    botTopRoleId,
    botTopRoleName: botTopRole?.name || guildMeta?.botDisplayName || 'the bot role',
    botCeilingCompressed,
    rolesAboveBotCount,
    rolesAboveBotSample,
    permissionChecks,
    extraMissingPermissions,
    missingPermissions,
    reinviteUrl: pre.reinvite_url || null,
    recommendedMode,
  };
}

const DEFAULT_MODULE_SPECS = [
  {
    id: 'ask_mod',
    name: 'Ask a Mod',
    description: 'Private help threads between members and moderators.',
    path: '/ask-a-mod?tab=settings',
  },
  {
    id: 'suggestions',
    name: 'Suggestion Box',
    description: 'Moderated community idea submissions and voting board.',
    path: '/suggestions?tab=settings',
  },
  {
    id: 'qa',
    name: 'Community Q&A',
    description: 'Forum-backed questions, helper pings, and curated answers.',
    path: '/qa?tab=settings',
  },
  {
    id: 'donations',
    name: 'Supporters & Donations',
    description: 'Givebutter supporter verification and automatic supporter roles.',
    path: '/donations?tab=settings',
  },
  {
    id: 'welcome_extras',
    name: 'Self-Roles, Census & Check-Ins',
    description: 'Interactive role picker, member census, and quiet-newcomer check-ins.',
    path: '/welcome-wagon',
  },
  {
    id: 'goose',
    name: 'Goose Events',
    description: 'Optional community chaos spawns and the weekly Gazette.',
    path: '/goose?tab=settings',
  },
  {
    id: 'announcements',
    name: 'Birthdays & Announcements',
    description: 'Scheduled announcements and daily birthday celebrations.',
    path: '/announcements',
  },
  {
    id: 'xp_rewards',
    name: 'XP Exclusions & Level Rewards',
    description: 'XP exclusions, role multipliers, and milestone role rewards.',
    path: '/community?tab=xp-settings',
  },
];

const MODULE_PATH_BY_ID = Object.fromEntries(DEFAULT_MODULE_SPECS.map((m) => [m.id, m.path]));

const CORE_WIZARD_MODULE_KEYS = new Set([
  'approval',
  'welcome_wagon',
  'moderation',
  'sam',
  'tomato',
]);

const MODULE_SPEC_ALIASES = {
  xp: 'xp_rewards',
  birthdays: 'announcements',
};

/**
 * Normalize optional module readiness cards returned by `discovery.modules`,
 * filtering out core wizard steps already configured in Steps 1-5 and falling
 * back cleanly to the standard 8 modules when discovery is unavailable.
 */
export function normalizeModules(discovery, guildId, activeGuild = null) {
  const donationsAllowed = !activeGuild || activeGuild.share_givebutter_supporters !== false;
  const rawList = Array.isArray(discovery?.modules) ? discovery.modules : [];

  if (rawList.length === 0) {
    return DEFAULT_MODULE_SPECS.filter((m) => donationsAllowed || m.id !== 'donations').map((m) => ({
      ...m,
      status: 'optional',
      enabled: false,
      missingSummary: 'Configure in module settings when ready.',
      href: guildPath(guildId, m.path),
    }));
  }

  return rawList
    .filter((item) => {
      if (!item) return false;
      const key = String(item.id || item.key || '');
      if (CORE_WIZARD_MODULE_KEYS.has(key)) return false;
      if (!donationsAllowed && key === 'donations') return false;
      return true;
    })
    .map((item) => {
      const id = String(item.id || item.key || 'module');
      const canonicalId = MODULE_SPEC_ALIASES[id] || id;
      const spec = DEFAULT_MODULE_SPECS.find((s) => s.id === canonicalId);
      const rawStatus = String(item.status || '').toLowerCase();
      const usesIssues =
        !Array.isArray(item.missing_fields) &&
        !Array.isArray(item.missing) &&
        Array.isArray(item.issues);
      const missingList = Array.isArray(item.missing_fields)
        ? item.missing_fields.filter(Boolean)
        : Array.isArray(item.missing)
          ? item.missing.filter(Boolean)
          : Array.isArray(item.issues)
            ? item.issues.filter(Boolean)
            : [];
      const enabled = Boolean(item.enabled);
      const hasExplicitReady = typeof item.ready === 'boolean';
      const configured = Boolean(
        item.configured ?? (rawStatus === 'configured' || rawStatus === 'ready')
      );

      let status = 'off';
      if (rawStatus === 'configured' || rawStatus === 'ready') {
        status = 'configured';
      } else if (rawStatus === 'needs_setup' || rawStatus === 'attention') {
        status = 'needs_setup';
      } else if (rawStatus === 'off' || rawStatus === 'disabled') {
        status = 'off';
      } else if (enabled && (missingList.length > 0 || (hasExplicitReady && !item.ready))) {
        status = 'needs_setup';
      } else if (enabled) {
        status = 'configured';
      } else if (!hasExplicitReady && configured) {
        status = 'configured';
      }

      const rawPath = item.path || item.route || spec?.path || MODULE_PATH_BY_ID[canonicalId] || '';
      const href = rawPath.startsWith('/g/') ? rawPath : guildPath(guildId, rawPath);

      return {
        id,
        name: item.name || item.label || spec?.name || id,
        description: item.description || item.summary || spec?.description || '',
        status,
        enabled,
        missingFields: missingList,
        missingSummary:
          item.missing_summary ||
          (missingList.length > 0
            ? usesIssues
              ? missingList.join(' · ')
              : `Needs: ${missingList.join(', ')}`
            : status === 'needs_setup'
              ? 'Needs configuration in module settings.'
              : status === 'configured'
                ? 'Channel and role mappings are ready.'
                : 'Optional module (currently off).'),
        href,
      };
    });
}
