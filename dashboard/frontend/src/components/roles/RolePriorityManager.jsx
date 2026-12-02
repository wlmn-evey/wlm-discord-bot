import React, { useEffect, useMemo, useState } from 'react';
import {
  ArrowDownIcon,
  ArrowUpIcon,
  Bars3Icon,
  ChevronDoubleDownIcon,
  ChevronDoubleUpIcon,
  ExclamationTriangleIcon,
  LockClosedIcon,
  SparklesIcon,
  TableCellsIcon,
  WrenchScrewdriverIcon,
} from '@heroicons/react/24/outline';
import { ROLE_KIND_META, roleColorHex } from './permissionDefs';

/**
 * Compute Discord position numbers for reorderable roles given their new top-to-bottom draft order.
 *
 * - Keeps locked (non-reorderable) roles anchored in place.
 * - On initial load (no order change & no explicit normalize), reports live positions with no diff.
 * - When roles are moved and existing slots are strictly distinct & in-bounds, reuses existing slots
 *   to minimize Discord API churn.
 * - When existing roles share tied positions (e.g. multiple roles at `pos = 1`) or `forceNormalize`
 *   is requested, allocates clean unique descending slots `[k, k-1, ..., 1]` strictly below `ceilingPos`.
 */
function buildPositionUpdates(originalRoles, draftIds, ceilingPos, forceNormalize) {
  const roleById = new Map(originalRoles.map((r) => [r.id, r]));
  const reorderableOriginal = originalRoles.filter((r) => r.can_reorder);
  const draftReorderableIds = draftIds.filter((id) => roleById.get(id)?.can_reorder);
  const count = draftReorderableIds.length;
  const nextPosById = new Map();

  if (count === 0) {
    return { updates: [], nextPosById, normalizedTies: false, slotError: null };
  }

  const orderChanged = draftReorderableIds.some(
    (id, i) => id !== reorderableOriginal[i]?.id
  );
  if (!orderChanged && !forceNormalize) {
    for (const r of reorderableOriginal) {
      nextPosById.set(r.id, r.position);
    }
    return { updates: [], nextPosById, normalizedTies: false, slotError: null };
  }

  const maxTarget = ceilingPos != null ? ceilingPos - 1 : null;
  const existingSlots = reorderableOriginal
    .map((r) => r.position)
    .sort((a, b) => b - a);

  const slotsDistinctAndValid =
    existingSlots.every((p) => p >= 1 && (maxTarget == null || p <= maxTarget)) &&
    existingSlots.every((p, idx) => idx === 0 || existingSlots[idx - 1] > p);

  let targetSlots = null;
  let normalizedTies = false;

  if (!forceNormalize && slotsDistinctAndValid) {
    targetSlots = existingSlots;
  } else if (maxTarget == null || maxTarget >= count) {
    targetSlots = Array.from({ length: count }, (_, i) => count - i);
    normalizedTies = true;
  } else {
    for (const r of reorderableOriginal) {
      nextPosById.set(r.id, r.position);
    }
    return {
      updates: [],
      nextPosById,
      normalizedTies: false,
      slotError:
        maxTarget <= 0
          ? 'The bot’s top role is tied at position #1 — drag it above managed roles once in Discord Server Settings → Roles to unlock reordering.'
          : `Only ${maxTarget} unique position slot(s) exist below the ceiling role for ${count} managed roles — drag the bot’s top role higher once in Discord Server Settings → Roles.`,
    };
  }

  const updates = [];
  for (let i = 0; i < count; i += 1) {
    const id = draftReorderableIds[i];
    const targetPos = targetSlots[i];
    nextPosById.set(id, targetPos);
    const orig = roleById.get(id);
    if (orig && orig.position !== targetPos) {
      updates.push({ id, position: targetPos });
    }
  }
  return { updates, nextPosById, normalizedTies, slotError: null };
}

export default function RolePriorityManager({
  roles,
  totalContentChannels,
  botTopRoleId,
  botTopPosition,
  actorTopPosition,
  botCanManageRoles,
  actorCanEdit,
  splattedRoleId,
  recommendedSplattedPosition,
  hasTiedPositions,
  botCeilingCompressed,
  availableManageableSlots,
  manageableRoleCount,
  recommendedRoleOrder = [],
  onSavePositions,
  onInspectRoleInMatrix,
  onDirtyChange,
}) {
  const [draftIds, setDraftIds] = useState(() => roles.map((r) => r.id));
  const [forceNormalize, setForceNormalize] = useState(false);
  const [draggedId, setDraggedId] = useState(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setDraftIds(roles.map((r) => r.id));
    setForceNormalize(false);
  }, [roles]);

  const roleById = useMemo(() => new Map(roles.map((r) => [r.id, r])), [roles]);

  const effectiveCeilingPos = useMemo(() => {
    if (botTopPosition != null && actorTopPosition != null) {
      return Math.min(botTopPosition, actorTopPosition);
    }
    return botTopPosition ?? actorTopPosition ?? null;
  }, [botTopPosition, actorTopPosition]);

  // Keep locked roles anchored in place while reorderable roles flow through reorderable indices
  const orderedRoles = useMemo(() => {
    const draftReorderable = draftIds.filter((id) => roleById.get(id)?.can_reorder);
    let rIdx = 0;
    return roles.map((orig) => {
      if (!orig.can_reorder) return orig;
      const nextId = draftReorderable[rIdx];
      rIdx += 1;
      return roleById.get(nextId) || orig;
    });
  }, [roles, draftIds, roleById]);

  const { updates, nextPosById, normalizedTies, slotError } = useMemo(
    () =>
      buildPositionUpdates(
        roles,
        orderedRoles.map((r) => r.id),
        effectiveCeilingPos,
        forceNormalize
      ),
    [roles, orderedRoles, effectiveCeilingPos, forceNormalize]
  );

  const isDirty = updates.length > 0;
  useEffect(() => {
    onDirtyChange?.(isDirty);
  }, [isDirty, onDirtyChange]);

  useEffect(() => () => onDirtyChange?.(false), [onDirtyChange]);

  const reorderableList = useMemo(
    () => orderedRoles.filter((r) => r.can_reorder),
    [orderedRoles]
  );

  const reorderableOriginalIds = useMemo(
    () => roles.filter((r) => r.can_reorder).map((r) => r.id),
    [roles]
  );

  const manageableHasTies = useMemo(
    () => roles.some((r) => r.can_reorder && r.is_position_tied),
    [roles]
  );

  const canNormalizeCleanly = Boolean(
    actorCanEdit &&
      botCanManageRoles &&
      !botCeilingCompressed &&
      reorderableOriginalIds.length > 0 &&
      (effectiveCeilingPos == null || effectiveCeilingPos - 1 >= reorderableOriginalIds.length)
  );

  const recommendedDiffersFromCurrent = useMemo(() => {
    if (!recommendedRoleOrder.length || !reorderableOriginalIds.length) return false;
    const recValid = recommendedRoleOrder.filter((id) => roleById.get(id)?.can_reorder);
    if (recValid.length !== reorderableOriginalIds.length) return false;
    return recValid.some((id, i) => id !== reorderableOriginalIds[i]) || manageableHasTies;
  }, [recommendedRoleOrder, reorderableOriginalIds, roleById, manageableHasTies]);

  const moveReorderable = (roleId, delta) => {
    const ids = reorderableList.map((r) => r.id);
    const idx = ids.indexOf(roleId);
    const targetIdx = idx + delta;
    if (idx < 0 || targetIdx < 0 || targetIdx >= ids.length) return;
    const next = [...ids];
    const [moved] = next.splice(idx, 1);
    next.splice(targetIdx, 0, moved);
    setDraftIds(next);
  };

  const moveReorderableToEdge = (roleId, edge) => {
    const ids = reorderableList.map((r) => r.id);
    const idx = ids.indexOf(roleId);
    if (idx < 0) return;
    const targetIdx = edge === 'top' ? 0 : ids.length - 1;
    if (idx === targetIdx) return;
    const next = [...ids];
    const [moved] = next.splice(idx, 1);
    next.splice(targetIdx, 0, moved);
    setDraftIds(next);
  };

  const moveReorderableToIndex = (sourceId, targetId) => {
    if (!sourceId || !targetId || sourceId === targetId) return;
    const ids = reorderableList.map((r) => r.id);
    const fromIdx = ids.indexOf(sourceId);
    const toIdx = ids.indexOf(targetId);
    if (fromIdx < 0 || toIdx < 0) return;
    const next = [...ids];
    const [moved] = next.splice(fromIdx, 1);
    next.splice(toIdx, 0, moved);
    setDraftIds(next);
  };

  const handleNormalizeTies = () => {
    setDraftIds(reorderableList.map((r) => r.id));
    setForceNormalize(true);
  };

  const handleApplyRecommendedOrder = () => {
    if (!recommendedRoleOrder.length) return;
    const reorderableSet = new Set(reorderableOriginalIds);
    const ordered = recommendedRoleOrder.filter((id) => reorderableSet.has(id));
    // Append any reorderable roles not present in recommendedRoleOrder (defensive fallback)
    for (const id of reorderableOriginalIds) {
      if (!ordered.includes(id)) ordered.push(id);
    }
    setDraftIds(ordered);
    setForceNormalize(manageableHasTies);
  };

  const handleAutoPositionSplatted = () => {
    if (!splattedRoleId || recommendedSplattedPosition == null) return;
    const ids = reorderableList.map((r) => r.id);
    const currentIdx = ids.indexOf(splattedRoleId);
    if (currentIdx < 0) return;

    // Place Splatted directly above the first reorderable role whose original position <= recommendedSplattedPosition
    const remaining = ids.filter((id) => id !== splattedRoleId);
    let insertAt = remaining.findIndex(
      (id) => (roleById.get(id)?.position ?? 0) <= recommendedSplattedPosition
    );
    if (insertAt < 0) insertAt = remaining.length;
    remaining.splice(insertAt, 0, splattedRoleId);
    setDraftIds(remaining);
  };

  const handleDiscard = () => {
    setDraftIds(roles.map((r) => r.id));
    setForceNormalize(false);
  };

  const handleSave = async () => {
    if (!isDirty) return;
    try {
      setSaving(true);
      await onSavePositions(updates);
      setForceNormalize(false);
    } catch {
      // Error toast is already surfaced by parent handler; keep draft intact for retry.
    } finally {
      setSaving(false);
    }
  };

  const botTopRole = botTopRoleId ? roleById.get(botTopRoleId) : null;
  const splattedRole = splattedRoleId ? roleById.get(splattedRoleId) : null;
  const canAutoPlaceSplatted = Boolean(
    splattedRole?.can_reorder && recommendedSplattedPosition != null && !isDirty
  );

  // Preview roles for the compressed-ceiling helper card
  const recommendedPreviewRoles = useMemo(
    () =>
      recommendedRoleOrder
        .map((id) => roleById.get(id))
        .filter(Boolean),
    [recommendedRoleOrder, roleById]
  );

  return (
    <div className="space-y-4">
      {/* Banner / Actions */}
      <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-1">
          <p className="text-sm font-semibold text-white">
            Discord Role Priority Ladder (Highest → Lowest)
          </p>
          <p className="text-xs text-gray-400">
            Higher roles win username display color and outrank lower roles for moderation actions
            (channel visibility is controlled by channel overwrites, not role order). Drag roles,
            use arrows, or apply the recommended hierarchy below the bot&apos;s ceiling.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {canNormalizeCleanly && manageableHasTies && !isDirty && (
            <button
              type="button"
              onClick={handleNormalizeTies}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-amber-500/20 border border-amber-500/45 text-amber-200 hover:bg-amber-500/30 transition"
            >
              <WrenchScrewdriverIcon className="h-4 w-4" />
              Normalize Tied Positions
            </button>
          )}
          {canNormalizeCleanly && recommendedDiffersFromCurrent && !isDirty && (
            <button
              type="button"
              onClick={handleApplyRecommendedOrder}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600/25 border border-indigo-400/50 text-indigo-100 hover:bg-indigo-600/35 transition"
              title="Stage Staff → Bots → 🍅 Splatted → Level Rewards → Supporters → Cosmetics → Member → New In Town → Unapproved"
            >
              <SparklesIcon className="h-4 w-4" />
              Apply Recommended Order
            </button>
          )}
          {canAutoPlaceSplatted && (
            <button
              type="button"
              onClick={handleAutoPositionSplatted}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-red-600/20 border border-red-500/40 text-red-200 hover:bg-red-600/30 transition"
            >
              <SparklesIcon className="h-4 w-4" />
              Auto-Position 🍅 Splatted Above Cosmetics
            </button>
          )}
        </div>
      </div>

      {!actorCanEdit && (
        <div className="rounded-xl bg-gray-800/70 border border-gray-700 px-4 py-3 text-xs text-gray-300">
          Viewing in read-only mode. Server Admins can reorder role priorities below the bot&apos;s
          highest role.
        </div>
      )}

      {actorCanEdit && !botCanManageRoles && (
        <div className="rounded-xl bg-amber-950/50 border border-amber-600/40 px-4 py-3 text-xs text-amber-200">
          The bot does not currently have the <strong>Manage Roles</strong> permission in Discord,
          so reordering is locked until you grant it.
        </div>
      )}

      {/* Bot Ceiling Compressed Warning (e.g., all roles tied at position #1) */}
      {botCanManageRoles && botCeilingCompressed && (
        <div className="rounded-xl bg-amber-950/45 border border-amber-500/50 p-4 space-y-3 text-xs text-amber-100">
          <div className="flex items-start gap-2.5">
            <ExclamationTriangleIcon className="h-5 w-5 text-amber-400 shrink-0 mt-0.5" />
            <div className="space-y-1.5">
              <p className="text-sm font-semibold text-amber-200">
                {botTopPosition != null && botTopPosition <= 1
                  ? `Action needed in Discord: @${botTopRole?.name || 'Bot'} is tied at position #1`
                  : `Bot role ceiling is compressed (${availableManageableSlots} slot${
                      availableManageableSlots === 1 ? '' : 's'
                    } for ${manageableRoleCount} managed roles)`}
              </p>
              <p className="text-amber-100/90 leading-relaxed">
                Discord creates new roles at <strong>position #1</strong> without renumbering
                existing ones, and forbids bots from moving any role to a position{' '}
                <code>&gt;=</code> the bot&apos;s own highest role position. Because{' '}
                <strong>@{botTopRole?.name || 'Bot'}</strong> is at{' '}
                <strong>pos #{botTopPosition ?? 1}</strong>, older roles (like{' '}
                <code>@Member</code>) currently outrank newer roles (like <code>@Moderator</code>{' '}
                and <code>@🍅 Splatted</code>) by creation-order tie-breaking.
              </p>
              <div className="rounded-lg bg-gray-950/60 border border-amber-500/30 p-3 space-y-1">
                <p className="font-semibold text-amber-200">How to unlock reordering (10 seconds):</p>
                <ol className="list-decimal list-inside space-y-0.5 text-amber-100/90">
                  <li>
                    Open Discord <strong>Server Settings → Roles</strong>.
                  </li>
                  <li>
                    Drag <strong>@{botTopRole?.name || 'Bot'}</strong> to the top above all managed
                    roles and click <strong>Save Changes</strong>.
                  </li>
                  <li>
                    Click <strong>Refresh</strong> here — Discord will have assigned unique
                    positions <code>1..N</code>, unlocking drag-and-drop,{' '}
                    <strong>Apply Recommended Order</strong>, and <code>/role move</code> /{' '}
                    <code>/role organize</code>.
                  </li>
                </ol>
              </div>
              {recommendedPreviewRoles.length > 0 && (
                <div className="pt-1">
                  <span className="font-semibold text-amber-200">
                    Recommended order once unlocked:{' '}
                  </span>
                  <span className="text-amber-100/90">
                    {recommendedPreviewRoles.map((r) => `@${r.name}`).join(' → ')}
                  </span>
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Tied Positions Notice (when bot DOES have room to normalize!) */}
      {!botCeilingCompressed && hasTiedPositions && !isDirty && (
        <div className="rounded-xl bg-amber-950/35 border border-amber-600/40 px-4 py-3 text-xs text-amber-200 flex flex-wrap items-center justify-between gap-2">
          <span>
            <strong>Tied Discord positions detected:</strong> Multiple roles share the same{' '}
            <code>pos</code> number, so Discord breaks ties by creation order (oldest role wins
            username color and moderation rank).{' '}
            {canNormalizeCleanly
              ? 'Click Normalize Tied Positions or drag any role to assign clean unique positions.'
              : 'Ask a Server Admin to normalize these positions.'}
          </span>
          {canNormalizeCleanly && manageableHasTies && (
            <button
              type="button"
              onClick={handleNormalizeTies}
              className="px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-amber-500/25 border border-amber-400/50 text-amber-100 hover:bg-amber-500/35 shrink-0"
            >
              Normalize Now
            </button>
          )}
        </div>
      )}

      {slotError && (
        <div className="rounded-xl bg-red-950/50 border border-red-600/50 px-4 py-3 text-xs text-red-200">
          {slotError}
        </div>
      )}

      {/* Priority List */}
      <div className="bg-gray-900 border border-gray-700 rounded-xl overflow-hidden divide-y divide-gray-800">
        {orderedRoles.map((role, index) => {
          const hex = roleColorHex(role.color);
          const kindMeta = ROLE_KIND_META[role.role_kind] || ROLE_KIND_META.cosmetic;
          const nextPos = nextPosById.get(role.id) ?? role.position;
          const delta = nextPos - role.position;
          const rIndex = reorderableList.findIndex((r) => r.id === role.id);
          const isBotTop = role.id === botTopRoleId;
          const showTiedBadge =
            !role.is_everyone && role.is_position_tied && !(isDirty && normalizedTies && role.can_reorder);

          return (
            <React.Fragment key={role.id}>
              <div
                draggable={role.can_reorder && !saving}
                onDragStart={() => role.can_reorder && setDraggedId(role.id)}
                onDragOver={(e) => {
                  if (role.can_reorder && draggedId && draggedId !== role.id) {
                    e.preventDefault();
                  }
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  if (role.can_reorder && draggedId) {
                    moveReorderableToIndex(draggedId, role.id);
                  }
                  setDraggedId(null);
                }}
                onDragEnd={() => setDraggedId(null)}
                className={`flex flex-wrap items-center justify-between gap-3 px-4 py-3 transition ${
                  draggedId === role.id
                    ? 'bg-indigo-950/50 opacity-75'
                    : delta !== 0
                    ? 'bg-amber-950/25'
                    : 'hover:bg-gray-800/50'
                }`}
              >
                <div className="flex items-center gap-3 min-w-0 flex-1">
                  {/* Drag / Lock Handle */}
                  {role.can_reorder ? (
                    <span
                      title="Drag to reorder"
                      className="cursor-grab active:cursor-grabbing text-gray-500 hover:text-gray-200 p-1"
                    >
                      <Bars3Icon className="h-4 w-4" />
                    </span>
                  ) : (
                    <span
                      title={role.reorder_blocked_reason || 'Locked'}
                      className="text-gray-600 p-1"
                    >
                      <LockClosedIcon className="h-4 w-4" />
                    </span>
                  )}

                  {/* Rank + Position */}
                  <div className="w-20 shrink-0 text-right font-mono text-xs">
                    <div className="text-gray-300 font-semibold">#{index + 1}</div>
                    <div className="text-[10px] text-gray-500 flex items-center justify-end gap-1">
                      <span>pos {nextPos}</span>
                      {delta !== 0 && (
                        <span
                          className={`font-bold ${
                            delta > 0 ? 'text-emerald-400' : 'text-amber-400'
                          }`}
                        >
                          ({delta > 0 ? `+${delta}` : delta})
                        </span>
                      )}
                      {showTiedBadge && (
                        <span
                          title="Multiple roles share this Discord position — older roles win display color & moderation rank until normalized"
                          className="px-1 rounded bg-amber-500/20 text-amber-300 border border-amber-500/40 font-sans text-[9px] font-semibold"
                        >
                          tied
                        </span>
                      )}
                    </div>
                  </div>

                  {/* Color Swatch */}
                  <div className="flex flex-col items-center w-12 shrink-0">
                    <span
                      className="w-5 h-5 rounded-full border border-white/20 shadow-sm"
                      style={{ backgroundColor: hex || 'transparent' }}
                      title={hex ? `Color: ${hex}` : 'No color (transparent)'}
                    />
                    <span className="text-[9px] text-gray-500 font-mono mt-0.5">
                      {hex || 'none'}
                    </span>
                  </div>

                  {/* Role Name & Badges */}
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span
                        className="text-sm font-semibold truncate"
                        style={{ color: hex || '#f3f4f6' }}
                      >
                        {role.is_everyone ? '@everyone' : `@${role.name}`}
                      </span>
                      <span
                        className={`text-[10px] px-1.5 py-0.5 rounded border font-semibold ${kindMeta.badgeClass}`}
                      >
                        {kindMeta.label}
                      </span>
                      {role.hoist && (
                        <span className="text-[10px] px-1.5 py-0.5 rounded bg-gray-800 border border-gray-700 text-gray-300">
                          Hoisted
                        </span>
                      )}
                      {role.managed && (
                        <span className="text-[10px] px-1.5 py-0.5 rounded bg-gray-800 border border-gray-700 text-gray-400">
                          Managed
                        </span>
                      )}
                      {role.bot_badges?.map((badge) => (
                        <span
                          key={badge}
                          className="text-[10px] px-1.5 py-0.5 rounded bg-indigo-500/20 border border-indigo-500/40 text-indigo-200 font-medium"
                        >
                          {badge}
                        </span>
                      ))}
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-gray-400">
                      <span>
                        {role.member_count} {role.member_count === 1 ? 'member' : 'members'}
                      </span>
                      <span>·</span>
                      <span>
                        Can view {role.viewable_channels_count}/{totalContentChannels} channels (
                        {role.writable_channels_count} writable)
                      </span>
                      {role.permission_tags?.length > 0 && (
                        <>
                          <span>·</span>
                          <div className="flex flex-wrap gap-1">
                            {role.permission_tags.slice(0, 4).map((tag) => (
                              <span
                                key={tag}
                                className="text-[10px] px-1.5 py-0.2 rounded bg-gray-800 text-gray-300 border border-gray-700"
                              >
                                {tag}
                              </span>
                            ))}
                            {role.permission_tags.length > 4 && (
                              <span className="text-[10px] text-gray-400">
                                +{role.permission_tags.length - 4} more
                              </span>
                            )}
                          </div>
                        </>
                      )}
                    </div>
                  </div>
                </div>

                {/* Row Controls */}
                <div className="flex items-center gap-2 shrink-0">
                  <button
                    type="button"
                    onClick={() => onInspectRoleInMatrix(role.id)}
                    className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-800 border border-gray-700 text-gray-200 hover:bg-gray-700 hover:text-white"
                    title="Filter the Channel Access Matrix to this role"
                  >
                    <TableCellsIcon className="h-3.5 w-3.5" />
                    Channels
                  </button>

                  {role.can_reorder && (
                    <div className="inline-flex items-center rounded-lg border border-gray-700 bg-gray-800 overflow-hidden">
                      <button
                        type="button"
                        disabled={saving || rIndex <= 0}
                        onClick={() => moveReorderableToEdge(role.id, 'top')}
                        className="p-1.5 text-gray-400 hover:text-white hover:bg-gray-700 disabled:opacity-30 disabled:cursor-not-allowed"
                        title="Move to top (just below ceiling)"
                        aria-label={`Move ${role.name} to top`}
                      >
                        <ChevronDoubleUpIcon className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        disabled={saving || rIndex <= 0}
                        onClick={() => moveReorderable(role.id, -1)}
                        className="p-1.5 text-gray-300 hover:text-white hover:bg-gray-700 border-l border-gray-700 disabled:opacity-30 disabled:cursor-not-allowed"
                        title="Move priority up"
                        aria-label={`Move ${role.name} up`}
                      >
                        <ArrowUpIcon className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        disabled={saving || rIndex >= reorderableList.length - 1}
                        onClick={() => moveReorderable(role.id, 1)}
                        className="p-1.5 text-gray-300 hover:text-white hover:bg-gray-700 border-l border-gray-700 disabled:opacity-30 disabled:cursor-not-allowed"
                        title="Move priority down"
                        aria-label={`Move ${role.name} down`}
                      >
                        <ArrowDownIcon className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        disabled={saving || rIndex >= reorderableList.length - 1}
                        onClick={() => moveReorderableToEdge(role.id, 'bottom')}
                        className="p-1.5 text-gray-400 hover:text-white hover:bg-gray-700 border-l border-gray-700 disabled:opacity-30 disabled:cursor-not-allowed"
                        title="Move to bottom (just above @everyone)"
                        aria-label={`Move ${role.name} to bottom`}
                      >
                        <ChevronDoubleDownIcon className="h-4 w-4" />
                      </button>
                    </div>
                  )}
                </div>
              </div>

              {/* Bot Ceiling Divider directly below the bot's top role */}
              {isBotTop && (
                <div className="px-4 py-1.5 bg-indigo-950/60 border-y border-indigo-500/40 flex items-center justify-between text-[11px] text-indigo-200">
                  <span className="font-semibold">
                    ▲ Bot Hierarchy Ceiling — roles at or above this line cannot be assigned or
                    reordered by the bot (even with Administrator)
                  </span>
                  <span className="text-indigo-300/80">Manageable roles sit below ▼</span>
                </div>
              )}
            </React.Fragment>
          );
        })}
      </div>

      {/* Sticky Unsaved Changes Bar */}
      {isDirty && (
        <div className="sticky bottom-4 z-20 flex flex-wrap items-center justify-between gap-3 rounded-xl bg-gray-800/95 border border-indigo-500/60 px-5 py-3.5 shadow-2xl backdrop-blur">
          <div className="space-y-0.5">
            <div className="text-sm text-gray-100">
              <span className="font-semibold text-indigo-300">{updates.length}</span>{' '}
              {updates.length === 1 ? 'role priority' : 'role priorities'} changed (unsaved)
            </div>
            {normalizedTies && (
              <div className="text-[11px] text-amber-300">
                Includes normalizing tied Discord positions into clean unique slots.
              </div>
            )}
          </div>
          <div className="flex items-center gap-2.5">
            <button
              type="button"
              disabled={saving}
              onClick={handleDiscard}
              className="px-3.5 py-2 rounded-lg text-sm font-medium bg-gray-700 text-gray-200 hover:bg-gray-600 disabled:opacity-50"
            >
              Discard
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={handleSave}
              className="px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 text-white hover:bg-indigo-500 disabled:opacity-50"
            >
              {saving ? 'Saving to Discord...' : 'Save Priority Order'}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
