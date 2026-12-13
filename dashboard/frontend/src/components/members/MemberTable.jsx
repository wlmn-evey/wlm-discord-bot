import React from 'react';
import { Link } from 'react-router-dom';
import {
  AcademicCapIcon,
  CheckBadgeIcon,
  ClipboardDocumentIcon,
  ShieldCheckIcon,
  UserCircleIcon,
} from '@heroicons/react/24/outline';
import { guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { formatNumber, resolveServerLabels, roleColorHex } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';

const PRESENCE_DOT = {
  online: { cls: 'bg-sage-fill', label: 'Online' },
  idle: { cls: 'bg-ochre-fill', label: 'Idle' },
  dnd: { cls: 'bg-clay-fill', label: 'Do Not Disturb' },
  offline: { cls: 'bg-ink-muted/50', label: 'Offline' },
};

const STAFF_BADGE = {
  owner: { label: 'Owner', cls: 'bg-ochre-bg text-ochre-ink border-ochre-border' },
  admin: { label: 'Admin', cls: 'bg-accent-soft text-accent-ink border-accent-border' },
  moderator: { label: 'Mod', cls: 'bg-sky-bg text-sky-ink border-sky-border' },
  welcome_wagon: { label: 'WW', cls: 'bg-sage-bg text-sage-ink border-sage-border' },
};

const ONBOARDING_BADGE = {
  ready_to_graduate: {
    label: 'Ready to Graduate',
    cls: 'bg-sage-bg text-sage-ink border-sage-border',
  },
  new_in_town: {
    label: 'New In Town',
    cls: 'bg-accent-soft text-accent-ink border-accent-border',
  },
  waiting_room: {
    label: 'Waiting Room',
    cls: 'bg-sky-bg text-sky-ink border-sky-border',
  },
  member: {
    label: 'Member',
    cls: 'bg-canvas text-ink-secondary border-line',
  },
  bot: {
    label: 'Bot',
    cls: 'bg-inset text-ink-muted border-line',
  },
  unassigned: {
    label: 'Unassigned',
    cls: 'bg-inset text-ink-muted border-line',
  },
};

function MemberTable({
  data,
  loading,
  selectedIds,
  onToggleSelect,
  onToggleSelectPage,
  getRole,
  onFilterRole,
  onOpenDossier,
  onQuickGraduate,
  onQuickApprove,
  onCopyId,
  pageSize,
  onPageSizeChange,
  offset,
  onOffsetChange,
  canModerate,
  canManageWelcomeWagon,
  liveActionsPaused,
}) {
  const guildMeta = useGuildMetadata();
  const { guildId } = guildMeta;
  const labels = resolveServerLabels({ guildMeta });
  const roleLabels = {
    member: labels.memberRole,
    waiting_room: labels.waitingRoomRole,
    new_in_town: labels.newcomerRole,
  };
  const members = data?.members || [];
  const canBulkSelect = canModerate || canManageWelcomeWagon;
  const isRowSelectable = (m) => {
    if (m.is_bot) return false;
    if (canModerate) return true;
    return (
      canManageWelcomeWagon && !m.graduation_queued &&
      (m.onboarding_status === 'new_in_town' || m.onboarding_status === 'ready_to_graduate')
    );
  };
  const selectableOnPage = members.filter(isRowSelectable);
  const allPageSelected =
    selectableOnPage.length > 0 && selectableOnPage.every((m) => selectedIds.includes(m.id));
  const totalFiltered = data?.filtered_count ?? 0;
  const threshold = data?.graduation_threshold ?? 50;

  if (loading && !data) {
    return (
      <div role="status" className="p-6 space-y-3">
        <span className="sr-only">Loading member directory…</span>
        <div className="wlm-skeleton h-10 w-full" />
        <div className="wlm-skeleton h-10 w-full" />
        <div className="wlm-skeleton h-10 w-full" />
      </div>
    );
  }

  if (data && !data.bot_connected) {
    return (
      <div role="status" className="p-8 bg-ochre-bg/50 text-center space-y-2">
        <p className="text-sm font-bold text-ochre-ink">
          Bot is not connected to Discord right now
        </p>
        <p className="text-xs text-ink-secondary max-w-md mx-auto leading-relaxed">
          The live server member directory requires an active Discord connection so roles,
          nicknames, presence, and onboarding statuses stay accurate.
        </p>
      </div>
    );
  }

  return (
    <div>
      <div className="overflow-x-auto">
        {members.length === 0 ? (
          <div className="p-10 text-center text-sm text-ink-muted">
            No server members matched your current search and filter settings.
          </div>
        ) : (
          <table className="w-full text-left text-sm max-lg:block">
            <thead className="max-lg:block bg-canvas/80 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
              <tr className="max-lg:flex max-lg:items-center">
                {canBulkSelect && (
                  <th className="py-3 pl-5 pr-2 w-8">
                    <input
                      type="checkbox"
                      disabled={selectableOnPage.length === 0}
                      checked={allPageSelected}
                      onChange={() => onToggleSelectPage(selectableOnPage.map((m) => m.id))}
                      aria-label={
                        canModerate
                          ? 'Select all human members on this page'
                          : `Select all ${labels.newcomerRole} members on this page`
                      }
                      className="rounded h-4 w-4 border-line-strong accent-accent disabled:opacity-40"
                    />
                  </th>
                )}
                <th className="py-3 px-4">
                  <span className="max-lg:hidden">Member</span>
                  <span className="lg:hidden">{canBulkSelect ? 'Select eligible members on this page' : 'Members'}</span>
                </th>
                <th className="max-lg:sr-only py-3 px-3">Status &amp; Pronouns</th>
                <th className="max-lg:sr-only py-3 px-3">Roles</th>
                <th className="max-lg:sr-only py-3 px-3">Activity &amp; Level</th>
                <th className="max-lg:sr-only py-3 px-3">Joined</th>
                {canModerate && <th className="max-lg:sr-only py-3 px-3">Record</th>}
                <th className="max-lg:sr-only py-3 px-5 text-right">Actions</th>
              </tr>
            </thead>
            <tbody className="max-lg:block divide-y divide-line">
              {members.map((m) => {
                const presenceInfo = PRESENCE_DOT[m.presence] || PRESENCE_DOT.offline;
                const staffBadge = m.staff_tier ? STAFF_BADGE[m.staff_tier] : null;
                const statusBadge =
                  ONBOARDING_BADGE[m.onboarding_status] || ONBOARDING_BADGE.unassigned;
                const isSelected = selectedIds.includes(m.id);
                const visibleRoles = (m.role_ids || []).slice(0, 3);
                const extraRoles = (m.role_ids || []).slice(3);
                const extraRoleNames = extraRoles
                  .map((rid) => getRole(rid)?.name || rid)
                  .join(', ');
                const isNewAccount = !m.is_bot && m.account_age_days != null && m.account_age_days < 14;

                return (
                  <tr
                    key={m.id}
                    className={`max-lg:grid max-lg:grid-cols-[auto_minmax(0,1fr)] max-lg:py-2 transition-colors ${
                      isSelected ? 'bg-accent-soft/60' : 'hover:bg-hover/60'
                    }`}
                  >
                    {canBulkSelect && (
                      <td className="py-3 pl-5 pr-2 align-middle">
                        {isRowSelectable(m) ? (
                          <input
                            type="checkbox"
                            checked={isSelected}
                            onChange={() => onToggleSelect(m.id)}
                            aria-label={`Select ${m.display_name}`}
                            className="rounded h-4 w-4 border-line-strong accent-accent"
                          />
                        ) : (
                          <span className="inline-block w-4" />
                        )}
                      </td>
                    )}

                    {/* Member Identity */}
                    <td className={`py-3 px-4 min-w-0 ${canBulkSelect ? '' : 'max-lg:col-span-full'}`}>
                      <div className="flex items-center gap-3 lg:min-w-[200px]">
                        <div className="relative shrink-0">
                          {m.avatar_url ? (
                            <img
                              src={m.avatar_url}
                              alt=""
                              className="h-9 w-9 rounded-lg border border-line object-cover"
                            />
                          ) : (
                            <UserCircleIcon className="h-9 w-9 text-ink-muted" aria-hidden="true" />
                          )}
                          <span
                            title={presenceInfo.label}
                            role="img"
                            aria-label={presenceInfo.label}
                            className={`absolute -bottom-0.5 -right-0.5 h-2.5 w-2.5 rounded-full ring-2 ring-card ${presenceInfo.cls}`}
                          />
                        </div>

                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5 flex-wrap">
                            {canModerate ? (
                              <button
                                type="button"
                                onClick={() => onOpenDossier(m.id, m.display_name)}
                                className="text-sm font-bold text-ink hover:text-accent-ink hover:underline truncate max-w-[210px] text-left"
                              >
                                {m.display_name}
                              </button>
                            ) : (
                              <span className="text-sm font-bold text-ink truncate max-w-[210px]">
                                {m.display_name}
                              </span>
                            )}
                            {staffBadge && (
                              <span
                                className={`px-1.5 py-0.5 rounded font-mono text-[10px] font-bold uppercase border ${staffBadge.cls}`}
                              >
                                {staffBadge.label}
                              </span>
                            )}
                            {m.premium_since && (
                              <span
                                title="Server Booster"
                                className="px-1.5 py-0.5 rounded font-mono text-[10px] font-bold bg-accent-soft text-accent-ink border border-accent-border"
                              >
                                Boost
                              </span>
                            )}
                          </div>
                          <div className="flex items-center gap-1.5 font-mono text-xs text-ink-muted mt-0.5">
                            <span className="truncate max-w-[140px]">@{m.username}</span>
                            <button
                              type="button"
                              onClick={() => onCopyId(m.id, m.display_name)}
                              title={`Copy Discord ID (${m.id})`}
                              className="text-ink-muted hover:text-accent-ink p-2 shrink-0"
                              aria-label={`Copy Discord ID for ${m.display_name}`}
                            >
                              <ClipboardDocumentIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            </button>
                          </div>
                        </div>
                      </div>
                    </td>

                    {/* Status & Pronouns */}
                    <td className="max-lg:col-span-full max-lg:py-1 max-lg:px-5 py-3 px-3 lg:whitespace-nowrap">
                      <div className="flex flex-wrap lg:flex-col gap-1 items-start">
                        <span
                          className={`max-w-40 whitespace-normal [overflow-wrap:anywhere] px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${statusBadge.cls}`}
                        >
                          {roleLabels[m.onboarding_status] || statusBadge.label}
                        </span>
                        <div className="flex flex-wrap items-center gap-1">
                          {m.pronoun_compliant === true && (
                            <span className="text-[11px] text-sage-ink font-medium">
                              Pronouns set
                            </span>
                          )}
                          {m.pronoun_compliant === false && (
                            <span className="px-1.5 py-0.5 rounded text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                              Missing pronouns
                            </span>
                          )}
                          {m.communication_disabled_until && (
                            <span className="px-1.5 py-0.5 rounded text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
                              Timed Out
                            </span>
                          )}
                          {m.is_splatted && (
                            <span className="px-1.5 py-0.5 rounded text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
                              Splatted
                            </span>
                          )}
                          {m.graduation_queued && (
                            <span className="px-1.5 py-0.5 rounded text-[11px] font-semibold bg-accent-soft text-accent-ink border border-accent-border">
                              Queued
                            </span>
                          )}
                        </div>
                      </div>
                    </td>

                    {/* Roles */}
                    <td className="max-lg:col-span-full max-lg:py-1 max-lg:px-5 py-3 px-3 lg:max-w-[240px]">
                      {visibleRoles.length === 0 ? (
                        <span className="text-xs text-ink-muted italic">@everyone only</span>
                      ) : (
                        <div className="flex flex-wrap gap-1">
                          {visibleRoles.map((rid) => {
                            const role = getRole(rid);
                            const hex = roleColorHex(role?.color);
                            return (
                              <button
                                key={rid}
                                type="button"
                                onClick={() => onFilterRole(rid)}
                                title={`Filter by @${role ? role.name : rid}`}
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs bg-canvas hover:bg-hover border border-line text-ink-secondary hover:text-ink max-w-[130px]"
                              >
                                <span
                                  className="h-2 w-2 rounded-full shrink-0"
                                  style={{ backgroundColor: hex }}
                                />
                                <span className="truncate">{role ? role.name : 'Role'}</span>
                              </button>
                            );
                          })}
                          {extraRoles.length > 0 && (
                            <span
                              title={extraRoleNames}
                              className="px-1.5 py-0.5 rounded-md font-mono text-[11px] bg-canvas border border-line text-ink-muted"
                            >
                              +{extraRoles.length}
                            </span>
                          )}
                        </div>
                      )}
                    </td>

                    {/* Activity & Level */}
                    <td className="max-lg:col-span-full max-lg:py-1 max-lg:px-5 py-3 px-3 lg:whitespace-nowrap">
                      {m.is_bot ? (
                        <span className="font-mono text-xs text-ink-muted">N/A</span>
                      ) : (
                        <div className="space-y-0.5 tabular-nums">
                          <div className="flex items-center gap-1.5 text-xs">
                            <span className="px-1.5 py-0.5 rounded bg-accent-soft border border-accent-border text-accent-ink font-mono font-bold">
                              Lv {m.level}
                            </span>
                            <span className="font-mono text-ink-secondary">
                              {formatNumber(m.message_count)} msgs
                            </span>
                          </div>
                          <p className="font-mono text-[11px] text-ink-muted">
                            {formatNumber(m.xp)} XP
                            {m.last_active_at ? (
                              <>
                                {' '}
                                · <TimeDisplay value={m.last_active_at} />
                              </>
                            ) : (
                              ' · Activity unknown'
                            )}
                          </p>
                        </div>
                      )}
                    </td>

                    {/* Joined & Account Age */}
                    <td className="max-lg:col-span-full max-lg:py-1 max-lg:px-5 py-3 px-3 lg:whitespace-nowrap text-xs">
                      <div className="space-y-0.5">
                        <p className="text-ink">
                          <span className="lg:hidden">Joined </span><TimeDisplay value={m.joined_at} fallback="Unknown" />
                        </p>
                        <p
                          className={`font-mono text-[11px] ${
                            isNewAccount ? 'text-ochre-ink font-semibold' : 'text-ink-muted'
                          }`}
                        >
                          {m.account_age_days == null
                            ? 'Account age unknown'
                            : isNewAccount
                              ? `New account (${m.account_age_days}d)`
                              : m.account_age_days >= 365
                                ? `Account ${(m.account_age_days / 365).toFixed(1)}y old`
                                : `Account ${m.account_age_days}d old`}
                        </p>
                      </div>
                    </td>

                    {/* Moderation Record */}
                    {canModerate && (
                      <td className="max-lg:col-span-full max-lg:py-1 max-lg:px-5 py-3 px-3 lg:whitespace-nowrap">
                        <div className="flex flex-wrap items-center gap-1.5">
                          {(m.active_warnings || 0) > 0 ? (
                            <button
                              type="button"
                              onClick={() => onOpenDossier(m.id, m.display_name)}
                              className={`px-2 py-0.5 rounded-md font-mono text-[11px] font-bold border ${
                                (m.active_red_warnings || 0) > 0
                                  ? 'bg-clay-bg text-clay-ink border-clay-border'
                                  : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                              }`}
                            >
                              {m.active_warnings} warn{m.active_warnings === 1 ? '' : 's'}
                            </button>
                          ) : (m.total_warnings || 0) > 0 ? (
                            <span className="font-mono text-xs text-ink-muted">
                              {m.total_warnings} resolved
                            </span>
                          ) : (
                            <span className="text-xs text-ink-muted">Clean</span>
                          )}
                          {(m.note_count || 0) > 0 && (
                            <button
                              type="button"
                              onClick={() => onOpenDossier(m.id, m.display_name)}
                              className="px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-accent-soft text-accent-ink border border-accent-border"
                            >
                              {m.note_count} note{m.note_count === 1 ? '' : 's'}
                            </button>
                          )}
                        </div>
                      </td>
                    )}

                    {/* Quick Actions */}
                    <td className="max-lg:col-span-full max-lg:py-1 py-3 px-5 lg:text-right lg:whitespace-nowrap">
                      <div className="inline-flex items-center max-lg:flex-wrap lg:justify-end gap-1.5">
                        {canModerate && m.onboarding_status === 'waiting_room' && (
                          <button
                            type="button"
                            disabled={liveActionsPaused}
                            aria-label={`Approve ${m.display_name}`}
                            onClick={() => onQuickApprove(m)}
                            title={`Approve member from ${labels.waitingRoomRole}`}
                            className="wlm-pressable min-h-11 disabled:opacity-50 inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
                          >
                            <CheckBadgeIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Approve
                          </button>
                        )}
                        {canManageWelcomeWagon && !m.graduation_queued &&
                          (m.onboarding_status === 'new_in_town' ||
                            m.onboarding_status === 'ready_to_graduate') && (
                            <button
                              type="button"
                              disabled={liveActionsPaused}
                              aria-label={`Graduate ${m.display_name}`}
                              onClick={() => onQuickGraduate(m)}
                              title={`Graduate from ${labels.newcomerRole} (${m.message_count}/${threshold} msgs)`}
                              className="wlm-pressable min-h-11 disabled:opacity-50 inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                            >
                              <AcademicCapIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Graduate
                            </button>
                          )}
                        {canModerate && (
                          <button
                            type="button"
                            onClick={() => onOpenDossier(m.id, m.display_name)}
                            aria-label={`Open dossier for ${m.display_name}`}
                            className="wlm-pressable min-h-11 px-2.5 py-1.5 rounded-lg text-xs font-mono font-bold uppercase border border-line-strong bg-canvas hover:bg-accent hover:text-on-accent hover:border-accent text-ink transition-colors"
                          >
                            Dossier
                          </button>
                        )}
                        <Link
                          to={guildPath(guildId, `/roles-permissions?user=${encodeURIComponent(m.id)}`)}
                          title="Inspect effective channel permissions"
                          aria-label={`Inspect permissions for ${m.display_name}`}
                          className="inline-flex items-center justify-center min-h-11 min-w-11 p-1.5 rounded-lg text-ink-muted hover:text-accent-ink hover:bg-hover transition-colors"
                        >
                          <ShieldCheckIcon className="h-4 w-4" aria-hidden="true" />
                        </Link>
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>

      {/* Pagination Footer */}
      {data && data.bot_connected && (
        <div className="px-5 py-3 border-t border-line bg-canvas/60 flex flex-wrap items-center justify-between gap-3 text-xs text-ink-muted">
          <div className="flex flex-wrap items-center gap-3">
            <span role="status" className="font-mono tabular-nums">
              {totalFiltered === 0
                ? '0 matching members'
                : `Showing ${formatNumber(Math.min(offset + 1, totalFiltered))} to ${formatNumber(
                    Math.min(offset + pageSize, totalFiltered)
                  )} of ${formatNumber(totalFiltered)} matching members`}
            </span>
            <label className="inline-flex items-center gap-1.5">
              <span>Per page:</span>
              <select
                value={pageSize}
                onChange={(e) => onPageSizeChange(Number(e.target.value))}
                aria-label="Members per page"
                className="rounded-md bg-card border border-line px-2 py-1 text-xs text-ink"
              >
                <option value={25}>25</option>
                <option value={50}>50</option>
                <option value={100}>100</option>
              </select>
            </label>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={offset === 0}
              onClick={() => onOffsetChange(Math.max(0, offset - pageSize))}
              className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg bg-card border border-line text-ink font-semibold hover:bg-hover disabled:opacity-40"
            >
              Previous
            </button>
            <span className="font-mono tabular-nums text-ink-secondary">
              Page {Math.floor(offset / pageSize) + 1} of{' '}
              {Math.max(1, Math.ceil(totalFiltered / pageSize))}
            </span>
            <button
              type="button"
              disabled={offset + pageSize >= totalFiltered}
              onClick={() => onOffsetChange(offset + pageSize)}
              className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg bg-card border border-line text-ink font-semibold hover:bg-hover disabled:opacity-40"
            >
              Next
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export default MemberTable;
