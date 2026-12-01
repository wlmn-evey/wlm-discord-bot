import React, { useEffect, useMemo, useState } from 'react';
import {
  ArrowDownIcon,
  ArrowUpIcon,
  Bars3Icon,
  LockClosedIcon,
  SparklesIcon,
  TableCellsIcon,
} from '@heroicons/react/24/outline';
import { ROLE_KIND_META, roleColorHex } from './permissionDefs';

/**
 * Compute Discord position numbers for reorderable roles given their new top-to-bottom draft order.
 * Keeps locked (non-reorderable) roles fixed at their original positions and assigns the available
 * original position slots of reorderable roles from highest to lowest.
 */
function buildPositionUpdates(originalRoles, draftIds) {
  const roleById = new Map(originalRoles.map((r) => [r.id, r]));
  const reorderableOriginal = originalRoles.filter((r) => r.can_reorder);
  // Original position slots belonging to reorderable roles, sorted descending (highest priority first)
  const slots = reorderableOriginal
    .map((r) => r.position)
    .sort((a, b) => b - a);

  const draftReorderableIds = draftIds.filter((id) => roleById.get(id)?.can_reorder);
  const updates = [];
  const nextPosById = new Map();

  for (let i = 0; i < draftReorderableIds.length; i += 1) {
    const id = draftReorderableIds[i];
    const targetPos = slots[i];
    nextPosById.set(id, targetPos);
    const orig = roleById.get(id);
    if (orig && orig.position !== targetPos) {
      updates.push({ id, position: targetPos });
    }
  }
  return { updates, nextPosById };
}

export default function RolePriorityManager({
  roles,
  totalContentChannels,
  botTopRoleId,
  botCanManageRoles,
  actorCanEdit,
  splattedRoleId,
  recommendedSplattedPosition,
  onSavePositions,
  onInspectRoleInMatrix,
  onDirtyChange,
}) {
  const [draftIds, setDraftIds] = useState(() => roles.map((r) => r.id));
  const [draggedId, setDraggedId] = useState(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setDraftIds(roles.map((r) => r.id));
  }, [roles]);

  const roleById = useMemo(() => new Map(roles.map((r) => [r.id, r])), [roles]);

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

  const { updates, nextPosById } = useMemo(
    () => buildPositionUpdates(roles, orderedRoles.map((r) => r.id)),
    [roles, orderedRoles]
  );

  const isDirty = updates.length > 0;
  useEffect(() => {
    onDirtyChange?.(isDirty);
  }, [isDirty, onDirtyChange]);

  const reorderableList = useMemo(
    () => orderedRoles.filter((r) => r.can_reorder),
    [orderedRoles]
  );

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
  };

  const handleSave = async () => {
    if (!isDirty) return;
    try {
      setSaving(true);
      await onSavePositions(updates);
    } finally {
      setSaving(false);
    }
  };

  const splattedRole = splattedRoleId ? roleById.get(splattedRoleId) : null;
  const canAutoPlaceSplatted = Boolean(
    splattedRole?.can_reorder && recommendedSplattedPosition != null && !isDirty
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
            Higher roles win username colors and outrank lower roles for moderation actions. Drag
            roles or use arrows to adjust priority below the bot&apos;s ceiling.
          </p>
        </div>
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

      {!actorCanEdit && (
        <div className="rounded-xl bg-gray-800/70 border border-gray-700 px-4 py-3 text-xs text-gray-300">
          Viewing in read-only mode. Server Admins can reorder role priorities below the bot&apos;s highest role.
        </div>
      )}

      {actorCanEdit && !botCanManageRoles && (
        <div className="rounded-xl bg-amber-950/50 border border-amber-600/40 px-4 py-3 text-xs text-amber-200">
          The bot does not currently have the <strong>Manage Roles</strong> permission in Discord,
          so reordering is locked until you grant it.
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
                  <div className="w-16 shrink-0 text-right font-mono text-xs">
                    <div className="text-gray-300 font-semibold">#{index + 1}</div>
                    <div className="text-[10px] text-gray-500">
                      pos {nextPos}
                      {delta !== 0 && (
                        <span
                          className={`ml-1 font-bold ${
                            delta > 0 ? 'text-emerald-400' : 'text-amber-400'
                          }`}
                        >
                          ({delta > 0 ? `+${delta}` : delta})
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
                        onClick={() => moveReorderable(role.id, -1)}
                        className="p-1.5 text-gray-300 hover:text-white hover:bg-gray-700 disabled:opacity-30 disabled:cursor-not-allowed"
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
                    </div>
                  )}
                </div>
              </div>

              {/* Bot Ceiling Divider directly below the bot's top role */}
              {isBotTop && (
                <div className="px-4 py-1.5 bg-indigo-950/60 border-y border-indigo-500/40 flex items-center justify-between text-[11px] text-indigo-200">
                  <span className="font-semibold">
                    ▲ Bot Hierarchy Ceiling — roles at or above this line cannot be assigned or reordered by the bot (even with Administrator)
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
          <div className="text-sm text-gray-100">
            <span className="font-semibold text-indigo-300">{updates.length}</span>{' '}
            {updates.length === 1 ? 'role priority' : 'role priorities'} changed (unsaved)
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
