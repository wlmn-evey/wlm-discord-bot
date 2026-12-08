import {
  DISCORD_PERMS,
  TEXT_OVERWRITE_PERMS,
  VOICE_OVERWRITE_PERMS,
  compareRolesDesc,
  parseBitfield,
} from './permissionDefs.js';

const ALL_DEFINED_DISCORD_PERMS_MASK = Object.values(DISCORD_PERMS).reduce(
  (acc, bit) => acc | bit,
  0n
);

/**
 * Exact permissions retained by Discord during an active Timeout (Communication Disabled)
 * for non-Owner / non-Administrator members (matches Rust `TIMEOUT_RETAINED_PERMISSIONS`).
 */
export const TIMEOUT_RETAINED_MASK =
  DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.READ_MESSAGE_HISTORY;

/**
 * Permissions stripped by an active Discord Timeout (Communication Disabled)
 * for non-Owner / non-Administrator members (matches Rust `timeout_stripped_permissions()`).
 */
export const TIMEOUT_STRIPPED_MASK = ALL_DEFINED_DISCORD_PERMS_MASK & ~TIMEOUT_RETAINED_MASK;

/**
 * Permissions that implicitly require `SEND_MESSAGES` in Discord
 * (matches Rust `SEND_MESSAGES_DEPENDENT_PERMISSIONS`).
 */
export const SEND_MESSAGES_PREREQ_KEYS = Object.freeze([
  'ATTACH_FILES',
  'EMBED_LINKS',
  'MENTION_EVERYONE',
  'SEND_TTS_MESSAGES',
  'SEND_VOICE_MESSAGES',
  'SEND_POLLS',
]);

/**
 * Voice/stage permissions that implicitly require `CONNECT` in Discord
 * (matches Rust `CONNECT_DEPENDENT_PERMISSIONS`).
 */
export const CONNECT_PREREQ_KEYS = Object.freeze([
  'SPEAK',
  'STREAM',
  'USE_VAD',
  'PRIORITY_SPEAKER',
  'USE_SOUNDBOARD',
  'USE_EXTERNAL_SOUNDS',
  'USE_EMBEDDED_ACTIVITIES',
  'MUTE_MEMBERS',
  'DEAFEN_MEMBERS',
  'MOVE_MEMBERS',
  'REQUEST_TO_SPEAK',
  'SET_VOICE_CHANNEL_STATUS',
]);

/**
 * Pure Discord multi-role + per-member permission cascade engine (mirrors backend Rust logic).
 *
 * Discord evaluation order for a member holding `@everyone` + `selectedRoleIds` in `channel`:
 *   1. Base Server Permissions = `@everyone` base OR union of all selected roles' base permissions.
 *      (If Server Owner or `ADMINISTRATOR` is present, ALL channel overwrites & timeouts are bypassed.)
 *   2. `@everyone` Channel Overwrite: apply deny first, then allow.
 *   3. Selected Roles Channel Denies: apply union of all selected roles' channel denies.
 *   4. Selected Roles Channel Allows: apply union of all selected roles' channel allows.
 *      (Peer-role Allow ALWAYS overrides peer-role Deny, regardless of role hierarchy!)
 *   5. Direct Per-Member Channel Overwrite (optional): apply member deny, then member allow.
 *      (Overrides all role overwrites for that specific user!)
 *   6. Active Timeout & Implicit Prerequisites: timeout strips interactive permissions; missing
 *      `VIEW_CHANNEL` blocks everything; missing `SEND_MESSAGES` blocks media/embeds;
 *      missing `CONNECT` (voice) blocks `SPEAK`/`STREAM`.
 */
export function evaluateChannelCascade({
  channel,
  roles,
  selectedRoleIds = [],
  draftOverwrite = null,
  memberOverwrite = null,
  isGuildOwner = false,
  isTimedOut = false,
  botTopPosition = null,
  botTopRoleId = null,
  botCanManageRoles = true,
}) {
  const everyoneRole = roles.find((r) => r.is_everyone) || null;
  const roleById = new Map(roles.map((r) => [r.id, r]));
  const selectedSet = new Set(
    selectedRoleIds.filter((id) => id && id !== everyoneRole?.id && roleById.has(id))
  );
  // Sort selected roles highest rank -> lowest rank (matches Discord position + snowflake tie-breaker)
  const selectedRoles = Array.from(selectedSet)
    .map((id) => roleById.get(id))
    .filter(Boolean)
    .sort(compareRolesDesc);

  const isStage = channel?.kind === 'stage';
  const isVoiceLike = channel?.kind === 'voice' || isStage;
  const permList = isVoiceLike ? VOICE_OVERWRITE_PERMS : TEXT_OVERWRITE_PERMS;

  const getOverwrite = (roleId) => {
    if (draftOverwrite && draftOverwrite.roleId === roleId) {
      const a =
        typeof draftOverwrite.allowBits === 'bigint'
          ? draftOverwrite.allowBits
          : parseBitfield(draftOverwrite.allowBits);
      const d =
        typeof draftOverwrite.denyBits === 'bigint'
          ? draftOverwrite.denyBits
          : parseBitfield(draftOverwrite.denyBits);
      return { allow: a, deny: d, hasOverwrite: a !== 0n || d !== 0n };
    }
    const cell = channel?.access?.[roleId];
    const a = parseBitfield(cell?.overwrite_allow);
    const d = parseBitfield(cell?.overwrite_deny);
    return { allow: a, deny: d, hasOverwrite: a !== 0n || d !== 0n };
  };

  // Stage 1: Base server permissions (union across @everyone + all selected roles)
  const everyoneBase = parseBitfield(everyoneRole?.permissions);
  let baseBits = everyoneBase;
  const adminRoles = [];
  if ((everyoneBase & DISCORD_PERMS.ADMINISTRATOR) !== 0n && everyoneRole) {
    adminRoles.push(everyoneRole);
  }
  for (const r of selectedRoles) {
    const rBits = parseBitfield(r.permissions);
    baseBits |= rBits;
    if ((rBits & DISCORD_PERMS.ADMINISTRATOR) !== 0n) {
      adminRoles.push(r);
    }
  }
  const adminBypass = Boolean(isGuildOwner || adminRoles.length > 0);

  const baseSourcesByKey = {};
  for (const perm of permList) {
    const sources = [];
    if (everyoneRole && (everyoneBase & perm.bit) !== 0n) {
      sources.push(everyoneRole);
    }
    for (const r of selectedRoles) {
      if ((parseBitfield(r.permissions) & perm.bit) !== 0n) {
        sources.push(r);
      }
    }
    baseSourcesByKey[perm.key] = sources;
  }

  // Stage 2: @everyone channel overwrite
  const evOw = everyoneRole
    ? getOverwrite(everyoneRole.id)
    : { allow: 0n, deny: 0n, hasOverwrite: false };
  const isPrivateChannel =
    (evOw.deny & DISCORD_PERMS.VIEW_CHANNEL) !== 0n ||
    ((everyoneBase & DISCORD_PERMS.VIEW_CHANNEL) === 0n &&
      (evOw.allow & DISCORD_PERMS.VIEW_CHANNEL) === 0n);
  const afterEveryoneBits = adminBypass ? baseBits : (baseBits & ~evOw.deny) | evOw.allow;

  // Stage 3 & 4: Combined selected-role channel denies, then combined selected-role channel allows
  let combinedRoleDeny = 0n;
  let combinedRoleAllow = 0n;
  const denySourcesByKey = {};
  const allowSourcesByKey = {};
  for (const perm of permList) {
    denySourcesByKey[perm.key] = [];
    allowSourcesByKey[perm.key] = [];
  }

  for (const r of selectedRoles) {
    const ow = getOverwrite(r.id);
    combinedRoleDeny |= ow.deny;
    combinedRoleAllow |= ow.allow;
    for (const perm of permList) {
      if ((ow.deny & perm.bit) !== 0n) denySourcesByKey[perm.key].push(r);
      if ((ow.allow & perm.bit) !== 0n) allowSourcesByKey[perm.key].push(r);
    }
  }

  const afterRoleDeniesBits = adminBypass
    ? afterEveryoneBits
    : afterEveryoneBits & ~combinedRoleDeny;
  const afterRoleAllowsBits = adminBypass
    ? afterEveryoneBits
    : afterRoleDeniesBits | combinedRoleAllow;

  // Stage 5: Direct per-member channel overwrite (when inspecting a specific user)
  const memAllow = memberOverwrite
    ? typeof memberOverwrite.allowBits === 'bigint'
      ? memberOverwrite.allowBits
      : parseBitfield(memberOverwrite.allow ?? memberOverwrite.allowBits)
    : 0n;
  const memDeny = memberOverwrite
    ? typeof memberOverwrite.denyBits === 'bigint'
      ? memberOverwrite.denyBits
      : parseBitfield(memberOverwrite.deny ?? memberOverwrite.denyBits)
    : 0n;
  const hasMemberOverwrite = memAllow !== 0n || memDeny !== 0n;

  const afterMemberBits = adminBypass
    ? afterRoleAllowsBits
    : (afterRoleAllowsBits & ~memDeny) | memAllow;

  // Stage 6a: Active Discord Timeout enforces Discord's exact allowlist
  // (`VIEW_CHANNEL | READ_MESSAGE_HISTORY`) for non-Owner / non-Admin members.
  let afterTimeoutBits = afterMemberBits;
  const timeoutBlockedByKey = {};
  let timeoutApplied = false;
  if (!adminBypass && isTimedOut) {
    const retainedBits = afterMemberBits & TIMEOUT_RETAINED_MASK;
    if (afterMemberBits !== retainedBits) {
      timeoutApplied = true;
    }
    for (const perm of permList) {
      if ((TIMEOUT_RETAINED_MASK & perm.bit) === 0n && (afterMemberBits & perm.bit) !== 0n) {
        timeoutBlockedByKey[perm.key] = true;
      }
    }
    afterTimeoutBits = retainedBits;
  }

  // Stage 6b: Implicit Discord prerequisites
  const rawCanView = adminBypass || (afterTimeoutBits & DISCORD_PERMS.VIEW_CHANNEL) !== 0n;
  const rawCanSend = adminBypass || (afterTimeoutBits & DISCORD_PERMS.SEND_MESSAGES) !== 0n;
  const rawCanConnect = adminBypass || (afterTimeoutBits & DISCORD_PERMS.CONNECT) !== 0n;

  const blockedByPrereq = {};
  let effectiveBits = afterTimeoutBits;

  if (!adminBypass) {
    if (!rawCanView) {
      for (const perm of permList) {
        if (perm.key !== 'VIEW_CHANNEL' && (afterTimeoutBits & perm.bit) !== 0n) {
          blockedByPrereq[perm.key] = {
            missingKey: 'VIEW_CHANNEL',
            missingLabel: 'View Channel',
            reason: 'Nullified because View Channel is OFF.',
          };
        }
      }
      effectiveBits = 0n;
    } else {
      if (!rawCanSend) {
        for (const depKey of SEND_MESSAGES_PREREQ_KEYS) {
          const bit = DISCORD_PERMS[depKey];
          if (bit && (afterTimeoutBits & bit) !== 0n) {
            blockedByPrereq[depKey] = {
              missingKey: 'SEND_MESSAGES',
              missingLabel: 'Send Messages',
              reason: 'Blocked because Send Messages is OFF.',
            };
            effectiveBits &= ~bit;
          }
        }
      }
      if (isVoiceLike && !rawCanConnect) {
        for (const depKey of CONNECT_PREREQ_KEYS) {
          const bit = DISCORD_PERMS[depKey];
          if (bit && (afterTimeoutBits & bit) !== 0n) {
            blockedByPrereq[depKey] = {
              missingKey: 'CONNECT',
              missingLabel: 'Connect',
              reason: 'Blocked because Connect is OFF.',
            };
            effectiveBits &= ~bit;
          }
        }
      }
    }
  }

  // Build per-permission trace across all stages
  const overriddenByKey = {};
  const perPermTrace = permList.map((perm) => {
    const baseOn = (baseBits & perm.bit) !== 0n;
    const evAllow = (evOw.allow & perm.bit) !== 0n;
    const evDeny = (evOw.deny & perm.bit) !== 0n;
    const afterEvOn = adminBypass ? true : (afterEveryoneBits & perm.bit) !== 0n;

    const denyRoles = denySourcesByKey[perm.key];
    const allowRoles = allowSourcesByKey[perm.key];
    const afterDenyOn = adminBypass ? true : (afterRoleDeniesBits & perm.bit) !== 0n;
    const afterAllowOn = adminBypass ? true : (afterRoleAllowsBits & perm.bit) !== 0n;

    const memPermAllow = (memAllow & perm.bit) !== 0n;
    const memPermDeny = (memDeny & perm.bit) !== 0n;
    const afterMemberOn = adminBypass ? true : (afterMemberBits & perm.bit) !== 0n;

    const overriddenDeny = !adminBypass && denyRoles.length > 0 && allowRoles.length > 0;
    if (overriddenDeny) {
      overriddenByKey[perm.key] = { perm, denyRoles, allowRoles };
    }

    const blockedByTimeout = Boolean(timeoutBlockedByKey[perm.key]);
    const prereqBlock = blockedByPrereq[perm.key] || null;
    const finalGranted = adminBypass ? true : (effectiveBits & perm.bit) !== 0n;

    let decidingFactor;
    if (isGuildOwner) {
      decidingFactor = 'Server Owner bypass (always granted)';
    } else if (adminBypass) {
      decidingFactor = `Administrator bypass (@${adminRoles[0].name})`;
    } else if (blockedByTimeout) {
      decidingFactor = 'Stripped by active Discord Timeout';
    } else if (prereqBlock) {
      decidingFactor = `Blocked by missing ${prereqBlock.missingLabel}`;
    } else if (memPermAllow) {
      decidingFactor = 'Explicit Allow in direct per-member overwrite (Stage 5)';
    } else if (memPermDeny) {
      decidingFactor = 'Explicit Deny in direct per-member overwrite (Stage 5)';
    } else if (overriddenDeny) {
      decidingFactor = `Allow (@${allowRoles[0].name}) overrode Deny (@${denyRoles[0].name})`;
    } else if (allowRoles.length > 0) {
      decidingFactor = `Explicit Allow on @${allowRoles[0].name}`;
    } else if (denyRoles.length > 0) {
      decidingFactor = `Explicit Deny on @${denyRoles[0].name}`;
    } else if (evAllow) {
      decidingFactor = 'Explicit Allow on @everyone';
    } else if (evDeny) {
      decidingFactor = 'Explicit Deny on @everyone';
    } else if (baseOn) {
      const src = baseSourcesByKey[perm.key][0];
      decidingFactor = src
        ? `Inherited from ${src.is_everyone ? '@everyone' : `@${src.name}`} base perms`
        : 'Inherited from base perms';
    } else {
      decidingFactor = 'Not granted by any role or overwrite';
    }

    return {
      ...perm,
      baseOn,
      baseSources: baseSourcesByKey[perm.key],
      evAllow,
      evDeny,
      afterEvOn,
      denyRoles,
      allowRoles,
      afterDenyOn,
      afterAllowOn,
      memPermAllow,
      memPermDeny,
      afterMemberOn,
      overriddenDeny,
      blockedByTimeout,
      prereqBlock,
      finalGranted,
      decidingFactor,
    };
  });

  // Compute summary access level
  const canView = adminBypass || (effectiveBits & DISCORD_PERMS.VIEW_CHANNEL) !== 0n;
  const canSend = adminBypass || (canView && (effectiveBits & DISCORD_PERMS.SEND_MESSAGES) !== 0n);
  const canReadHistory =
    adminBypass || (canView && (effectiveBits & DISCORD_PERMS.READ_MESSAGE_HISTORY) !== 0n);
  const canReact = adminBypass || (canView && (effectiveBits & DISCORD_PERMS.ADD_REACTIONS) !== 0n);
  const canConnect = adminBypass || (canView && (effectiveBits & DISCORD_PERMS.CONNECT) !== 0n);
  const canSpeak = adminBypass || (canConnect && (effectiveBits & DISCORD_PERMS.SPEAK) !== 0n);
  const canRequestToSpeak =
    adminBypass || (canConnect && (effectiveBits & DISCORD_PERMS.REQUEST_TO_SPEAK) !== 0n);

  let level = 'none';
  if (isGuildOwner) {
    level = 'owner';
  } else if (adminBypass) {
    level = 'admin';
  } else if (canView) {
    if (timeoutApplied) {
      level = 'timed_out';
    } else if (isStage) {
      level = canConnect && (canSpeak || canRequestToSpeak) ? 'read_write' : 'read_only';
    } else if (isVoiceLike) {
      level = canConnect && canSpeak ? 'read_write' : 'read_only';
    } else {
      level = canSend ? 'read_write' : 'read_only';
    }
  }

  // Build mix-specific diagnostic issues with actionable fixes
  const mixIssues = [];

  if (adminBypass && (combinedRoleDeny !== 0n || evOw.deny !== 0n || memDeny !== 0n)) {
    const deniedLabels = perPermTrace
      .filter((t) => t.denyRoles.length > 0 || t.evDeny || t.memPermDeny)
      .map((t) => t.label);
    const who = isGuildOwner ? 'Server Owner status' : `Administrator on @${adminRoles[0].name}`;
    mixIssues.push({
      id: 'mix:admin_bypass',
      severity: 'warning',
      title: `${who} bypasses channel denies`,
      summary: `Channel deny rules (${deniedLabels.slice(0, 4).join(', ') || 'explicit denies'}) have zero effect here because ${who} grants full bypass.`,
      fixes: [
        {
          label: isGuildOwner
            ? 'Server Owners cannot be restricted by channel overwrites'
            : `Remove @${adminRoles[0].name} from non-admin members`,
          detail:
            'In Discord, Server Owners and roles with Administrator always ignore channel overwrites.',
          action_kind: 'discord_manual',
        },
      ],
    });
  }

  if (!adminBypass && timeoutApplied) {
    mixIssues.push({
      id: 'mix:timeout',
      severity: 'error',
      title: 'Active Discord Timeout blocks chat & voice in this channel',
      summary:
        'Even though roles/overwrites allow interaction here, Discord strips all permissions except View Channel and Read Message History while a timeout is active.',
      fixes: [
        {
          label: 'Remove timeout in Staff Dossier',
          detail: 'Clear the member’s timeout if they should regain chat/voice access immediately.',
          action_kind: 'open_dossier',
        },
      ],
    });
  }

  for (const { perm, denyRoles, allowRoles } of Object.values(overriddenByKey)) {
    const allowRole = allowRoles[0];
    const denyRole = denyRoles[0];
    const ow = getOverwrite(allowRole.id);
    const fixedAllow = ow.allow & ~perm.bit;
    const posNote =
      denyRole.position > allowRole.position
        ? ` Even though @${denyRole.name} (#${denyRole.position}) is ranked above @${allowRole.name} (#${allowRole.position}), Allow still wins!`
        : '';
    mixIssues.push({
      id: `mix:clash:${perm.key}:${denyRole.id}:${allowRole.id}`,
      severity: 'error',
      title: `${perm.label}: @${allowRole.name} Allow overrides @${denyRole.name} Deny`,
      summary: `Discord applies all role Denies at Stage 3, then all role Allows at Stage 4 — so @${allowRole.name}'s explicit Allow cancels out @${denyRole.name}'s Deny.${posNote}`,
      permKey: perm.key,
      fixes: [
        {
          label: `Set ${perm.label} to Inherit on @${allowRole.name}`,
          detail: `Clearing the explicit Allow on @${allowRole.name} lets @${denyRole.name}'s Deny take effect for members holding both roles.`,
          action_kind: 'open_overwrite',
          channel_id: channel?.id,
          role_id: allowRole.id,
          suggested_allow: fixedAllow.toString(),
          suggested_deny: ow.deny.toString(),
        },
      ],
    });
  }

  for (const item of perPermTrace) {
    if (!item.prereqBlock) continue;
    if (item.allowRoles.length === 0 && !item.evAllow && !item.memPermAllow) continue;

    const missingKey = item.prereqBlock.missingKey;
    const missingLabel = item.prereqBlock.missingLabel;
    const missingBit = DISCORD_PERMS[missingKey];

    // Prefer a specific non-@everyone role that explicitly allowed this permission.
    if (item.allowRoles.length > 0) {
      const targetRole = item.allowRoles[0];
      const ow = getOverwrite(targetRole.id);
      const fixAllow = ow.allow | missingBit;
      const fixDeny = ow.deny & ~missingBit;
      const roleLabel = `@${targetRole.name}`;
      mixIssues.push({
        id: `mix:prereq:${item.key}:${targetRole.id}`,
        severity: 'warning',
        title: `${item.label} is explicitly allowed, but blocked by missing ${missingLabel}`,
        summary: `${roleLabel} explicitly allows ${item.label} in #${channel?.name}, but ${missingLabel} is OFF — so ${item.label} cannot take effect.`,
        permKey: item.key,
        fixes: [
          {
            label: `Allow ${missingLabel} on ${roleLabel}`,
            detail: `Turn ${missingLabel} to Allow on ${roleLabel} so ${item.label} works as expected.`,
            action_kind: 'open_overwrite',
            channel_id: channel?.id,
            role_id: targetRole.id,
            suggested_allow: fixAllow.toString(),
            suggested_deny: fixDeny.toString(),
          },
        ],
      });
      continue;
    }

    // Never fall back to @everyone when a direct per-member overwrite is the source!
    if (item.memPermAllow) {
      const privateNote =
        missingKey === 'VIEW_CHANNEL' && isPrivateChannel
          ? ` #${channel?.name} is a private channel, so do not allow View Channel on @everyone.`
          : '';
      mixIssues.push({
        id: `mix:prereq:${item.key}:member`,
        severity: 'warning',
        privateChannelWarning: missingKey === 'VIEW_CHANNEL' && isPrivateChannel,
        title: `${item.label} is allowed on a direct member overwrite, but blocked by missing ${missingLabel}`,
        summary: `A direct per-member overwrite explicitly allows ${item.label} in #${channel?.name}, but ${missingLabel} is OFF — so ${item.label} cannot take effect.${privateNote}`,
        permKey: item.key,
        fixes: [
          {
            label: 'Edit direct per-member overwrite in Discord',
            detail: `In Discord Channel Settings → Permissions, edit this member's direct overwrite (or grant ${missingLabel} to a dedicated role) instead of changing @everyone.`,
            action_kind: 'discord_manual',
            private_channel_guard: missingKey === 'VIEW_CHANNEL' && isPrivateChannel,
          },
        ],
      });
      continue;
    }

    // Only consider @everyone when @everyone itself explicitly allowed this permission.
    if (!item.evAllow || !everyoneRole) continue;

    // Private-channel guard: NEVER offer a 1-click @everyone Allow VIEW_CHANNEL fix on a private channel!
    if (missingKey === 'VIEW_CHANNEL' && isPrivateChannel) {
      mixIssues.push({
        id: `mix:prereq:${item.key}:everyone_private_guard`,
        severity: 'warning',
        privateChannelWarning: true,
        title: `Private channel guard: ${item.label} on @everyone is blocked because View Channel is OFF`,
        summary: `#${channel?.name} is a private channel where @everyone does not have View Channel. Allowing View Channel on @everyone would expose this private channel to the entire server, so 1-click @everyone fixes are disabled.`,
        permKey: item.key,
        fixes: [
          {
            label: 'Grant View Channel to a specific role (do not expose @everyone)',
            detail: `To keep #${channel?.name} private, grant View Channel to a dedicated role or remove the unused ${item.label} Allow from @everyone in Discord.`,
            action_kind: 'discord_manual',
            private_channel_guard: true,
          },
        ],
      });
      continue;
    }

    const ow = getOverwrite(everyoneRole.id);
    const fixAllow = ow.allow | missingBit;
    const fixDeny = ow.deny & ~missingBit;
    mixIssues.push({
      id: `mix:prereq:${item.key}:${everyoneRole.id}`,
      severity: 'warning',
      title: `${item.label} is explicitly allowed, but blocked by missing ${missingLabel}`,
      summary: `@everyone explicitly allows ${item.label} in #${channel?.name}, but ${missingLabel} is OFF — so ${item.label} cannot take effect.`,
      permKey: item.key,
      fixes: [
        {
          label: `Allow ${missingLabel} on @everyone`,
          detail: `Turn ${missingLabel} to Allow on @everyone so ${item.label} works as expected.`,
          action_kind: 'open_overwrite',
          channel_id: channel?.id,
          role_id: everyoneRole.id,
          suggested_allow: fixAllow.toString(),
          suggested_deny: fixDeny.toString(),
        },
      ],
    });
  }

  // Hierarchy & Color Cascade for this role mix
  const coloredRoles = selectedRoles.filter((r) => Number(r.color) !== 0);
  const colorWinner = coloredRoles[0] || null;
  const shadowedColoredRoles = coloredRoles.slice(1);
  const hoistWinner = selectedRoles.find((r) => r.hoist) || null;
  const topRole = selectedRoles[0] || everyoneRole;
  const unmanageableRoles =
    botTopPosition != null
      ? selectedRoles.filter((r) => {
          if (!botCanManageRoles) return true;
          if (r.position !== botTopPosition) return r.position > botTopPosition;
          if (!botTopRoleId) return true;
          try {
            // Discord tie-breaks equal positions by giving higher precedence to the smaller snowflake ID
            return BigInt(r.id) <= BigInt(botTopRoleId);
          } catch {
            return true;
          }
        })
      : [...selectedRoles];

  return {
    channel,
    everyoneRole,
    selectedRoles,
    isVoiceLike,
    isPrivateChannel,
    isGuildOwner,
    isTimedOut,
    timeoutApplied,
    adminRoles,
    adminBypass,
    stages: {
      base: {
        bits: baseBits,
        activeCount: perPermTrace.filter((t) => t.baseOn).length,
      },
      everyoneOverwrite: {
        hasOverwrite: evOw.hasOverwrite,
        allowBits: evOw.allow,
        denyBits: evOw.deny,
        afterBits: afterEveryoneBits,
        added: perPermTrace.filter((t) => !t.baseOn && t.evAllow),
        removed: perPermTrace.filter((t) => t.baseOn && t.evDeny),
      },
      roleDenies: {
        denyBits: combinedRoleDeny,
        afterBits: afterRoleDeniesBits,
        deniedItems: perPermTrace.filter((t) => t.denyRoles.length > 0),
      },
      roleAllows: {
        allowBits: combinedRoleAllow,
        afterBits: afterRoleAllowsBits,
        allowedItems: perPermTrace.filter((t) => t.allowRoles.length > 0),
        overriddenCount: Object.keys(overriddenByKey).length,
      },
      memberOverwrite: {
        hasOverwrite: hasMemberOverwrite,
        allowBits: memAllow,
        denyBits: memDeny,
        afterBits: afterMemberBits,
        allowedItems: perPermTrace.filter((t) => t.memPermAllow),
        deniedItems: perPermTrace.filter((t) => t.memPermDeny),
      },
      prerequisites: {
        effectiveBits,
        blockedItems: perPermTrace.filter((t) => Boolean(t.prereqBlock)),
        timeoutBlockedItems: perPermTrace.filter((t) => t.blockedByTimeout),
        memberOverwriteCount: channel?.member_overwrite_count || 0,
      },
    },
    perPermTrace,
    summary: {
      level,
      canView,
      canSend,
      canReadHistory,
      canReact,
      canConnect,
      canSpeak,
      canRequestToSpeak,
    },
    mixIssues,
    hierarchyCascade: {
      orderedRoles: selectedRoles,
      topRole,
      colorWinner,
      shadowedColoredRoles,
      hoistWinner,
      unmanageableRoles,
    },
  };
}

/**
 * Compare a cascade result against an admin's desired outcome for this mix/user in this channel,
 * returning PASS or MISMATCH plus exact root-cause diagnosis and concrete fix steps.
 */
export function evaluateDesiredOutcome(cascade, desiredGoal) {
  if (!desiredGoal || desiredGoal === 'none' || !cascade?.channel) return null;

  const {
    summary,
    adminBypass,
    isGuildOwner,
    timeoutApplied,
    adminRoles,
    selectedRoles,
    everyoneRole,
    channel,
    isVoiceLike,
    perPermTrace,
  } = cascade;

  const actualLevel = summary.level;
  const matches =
    (desiredGoal === 'hidden' && actualLevel === 'none') ||
    (desiredGoal === 'read_only' && (actualLevel === 'read_only' || actualLevel === 'timed_out')) ||
    (desiredGoal === 'read_write' &&
      (actualLevel === 'read_write' || actualLevel === 'admin' || actualLevel === 'owner'));

  const goalLabel =
    desiredGoal === 'hidden'
      ? 'Hidden (No Access)'
      : desiredGoal === 'read_only'
      ? isVoiceLike
        ? 'View / Listen-Only'
        : 'Read-Only'
      : isVoiceLike
      ? 'Full Voice (Connect + Speak)'
      : 'Chat (View + Send Messages)';

  if (matches) {
    return {
      matches: true,
      headline: `Matches goal: ${goalLabel}`,
      diagnosis: 'This permission setup produces the exact access level you want in this channel.',
      fixes: [],
    };
  }

  if (adminBypass) {
    const who = isGuildOwner
      ? 'This user is the Server Owner'
      : `@${adminRoles[0].name} has server-wide Administrator`;
    return {
      matches: false,
      headline: `Goal "${goalLabel}" cannot be enforced — ${isGuildOwner ? 'Server Owner' : 'Administrator'} bypass active`,
      diagnosis: `${who}, which overrides every channel deny rule in Discord.`,
      fixes: [
        {
          label: isGuildOwner
            ? 'Server Owners always have full access'
            : `Remove Administrator from @${adminRoles[0].name} (or remove role from user)`,
          detail:
            'To restrict channel access, the user cannot be the Server Owner or hold an Administrator role.',
          action_kind: 'discord_manual',
        },
      ],
    };
  }

  if (desiredGoal === 'read_write' && timeoutApplied) {
    return {
      matches: false,
      headline: `Mismatch: Expected ${goalLabel}, but user is currently Timed Out`,
      diagnosis:
        'Their roles allow chat/voice in this channel, but an active Discord Timeout strips interactive permissions.',
      fixes: [
        {
          label: 'Remove timeout in Staff Dossier',
          detail: 'Open this member’s Staff Dossier to remove their active timeout.',
          action_kind: 'open_dossier',
        },
      ],
    };
  }

  const getOw = (roleId) => {
    const cell = channel?.access?.[roleId];
    return {
      allow: parseBitfield(cell?.overwrite_allow),
      deny: parseBitfield(cell?.overwrite_deny),
    };
  };

  const viewTrace = perPermTrace.find((t) => t.key === 'VIEW_CHANNEL');
  const sendKey = isVoiceLike ? 'SPEAK' : 'SEND_MESSAGES';
  const sendTrace = perPermTrace.find((t) => t.key === sendKey);
  const connectTrace = isVoiceLike ? perPermTrace.find((t) => t.key === 'CONNECT') : null;
  const evOwForGuard = everyoneRole ? getOw(everyoneRole.id) : { allow: 0n, deny: 0n };
  const everyoneBaseForGuard = parseBitfield(everyoneRole?.permissions);
  const isPrivateChannel =
    typeof cascade.isPrivateChannel === 'boolean'
      ? cascade.isPrivateChannel
      : (evOwForGuard.deny & DISCORD_PERMS.VIEW_CHANNEL) !== 0n ||
        ((everyoneBaseForGuard & DISCORD_PERMS.VIEW_CHANNEL) === 0n &&
          (evOwForGuard.allow & DISCORD_PERMS.VIEW_CHANNEL) === 0n);

  const fixes = [];

  if (desiredGoal === 'hidden') {
    if (viewTrace?.memPermAllow) {
      fixes.push({
        label: `Remove direct user Allow on #${channel.name} in Discord`,
        detail:
          'This user has a direct per-member Allow for View Channel in Discord Channel Settings → Permissions, which overrides all role denies.',
        action_kind: 'discord_manual',
      });
    }
    if (viewTrace?.allowRoles?.length > 0) {
      for (const r of viewTrace.allowRoles) {
        const ow = getOw(r.id);
        fixes.push({
          label: `Clear View Channel Allow on @${r.name}`,
          detail: `@${r.name} explicitly ALLOWS View Channel here, overriding any Deny from other roles or @everyone. Change it to Inherit.`,
          action_kind: 'open_overwrite',
          channel_id: channel.id,
          role_id: r.id,
          suggested_allow: (ow.allow & ~DISCORD_PERMS.VIEW_CHANNEL).toString(),
          suggested_deny: ow.deny.toString(),
        });
      }
    }
    const targetRole = selectedRoles[0] || everyoneRole;
    if (targetRole && !viewTrace?.denyRoles?.length && !viewTrace?.memPermAllow) {
      const ow = getOw(targetRole.id);
      const roleName = targetRole.is_everyone ? '@everyone' : `@${targetRole.name}`;
      fixes.push({
        label: `Deny View Channel on ${roleName}`,
        detail: `Set View Channel to Deny (✕) on ${roleName} in #${channel.name} (and make sure no other role in the mix explicitly Allows View Channel).`,
        action_kind: 'open_overwrite',
        channel_id: channel.id,
        role_id: targetRole.id,
        suggested_allow: (ow.allow & ~DISCORD_PERMS.VIEW_CHANNEL).toString(),
        suggested_deny: (ow.deny | DISCORD_PERMS.VIEW_CHANNEL).toString(),
      });
    }
    return {
      matches: false,
      headline: `Mismatch: Expected Hidden, but user can currently see #${channel.name}`,
      diagnosis: viewTrace?.decidingFactor
        ? `View Channel is currently ON because: ${viewTrace.decidingFactor}.`
        : 'View Channel is currently granted.',
      fixes,
    };
  }

  if (desiredGoal === 'read_only') {
    if (!summary.canView) {
      if (viewTrace?.memPermDeny) {
        fixes.push({
          label: `Remove direct per-member Deny on #${channel.name} in Discord`,
          detail:
            'A direct per-member Deny overwrite on this channel is blocking View Channel even if roles allow it.',
          action_kind: 'discord_manual',
        });
      } else {
        const targetRole = selectedRoles[0] || everyoneRole;
        if (targetRole) {
          if (targetRole.is_everyone && isPrivateChannel) {
            fixes.push({
              label: 'Private channel guard: select a specific role instead of @everyone',
              detail: `#${channel.name} is a private channel where @everyone cannot view it. Allowing View Channel on @everyone would expose the channel to the entire server — select or assign a dedicated role and grant View Channel to that role instead.`,
              action_kind: 'discord_manual',
              private_channel_guard: true,
            });
          } else {
            const ow = getOw(targetRole.id);
            const roleName = targetRole.is_everyone ? '@everyone' : `@${targetRole.name}`;
            fixes.push({
              label: `Allow View Channel on ${roleName}`,
              detail: `Set View Channel to Allow (✓) on ${roleName} while keeping ${isVoiceLike ? 'Speak' : 'Send Messages'} denied.`,
              action_kind: 'open_overwrite',
              channel_id: channel.id,
              role_id: targetRole.id,
              suggested_allow: (ow.allow | DISCORD_PERMS.VIEW_CHANNEL).toString(),
              suggested_deny: (ow.deny & ~DISCORD_PERMS.VIEW_CHANNEL).toString(),
            });
          }
        }
      }
      return {
        matches: false,
        headline: `Mismatch: Expected ${goalLabel}, but channel is completely Hidden`,
        diagnosis: viewTrace?.decidingFactor
          ? `View Channel is OFF because: ${viewTrace.decidingFactor}.`
          : 'View Channel is currently denied.',
        fixes,
      };
    }

    const bit = DISCORD_PERMS[sendKey];
    if (sendTrace?.memPermAllow) {
      fixes.push({
        label: `Remove direct user Allow for ${sendTrace.label} in Discord`,
        detail:
          'This user has a direct per-member Allow overwrite on this channel, which overrides role denies.',
        action_kind: 'discord_manual',
      });
    }
    if (sendTrace?.allowRoles?.length > 0) {
      for (const r of sendTrace.allowRoles) {
        const ow = getOw(r.id);
        fixes.push({
          label: `Clear ${sendTrace.label} Allow on @${r.name}`,
          detail: `@${r.name} explicitly ALLOWS ${sendTrace.label}, overriding any Deny on other roles. Change it to Inherit (/).`,
          action_kind: 'open_overwrite',
          channel_id: channel.id,
          role_id: r.id,
          suggested_allow: (ow.allow & ~bit).toString(),
          suggested_deny: ow.deny.toString(),
        });
      }
    }
    const denyTarget = selectedRoles[0] || everyoneRole;
    if (denyTarget && !sendTrace?.denyRoles?.length && !sendTrace?.memPermAllow) {
      const ow = getOw(denyTarget.id);
      const roleName = denyTarget.is_everyone ? '@everyone' : `@${denyTarget.name}`;
      fixes.push({
        label: `Deny ${sendTrace?.label || 'Send Messages'} on ${roleName}`,
        detail: `Set ${sendTrace?.label || 'Send Messages'} to Deny (✕) on ${roleName} in #${channel.name}.`,
        action_kind: 'open_overwrite',
        channel_id: channel.id,
        role_id: denyTarget.id,
        suggested_allow: (ow.allow & ~bit).toString(),
        suggested_deny: (ow.deny | bit).toString(),
      });
    }
    return {
      matches: false,
      headline: `Mismatch: Expected ${goalLabel}, but user currently has full write/speak access`,
      diagnosis: sendTrace?.decidingFactor
        ? `${sendTrace.label} is currently ON because: ${sendTrace.decidingFactor}.`
        : 'Write/speak permission is currently granted.',
      fixes,
    };
  }

  // desiredGoal === 'read_write'
  const missingBits = [];
  if (!summary.canView) {
    missingBits.push({ bit: DISCORD_PERMS.VIEW_CHANNEL, label: 'View Channel', trace: viewTrace });
  }
  if (channel?.kind === 'stage') {
    if (!summary.canConnect) {
      missingBits.push({ bit: DISCORD_PERMS.CONNECT, label: 'Connect', trace: connectTrace });
    }
    if (!summary.canSpeak && !summary.canRequestToSpeak) {
      missingBits.push({ bit: DISCORD_PERMS.SPEAK, label: 'Speak', trace: sendTrace });
    }
  } else if (isVoiceLike) {
    if (!summary.canConnect) {
      missingBits.push({ bit: DISCORD_PERMS.CONNECT, label: 'Connect', trace: connectTrace });
    }
    if (!summary.canSpeak) {
      missingBits.push({ bit: DISCORD_PERMS.SPEAK, label: 'Speak', trace: sendTrace });
    }
  } else if (!summary.canSend) {
    missingBits.push({ bit: DISCORD_PERMS.SEND_MESSAGES, label: 'Send Messages', trace: sendTrace });
  }

  const hasDirectMemDeny = missingBits.some((m) => m.trace?.memPermDeny);
  if (hasDirectMemDeny) {
    fixes.push({
      label: `Remove direct per-member Deny on #${channel.name} in Discord`,
      detail:
        'A direct per-member Deny overwrite on this channel is blocking this user even if their roles allow it.',
      action_kind: 'discord_manual',
    });
  }

  const targetRole = selectedRoles[0] || everyoneRole;
  const wouldGrantEveryoneViewOnPrivate =
    Boolean(targetRole?.is_everyone) &&
    isPrivateChannel &&
    missingBits.some((m) => m.bit === DISCORD_PERMS.VIEW_CHANNEL);

  if (targetRole && missingBits.length > 0 && !hasDirectMemDeny) {
    if (wouldGrantEveryoneViewOnPrivate) {
      fixes.push({
        label: 'Private channel guard: select a specific role instead of @everyone',
        detail: `#${channel.name} is a private channel where @everyone cannot view it. Allowing View Channel on @everyone would expose the channel to the entire server — select or assign a dedicated role and grant ${missingBits.map((m) => m.label).join(' + ')} to that role instead.`,
        action_kind: 'discord_manual',
        private_channel_guard: true,
      });
    } else {
      const ow = getOw(targetRole.id);
      let nextAllow = ow.allow;
      let nextDeny = ow.deny;
      for (const m of missingBits) {
        nextAllow |= m.bit;
        nextDeny &= ~m.bit;
      }
      const roleName = targetRole.is_everyone ? '@everyone' : `@${targetRole.name}`;
      fixes.push({
        label: `Allow ${missingBits.map((m) => m.label).join(' + ')} on ${roleName}`,
        detail: `Grant ${missingBits.map((m) => m.label).join(' and ')} on ${roleName} in #${channel.name}.`,
        action_kind: 'open_overwrite',
        channel_id: channel.id,
        role_id: targetRole.id,
        suggested_allow: nextAllow.toString(),
        suggested_deny: nextDeny.toString(),
      });
    }
  }

  const reasons = missingBits
    .map((m) => `${m.label} is OFF (${m.trace?.decidingFactor || 'denied'})`)
    .join('; ');

  return {
    matches: false,
    headline: `Mismatch: Expected ${goalLabel}, but got ${actualLevel === 'none' ? 'Hidden' : 'Read-Only'}`,
    diagnosis: reasons || 'Required permissions are missing.',
    fixes,
  };
}
