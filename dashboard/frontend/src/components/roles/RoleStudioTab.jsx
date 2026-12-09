import React, { useEffect, useMemo, useState } from 'react';
import {
  BarsArrowUpIcon,
  DocumentDuplicateIcon,
  ExclamationTriangleIcon,
  LockClosedIcon,
  MagnifyingGlassIcon,
  PencilSquareIcon,
  ShieldExclamationIcon,
  Squares2X2Icon,
  TableCellsIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import StepUpConfirmModal from '../StepUpConfirmModal';
import RolePriorityManager from './RolePriorityManager';
import { ROLE_KIND_META, roleColorHex } from './permissionDefs';
import { formatNumber } from '../../utils/format';

const MANAGED_SOURCE_LABELS = {
  booster: 'Booster',
  bot: 'Bot',
  integration: 'Integration',
  linked: 'Linked Role',
  subscription: 'Subscription',
  managed: 'Managed',
};

const GROUP_SHORT_LABELS = {
  general: 'General',
  membership: 'Members',
  text: 'Text',
  voice: 'Voice',
  moderation: 'Mod',
  events: 'Events',
};

const DANGEROUS_SHORT_LABELS = {
  ADMINISTRATOR: 'Administrator',
  MANAGE_GUILD: 'Manage Server',
  MANAGE_ROLES: 'Manage Roles',
  MANAGE_CHANNELS: 'Manage Channels',
  BAN_MEMBERS: 'Ban Members',
  KICK_MEMBERS: 'Kick Members',
  MANAGE_WEBHOOKS: 'Manage Webhooks',
};

const STUDIO_FILTERS = [
  { id: 'all', label: 'All' },
  { id: 'custom', label: 'Custom' },
  { id: 'managed', label: 'Bot / Managed' },
  { id: 'hoisted', label: 'Hoisted' },
  { id: 'high_priv', label: 'High-Privilege' },
  { id: 'bot_used', label: 'Bot-Used' },
  { id: 'unused', label: 'Unused (0 members)' },
];

function matchesStudioFilter(role, filterId) {
  switch (filterId) {
    case 'custom':
      return !role.managed && !role.is_everyone;
    case 'managed':
      return Boolean(role.managed);
    case 'hoisted':
      return Boolean(role.hoist);
    case 'high_priv':
      return (role.dangerous_perms?.length || 0) > 0;
    case 'bot_used':
      return (role.bot_usages?.length || 0) > 0;
    case 'unused':
      return !role.is_everyone && Number(role.member_count || 0) === 0;
    default:
      return true;
  }
}

export default function RoleStudioTab({
  roles = [],
  totalContentChannels = 0,
  botTopRoleId = null,
  botTopPosition = null,
  actorTopPosition = null,
  botCanManageRoles = false,
  actorCanEdit = false,
  actorCanManageRoles = false,
  splattedRoleId = null,
  recommendedSplattedPosition = null,
  hasTiedPositions = false,
  botCeilingCompressed = false,
  availableManageableSlots = 0,
  manageableRoleCount = 0,
  recommendedRoleOrder = [],
  studioMode = 'inventory',
  initialFilter = null,
  onChangeStudioMode,
  onEditRole,
  onCloneRole,
  onDeleteRole,
  onInspectRoleInMatrix,
  onSavePositions,
  onDirtyChange,
}) {
  const requestedFilterId =
    typeof initialFilter === 'string' ? initialFilter : initialFilter?.id || null;
  const requestedFilterSeq =
    typeof initialFilter === 'object' && initialFilter !== null ? initialFilter.seq : initialFilter;

  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState(requestedFilterId || 'all');
  const [deleteTarget, setDeleteTarget] = useState(null);
  const [deleteNameInput, setDeleteNameInput] = useState('');
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState(null);
  const [deleteBotUsageConflict, setDeleteBotUsageConflict] = useState(null);

  useEffect(() => {
    if (requestedFilterId) {
      setFilter(requestedFilterId);
    }
  }, [requestedFilterId, requestedFilterSeq]);

  const filterCounts = useMemo(() => {
    const counts = {};
    for (const opt of STUDIO_FILTERS) {
      counts[opt.id] = roles.filter((r) => matchesStudioFilter(r, opt.id)).length;
    }
    return counts;
  }, [roles]);

  const visibleRoles = useMemo(() => {
    const q = search.trim().toLowerCase();
    return roles.filter((role) => {
      if (!matchesStudioFilter(role, filter)) return false;
      if (!q) return true;
      if (role.name.toLowerCase().includes(q)) return true;
      if (role.id.includes(q)) return true;
      if ((role.permission_tags || []).some((t) => t.toLowerCase().includes(q))) return true;
      if (
        (role.bot_usages || []).some(
          (u) => u.label.toLowerCase().includes(q) || u.module.toLowerCase().includes(q)
        )
      ) {
        return true;
      }
      return false;
    });
  }, [roles, filter, search]);

  const showCeilingDivider = !search.trim() && filter === 'all' && Boolean(botTopRoleId);

  const openDeleteDialog = (role) => {
    setDeleteTarget(role);
    setDeleteNameInput('');
    setDeleteError(null);
    setDeleteBotUsageConflict(null);
  };

  const closeDeleteDialog = () => {
    if (deleting) return;
    setDeleteTarget(null);
    setDeleteNameInput('');
    setDeleteError(null);
    setDeleteBotUsageConflict(null);
  };

  const requiresNameConfirmation = useMemo(() => {
    if (!deleteTarget) return false;
    return (
      (deleteTarget.bot_usages?.length || 0) > 0 ||
      Number(deleteTarget.member_count || 0) > 0 ||
      (deleteTarget.dangerous_perms?.length || 0) > 0 ||
      Boolean(deleteBotUsageConflict)
    );
  }, [deleteTarget, deleteBotUsageConflict]);

  const nameMatches =
    !requiresNameConfirmation ||
    (Boolean(deleteTarget) && deleteNameInput.trim() === deleteTarget.name);

  const handleConfirmDelete = async (stepUpToken) => {
    if (!deleteTarget || !nameMatches) return;
    const acknowledgeBotUsage =
      (deleteTarget.bot_usages?.length || 0) > 0 || Boolean(deleteBotUsageConflict);
    try {
      setDeleting(true);
      setDeleteError(null);
      await onDeleteRole?.(deleteTarget, { acknowledgeBotUsage, stepUpToken });
      setDeleteTarget(null);
      setDeleteNameInput('');
      setDeleteBotUsageConflict(null);
    } catch (err) {
      if (err?.status === 409 && err?.code === 'role_in_bot_use') {
        setDeleteBotUsageConflict(
          err.message ||
            'This role is actively linked to bot configuration. Confirm again to acknowledge and delete it.'
        );
        setDeleteError(null);
      } else if (err?.code === 'step_up_invalid' || err?.code === 'step_up_required') {
        setDeleteError(null);
        throw err;
      } else {
        setDeleteError(err?.message || 'Could not delete role.');
      }
    } finally {
      setDeleting(false);
    }
  };

  const priorityAlertBadge = botCeilingCompressed
    ? { label: 'FIX', cls: 'bg-clay-bg text-clay-ink border-clay-border' }
    : hasTiedPositions
      ? { label: 'TIES', cls: 'bg-ochre-bg text-ochre-ink border-ochre-border' }
      : recommendedSplattedPosition != null
        ? { label: 'TIP', cls: 'bg-clay-bg text-clay-ink border-clay-border' }
        : null;

  return (
    <div className="space-y-4">
      {/* 2-Mode Sub-Toolbar Toggle */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div
          className="inline-flex items-center p-1 rounded-xl bg-inset border border-line gap-1"
          role="group"
          aria-label="Role Studio modes"
        >
          <button
            type="button"
            aria-pressed={studioMode === 'inventory'}
            onClick={() => onChangeStudioMode?.('inventory')}
            className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold transition-colors ${
              studioMode === 'inventory'
                ? 'bg-card text-accent-ink border border-accent-border'
                : 'text-ink-secondary hover:text-ink border border-transparent'
            }`}
          >
            <Squares2X2Icon className="h-4 w-4" aria-hidden="true" />
            Inventory &amp; Edit
          </button>
          <button
            type="button"
            aria-pressed={studioMode === 'reorder'}
            onClick={() => onChangeStudioMode?.('reorder')}
            className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold transition-colors ${
              studioMode === 'reorder'
                ? 'bg-card text-accent-ink border border-accent-border'
                : 'text-ink-secondary hover:text-ink border border-transparent'
            }`}
          >
            <BarsArrowUpIcon className="h-4 w-4" aria-hidden="true" />
            Reorder &amp; Priority
            {priorityAlertBadge && (
              <span
                className={`font-mono px-1.5 py-0.5 rounded text-[11px] font-bold border ${priorityAlertBadge.cls}`}
              >
                {priorityAlertBadge.label}
              </span>
            )}
          </button>
        </div>

        <p className="text-xs text-ink-muted">
          {studioMode === 'inventory'
            ? 'Inspect live roles, bot module links, base permissions, and edit or clone roles safely.'
            : 'Drag or nudge roles below the Bot Hierarchy Ceiling to control username color and staff rank.'}
        </p>
      </div>

      {studioMode === 'reorder' ? (
        <RolePriorityManager
          roles={roles}
          totalContentChannels={totalContentChannels}
          botTopRoleId={botTopRoleId}
          botTopPosition={botTopPosition}
          actorTopPosition={actorTopPosition}
          botCanManageRoles={botCanManageRoles}
          actorCanEdit={actorCanEdit}
          splattedRoleId={splattedRoleId}
          recommendedSplattedPosition={recommendedSplattedPosition}
          hasTiedPositions={hasTiedPositions}
          botCeilingCompressed={botCeilingCompressed}
          availableManageableSlots={availableManageableSlots}
          manageableRoleCount={manageableRoleCount}
          recommendedRoleOrder={recommendedRoleOrder}
          onSavePositions={onSavePositions}
          onInspectRoleInMatrix={onInspectRoleInMatrix}
          onDirtyChange={onDirtyChange}
        />
      ) : (
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          {/* Read-only capability guidance banner */}
          {(!actorCanManageRoles || !botCanManageRoles) && (
            <div className="bg-ochre-bg px-4 sm:px-5 py-3 text-xs text-ochre-ink flex items-start gap-2.5">
              <LockClosedIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
              <span>
                {!actorCanEdit
                  ? 'Read-only view: Admin permissions are required to create, edit, clone, or delete roles.'
                  : !actorCanManageRoles
                    ? 'Read-only role editing: Your Discord account needs live Manage Roles or Administrator in this server (Manage Server alone is not enough).'
                    : 'Read-only role editing: Grant Manage Roles to the bot in Discord Server Settings before creating or editing roles.'}
              </span>
            </div>
          )}

          {/* Search & Filter Chips Toolbar */}
          <div className="bg-inset/40 px-4 sm:px-5 py-4 space-y-3">
            <div className="relative">
              <MagnifyingGlassIcon
                className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
                aria-hidden="true"
              />
              <input
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                aria-label="Search roles, permissions, or bot modules"
                placeholder="Search roles by name, permission, or bot module..."
                className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>

            <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Role filters">
              {STUDIO_FILTERS.map((opt) => {
                const active = filter === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => setFilter(opt.id)}
                    className={`wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-semibold border transition-colors ${
                      active
                        ? 'bg-accent-soft text-accent-ink border-accent-border'
                        : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
                    }`}
                  >
                    <span>{opt.label}</span>
                    <span className="font-mono text-[11px] opacity-80 tabular-nums">
                      {formatNumber(filterCounts[opt.id] || 0)}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* Role Ledger Table */}
          {visibleRoles.length === 0 ? (
            <div className="bg-card p-10 text-center text-sm text-ink-muted">
              No roles match your current search or filter.
            </div>
          ) : (
            <div className="bg-card overflow-x-auto">
              <table className="w-full border-collapse text-left">
                <thead>
                  <tr className="bg-inset border-b border-line font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    <th scope="col" className="px-4 py-3">
                      Role
                    </th>
                    <th scope="col" className="px-3 py-3 text-right">
                      Members
                    </th>
                    <th scope="col" className="px-3 py-3">
                      Permissions
                    </th>
                    <th scope="col" className="px-3 py-3">
                      Overwrites
                    </th>
                    <th scope="col" className="px-3 py-3">
                      Bot Usage
                    </th>
                    <th scope="col" className="px-4 py-3 text-right">
                      Actions
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line text-xs">
                  {visibleRoles.map((role) => {
                    const hex = roleColorHex(role.color);
                    const kindMeta = ROLE_KIND_META[role.role_kind] || ROLE_KIND_META.cosmetic;
                    const canEditRole = Boolean(role.editable_by_bot && role.editable_by_actor);
                    const canCloneRole = Boolean(role.cloneable);
                    const canDeleteRole = Boolean(role.deletable);
                    const dangerous = role.dangerous_perms || [];
                    const usages = role.bot_usages || [];
                    const activeGroups = (role.permission_groups || []).filter((g) => g.count > 0);
                    const overwriteCount = Number(role.channel_overwrite_count || 0);

                    return (
                      <React.Fragment key={role.id}>
                        <tr className="hover:bg-hover/40 transition-colors align-top">
                          {/* Role Identity & Flags */}
                          <td className="px-4 py-3 min-w-[230px]">
                            <div className="flex items-start gap-2.5">
                              <span
                                className="mt-1 w-3 h-3 rounded-full shrink-0 border border-line-strong"
                                style={{ backgroundColor: hex || 'var(--ink-muted)' }}
                                aria-hidden="true"
                              />
                              <div className="min-w-0 space-y-1">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                                    {role.is_everyone ? 'Base' : `#${role.position}`}
                                  </span>
                                  <span className="text-sm font-semibold text-ink">
                                    {role.is_everyone ? '@everyone' : role.name}
                                  </span>
                                  {hex && (
                                    <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                                      {hex}
                                    </span>
                                  )}
                                </div>
                                <div className="flex flex-wrap items-center gap-1">
                                  <span
                                    className={`px-1.5 py-0.5 rounded border font-mono text-[11px] font-semibold ${kindMeta.badgeClass}`}
                                  >
                                    {kindMeta.label}
                                  </span>
                                  {role.is_bot_top_role && (
                                    <span className="px-1.5 py-0.5 rounded border bg-accent-soft text-accent-ink border-accent-border font-mono text-[11px] font-semibold">
                                      Bot Top
                                    </span>
                                  )}
                                  {role.hoist && (
                                    <span className="px-1.5 py-0.5 rounded border bg-inset text-ink-secondary border-line font-mono text-[11px]">
                                      Hoisted
                                    </span>
                                  )}
                                  {role.mentionable && (
                                    <span className="px-1.5 py-0.5 rounded border bg-inset text-ink-secondary border-line font-mono text-[11px]">
                                      Mentionable
                                    </span>
                                  )}
                                  {role.managed && (
                                    <span className="px-1.5 py-0.5 rounded border bg-sky-bg text-sky-ink border-sky-border font-mono text-[11px]">
                                      {MANAGED_SOURCE_LABELS[role.managed_source] || 'Managed'}
                                    </span>
                                  )}
                                </div>
                              </div>
                            </div>
                          </td>

                          {/* Member Count */}
                          <td className="px-3 py-3 text-right whitespace-nowrap">
                            <span
                              className={`font-mono text-sm font-semibold tabular-nums ${
                                Number(role.member_count || 0) === 0
                                  ? 'text-ink-muted'
                                  : 'text-ink'
                              }`}
                            >
                              {formatNumber(role.member_count || 0)}
                            </span>
                          </td>

                          {/* Permissions Summary */}
                          <td className="px-3 py-3 min-w-[210px]">
                            <div className="space-y-1.5">
                              <div className="flex flex-wrap items-center gap-1.5">
                                <span className="font-mono text-[11px] font-semibold text-ink tabular-nums">
                                  {formatNumber(role.permission_count || 0)} perms
                                </span>
                                {dangerous.length > 0 && (
                                  <span
                                    title={dangerous
                                      .map((k) => DANGEROUS_SHORT_LABELS[k] || k)
                                      .join(', ')}
                                    className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border font-mono text-[11px] font-semibold"
                                  >
                                    <ShieldExclamationIcon
                                      className="h-3 w-3"
                                      aria-hidden="true"
                                    />
                                    High-Privilege ({dangerous.length})
                                  </span>
                                )}
                              </div>
                              {activeGroups.length > 0 && (
                                <div className="flex flex-wrap gap-1">
                                  {activeGroups.map((g) => (
                                    <span
                                      key={g.group}
                                      className="px-1.5 py-0.5 rounded bg-inset text-ink-secondary border border-line font-mono text-[11px] tabular-nums"
                                    >
                                      {GROUP_SHORT_LABELS[g.group] || g.group} {g.count}
                                    </span>
                                  ))}
                                </div>
                              )}
                            </div>
                          </td>

                          {/* Channel Overwrite Count */}
                          <td className="px-3 py-3 whitespace-nowrap">
                            <button
                              type="button"
                              onClick={() => onInspectRoleInMatrix?.(role.id)}
                              className={`wlm-pressable inline-flex items-center gap-1 px-2 py-1 rounded-lg border font-mono text-[11px] tabular-nums transition-colors ${
                                overwriteCount > 0
                                  ? 'bg-accent-soft/65 text-accent-ink border-accent-border hover:bg-accent-soft'
                                  : 'bg-inset text-ink-muted border-line hover:bg-hover hover:text-ink'
                              }`}
                            >
                              {formatNumber(overwriteCount)}{' '}
                              {overwriteCount === 1 ? 'overwrite' : 'overwrites'}
                            </button>
                          </td>

                          {/* Structured Bot Usages */}
                          <td className="px-3 py-3 min-w-[180px]">
                            {usages.length === 0 ? (
                              <span className="text-ink-muted">None</span>
                            ) : (
                              <div className="flex flex-wrap gap-1">
                                {usages.slice(0, 3).map((u) => (
                                  <span
                                    key={`${u.key}-${u.label}`}
                                    title={`${u.module}: ${u.label}`}
                                    className="px-2 py-0.5 rounded-md bg-sunbeam-bg text-sunbeam-ink border border-ochre-border text-[11px] font-semibold"
                                  >
                                    {u.label}
                                  </span>
                                ))}
                                {usages.length > 3 && (
                                  <span
                                    title={usages
                                      .slice(3)
                                      .map((u) => `${u.module}: ${u.label}`)
                                      .join(', ')}
                                    className="px-1.5 py-0.5 rounded-md bg-inset text-ink-secondary border border-line font-mono text-[11px] font-semibold"
                                  >
                                    +{usages.length - 3} more
                                  </span>
                                )}
                              </div>
                            )}
                          </td>

                          {/* Row Actions */}
                          <td className="px-4 py-3 whitespace-nowrap text-right">
                            <div className="inline-flex items-center justify-end gap-1.5">
                              <button
                                type="button"
                                disabled={!canEditRole}
                                title={role.edit_blocked_reason || (role.is_everyone ? 'Edit @everyone base permissions' : `Edit @${role.name}`)}
                                onClick={() => onEditRole?.(role)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line-strong disabled:opacity-45 disabled:cursor-not-allowed"
                              >
                                <PencilSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                {role.is_everyone ? 'Base Perms' : 'Edit'}
                              </button>

                              {!role.is_everyone && (
                                <button
                                  type="button"
                                  disabled={!canCloneRole}
                                  title={role.clone_blocked_reason || `Clone @${role.name}`}
                                  onClick={() => onCloneRole?.(role)}
                                  className="wlm-pressable inline-flex items-center gap-1 px-2 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-45 disabled:cursor-not-allowed"
                                >
                                  <DocumentDuplicateIcon
                                    className="h-3.5 w-3.5"
                                    aria-hidden="true"
                                  />
                                  Clone
                                </button>
                              )}

                              <button
                                type="button"
                                title={`Focus @${role.name} in Channel Access Matrix`}
                                onClick={() => onInspectRoleInMatrix?.(role.id)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                              >
                                <TableCellsIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Matrix
                              </button>

                              {!role.is_everyone && (
                                <button
                                  type="button"
                                  disabled={!canDeleteRole}
                                  title={role.delete_blocked_reason || `Delete @${role.name}`}
                                  onClick={() => openDeleteDialog(role)}
                                  className="wlm-pressable inline-flex items-center gap-1 px-2 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border disabled:opacity-40 disabled:cursor-not-allowed"
                                >
                                  <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                  Delete
                                </button>
                              )}
                            </div>
                          </td>
                        </tr>

                        {/* Live Bot Hierarchy Ceiling Divider */}
                        {showCeilingDivider && role.id === botTopRoleId && (
                          <tr data-testid="bot-hierarchy-ceiling-divider" className="bg-accent-soft/50">
                            <td colSpan={6} className="px-4 py-2 border-y border-accent-border">
                              <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] font-semibold text-accent-ink">
                                <span className="font-mono uppercase tracking-[0.08em]">
                                  Bot Hierarchy Ceiling (Position #{role.position})
                                </span>
                                <span className="font-normal">
                                  Roles above this line are locked; roles below can be edited,
                                  reordered, and deleted by the bot.
                                </span>
                              </div>
                            </td>
                          </tr>
                        )}
                      </React.Fragment>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {/* Delete Role Step-Up Confirmation */}
      <StepUpConfirmModal
        open={Boolean(deleteTarget)}
        actionType="role_delete"
        targetId={deleteTarget ? String(deleteTarget.id) : ''}
        variant="danger"
        title={deleteTarget ? `Delete @${deleteTarget.name}?` : 'Delete role?'}
        description="Deleting a Discord role permanently removes it from every member and channel overwrite, and cleans up linked bot references. This cannot be undone."
        confirmLabel={deleteBotUsageConflict ? 'Acknowledge & Delete Role' : 'Delete Role'}
        cancelLabel="Cancel"
        busy={deleting}
        confirmDisabled={!nameMatches}
        onConfirm={handleConfirmDelete}
        onCancel={closeDeleteDialog}
      >
        {deleteTarget && (
          <div className="space-y-3 text-xs">
            <div className="grid grid-cols-2 gap-2">
              <div className="rounded-lg bg-inset px-3 py-2 border border-line">
                <span className="block font-mono text-[11px] uppercase text-ink-muted">
                  Members Affected
                </span>
                <span className="font-mono text-sm font-bold text-ink tabular-nums">
                  {formatNumber(deleteTarget.member_count || 0)}
                </span>
              </div>
              <div className="rounded-lg bg-inset px-3 py-2 border border-line">
                <span className="block font-mono text-[11px] uppercase text-ink-muted">
                  Channel Overwrites
                </span>
                <span className="font-mono text-sm font-bold text-ink tabular-nums">
                  {formatNumber(deleteTarget.channel_overwrite_count || 0)}
                </span>
              </div>
            </div>

            {(deleteTarget.dangerous_perms?.length || 0) > 0 && (
              <div className="rounded-xl bg-clay-bg border border-clay-border px-3 py-2 text-clay-ink">
                <span className="font-semibold">High-privilege role:</span> holds{' '}
                {deleteTarget.dangerous_perms
                  .map((k) => DANGEROUS_SHORT_LABELS[k] || k)
                  .join(', ')}
                .
              </div>
            )}

            {(deleteTarget.bot_usages?.length || 0) > 0 && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-ochre-ink space-y-1.5">
                <p className="font-semibold flex items-center gap-1.5">
                  <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                  Linked to active bot configuration ({deleteTarget.bot_usages.length})
                </p>
                <ul className="list-disc pl-5 space-y-0.5">
                  {deleteTarget.bot_usages.map((u) => (
                    <li key={`${u.key}-${u.label}`}>
                      <strong>{u.label}</strong> ({u.module})
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {deleteBotUsageConflict && (
              <div
                role="alert"
                className="rounded-xl bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-ochre-ink space-y-1"
              >
                <p className="font-semibold">Bot usage detected by server</p>
                <p>{deleteBotUsageConflict}</p>
              </div>
            )}

            {deleteError && (
              <div
                role="alert"
                className="rounded-xl bg-clay-bg border border-clay-border px-3.5 py-2.5 text-clay-ink"
              >
                {deleteError}
              </div>
            )}

            {requiresNameConfirmation && (
              <div>
                <label
                  htmlFor="delete-role-confirm-name"
                  className="block font-semibold text-ink mb-1"
                >
                  Type <span className="font-mono text-clay-ink">{deleteTarget.name}</span> to
                  confirm deletion
                </label>
                <input
                  id="delete-role-confirm-name"
                  type="text"
                  value={deleteNameInput}
                  onChange={(e) => setDeleteNameInput(e.target.value)}
                  placeholder={deleteTarget.name}
                  className="w-full px-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink focus:border-clay-border focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>
            )}
          </div>
        )}
      </StepUpConfirmModal>
    </div>
  );
}
