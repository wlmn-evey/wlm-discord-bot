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
import { formatNumber, roleColorHex } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';

const PRESENCE_DOT = {
  online: { cls: 'bg-emerald-400', label: 'Online' },
  idle: { cls: 'bg-amber-400', label: 'Idle' },
  dnd: { cls: 'bg-red-500', label: 'Do Not Disturb' },
  offline: { cls: 'bg-gray-500', label: 'Offline' },
};

const STAFF_BADGE = {
  owner: { label: 'Owner', cls: 'bg-amber-900/70 text-amber-200 border-amber-600/70' },
  admin: { label: 'Admin', cls: 'bg-purple-900/70 text-purple-200 border-purple-600/70' },
  moderator: { label: 'Mod', cls: 'bg-sky-900/70 text-sky-200 border-sky-600/70' },
  welcome_wagon: { label: 'WW', cls: 'bg-emerald-900/70 text-emerald-200 border-emerald-600/70' },
};

const ONBOARDING_BADGE = {
  ready_to_graduate: {
    label: 'Ready to Graduate',
    cls: 'bg-emerald-900/70 text-emerald-200 border-emerald-600/70',
  },
  new_in_town: {
    label: 'New In Town',
    cls: 'bg-teal-900/60 text-teal-200 border-teal-700/70',
  },
  waiting_room: {
    label: 'Waiting Room',
    cls: 'bg-sky-900/60 text-sky-200 border-sky-700/70',
  },
  member: {
    label: 'Member',
    cls: 'bg-gray-900 text-gray-300 border-gray-700',
  },
  bot: {
    label: 'Bot',
    cls: 'bg-indigo-950/70 text-indigo-200 border-indigo-700/60',
  },
  unassigned: {
    label: 'Unassigned',
    cls: 'bg-gray-900/70 text-gray-400 border-gray-700',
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
}) {
  const { guildId } = useGuildMetadata();
  const members = data?.members || [];
  const canBulkSelect = canModerate || canManageWelcomeWagon;
  const isRowSelectable = (m) => {
    if (m.is_bot) return false;
    if (canModerate) return true;
    return (
      canManageWelcomeWagon &&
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
      <div className="rounded-xl bg-gray-800 border border-gray-700 p-10 text-center text-sm text-gray-400">
        Loading server member directory...
      </div>
    );
  }

  if (data && !data.bot_connected) {
    return (
      <div className="rounded-xl bg-gray-800 border border-amber-700/60 p-8 text-center space-y-2">
        <p className="text-sm font-semibold text-amber-200">
          Bot is not connected to Discord right now
        </p>
        <p className="text-xs text-gray-400 max-w-md mx-auto">
          The live server member directory requires an active Discord connection so roles,
          nicknames, presence, and onboarding statuses are always accurate.
        </p>
      </div>
    );
  }

  return (
    <div className="space-y-3">
      <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
        {members.length === 0 ? (
          <div className="p-10 text-center text-sm text-gray-400">
            No server members matched your current search and filter settings.
          </div>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-gray-900/75 text-[11px] uppercase tracking-wider text-gray-400 border-b border-gray-700">
              <tr>
                {canBulkSelect && (
                  <th className="py-3 pl-4 pr-2 w-8">
                    <input
                      type="checkbox"
                      disabled={selectableOnPage.length === 0}
                      checked={allPageSelected}
                      onChange={() => onToggleSelectPage(selectableOnPage.map((m) => m.id))}
                      aria-label={
                        canModerate
                          ? 'Select all human members on this page'
                          : 'Select all New In Town members on this page'
                      }
                      className="rounded border-gray-600 bg-gray-900 accent-indigo-500 disabled:opacity-40"
                    />
                  </th>
                )}
                <th className="py-3 px-4">Member</th>
                <th className="py-3 px-3">Status &amp; Pronouns</th>
                <th className="py-3 px-3">Roles</th>
                <th className="py-3 px-3">Activity &amp; Level</th>
                <th className="py-3 px-3">Joined</th>
                {canModerate && <th className="py-3 px-3">Record</th>}
                <th className="py-3 px-4 text-right">Actions</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-700/70">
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
                const isNewAccount = !m.is_bot && m.account_age_days < 14;

                return (
                  <tr
                    key={m.id}
                    className={`transition ${
                      isSelected ? 'bg-indigo-950/35 hover:bg-indigo-950/50' : 'hover:bg-gray-700/35'
                    }`}
                  >
                    {canBulkSelect && (
                      <td className="py-3 pl-4 pr-2 align-middle">
                        {isRowSelectable(m) ? (
                          <input
                            type="checkbox"
                            checked={isSelected}
                            onChange={() => onToggleSelect(m.id)}
                            aria-label={`Select ${m.display_name}`}
                            className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
                          />
                        ) : (
                          <span className="inline-block w-4" />
                        )}
                      </td>
                    )}

                    {/* Member Identity */}
                    <td className="py-3 px-4">
                      <div className="flex items-center gap-3 min-w-[200px]">
                        <div className="relative shrink-0">
                          {m.avatar_url ? (
                            <img
                              src={m.avatar_url}
                              alt={m.display_name}
                              className="h-9 w-9 rounded-full border border-gray-600 object-cover"
                            />
                          ) : (
                            <UserCircleIcon className="h-9 w-9 text-gray-500" />
                          )}
                          <span
                            title={presenceInfo.label}
                            aria-label={presenceInfo.label}
                            className={`absolute -bottom-0.5 -right-0.5 h-3 w-3 rounded-full ring-2 ring-gray-800 ${presenceInfo.cls}`}
                          />
                        </div>

                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5 flex-wrap">
                            {canModerate ? (
                              <button
                                type="button"
                                onClick={() => onOpenDossier(m.id, m.display_name)}
                                className="text-sm font-semibold text-white hover:text-indigo-300 hover:underline truncate max-w-[210px] text-left"
                              >
                                {m.display_name}
                              </button>
                            ) : (
                              <span className="text-sm font-semibold text-white truncate max-w-[210px]">
                                {m.display_name}
                              </span>
                            )}
                            {staffBadge && (
                              <span
                                className={`px-1.5 py-0.2 rounded text-[10px] font-semibold border ${staffBadge.cls}`}
                              >
                                {staffBadge.label}
                              </span>
                            )}
                            {m.premium_since && (
                              <span
                                title="Server Booster"
                                className="px-1.5 py-0.2 rounded text-[10px] font-semibold bg-pink-900/50 text-pink-200 border border-pink-700/60"
                              >
                                💎
                              </span>
                            )}
                          </div>
                          <div className="flex items-center gap-1.5 text-xs text-gray-400 mt-0.5">
                            <span className="truncate max-w-[140px]">@{m.username}</span>
                            <button
                              type="button"
                              onClick={() => onCopyId(m.id, m.display_name)}
                              title={`Copy Discord ID (${m.id})`}
                              className="text-gray-500 hover:text-indigo-300 transition p-0.5"
                              aria-label={`Copy Discord ID for ${m.display_name}`}
                            >
                              <ClipboardDocumentIcon className="h-3.5 w-3.5" />
                            </button>
                          </div>
                        </div>
                      </div>
                    </td>

                    {/* Status & Pronouns */}
                    <td className="py-3 px-3 whitespace-nowrap">
                      <div className="flex flex-col gap-1 items-start">
                        <span
                          className={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${statusBadge.cls}`}
                        >
                          {statusBadge.label}
                        </span>
                        <div className="flex flex-wrap items-center gap-1">
                          {m.pronoun_compliant === true && (
                            <span className="text-[10px] text-emerald-400">✓ Pronouns</span>
                          )}
                          {m.pronoun_compliant === false && (
                            <span className="px-1.5 py-0.2 rounded text-[10px] font-medium bg-amber-900/50 text-amber-200 border border-amber-700/60">
                              Missing pronouns
                            </span>
                          )}
                          {m.communication_disabled_until && (
                            <span className="px-1.5 py-0.2 rounded text-[10px] font-semibold bg-orange-900/70 text-orange-200 border border-orange-600/70">
                              Timed Out
                            </span>
                          )}
                          {m.is_splatted && (
                            <span className="px-1.5 py-0.2 rounded text-[10px] font-semibold bg-red-900/60 text-red-200 border border-red-700/70">
                              🍅 Splatted
                            </span>
                          )}
                          {m.graduation_queued && (
                            <span className="px-1.5 py-0.2 rounded text-[10px] font-medium bg-indigo-900/60 text-indigo-200 border border-indigo-700/60">
                              Queued
                            </span>
                          )}
                        </div>
                      </div>
                    </td>

                    {/* Roles */}
                    <td className="py-3 px-3 max-w-[240px]">
                      {visibleRoles.length === 0 ? (
                        <span className="text-xs text-gray-500 italic">@everyone only</span>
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
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] bg-gray-900 hover:bg-gray-700 border border-gray-700 text-gray-200 transition max-w-[130px]"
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
                              className="px-1.5 py-0.5 rounded-full text-[10px] bg-gray-900 border border-gray-700 text-gray-400"
                            >
                              +{extraRoles.length}
                            </span>
                          )}
                        </div>
                      )}
                    </td>

                    {/* Activity & Level */}
                    <td className="py-3 px-3 whitespace-nowrap">
                      {m.is_bot ? (
                        <span className="text-xs text-gray-500">—</span>
                      ) : (
                        <div className="space-y-0.5">
                          <div className="flex items-center gap-1.5 text-xs">
                            <span className="px-1.5 py-0.2 rounded bg-indigo-950/70 border border-indigo-700/50 text-indigo-200 font-semibold tabular-nums">
                              Lv {m.level}
                            </span>
                            <span className="text-gray-300 tabular-nums">
                              {formatNumber(m.message_count)} msgs
                            </span>
                          </div>
                          <p className="text-[11px] text-gray-400 tabular-nums">
                            {formatNumber(m.xp)} XP
                            {m.last_active_at ? (
                              <>
                                {' '}
                                · <TimeDisplay value={m.last_active_at} />
                              </>
                            ) : (
                              ' · Never active'
                            )}
                          </p>
                        </div>
                      )}
                    </td>

                    {/* Joined & Account Age */}
                    <td className="py-3 px-3 whitespace-nowrap text-xs">
                      <div className="space-y-0.5">
                        <p className="text-gray-200">
                          <TimeDisplay value={m.joined_at} fallback="Unknown" />
                        </p>
                        <p
                          className={`text-[11px] ${
                            isNewAccount ? 'text-amber-300 font-medium' : 'text-gray-500'
                          }`}
                        >
                          {isNewAccount
                            ? `⚠️ New acct (${m.account_age_days}d)`
                            : m.account_age_days >= 365
                              ? `Acct ${(m.account_age_days / 365).toFixed(1)}y old`
                              : `Acct ${m.account_age_days}d old`}
                        </p>
                      </div>
                    </td>

                    {/* Moderation Record (Moderators & Admins only) */}
                    {canModerate && (
                      <td className="py-3 px-3 whitespace-nowrap">
                        <div className="flex flex-wrap items-center gap-1.5">
                          {(m.active_warnings || 0) > 0 ? (
                            <button
                              type="button"
                              onClick={() => onOpenDossier(m.id, m.display_name)}
                              className={`px-2 py-0.5 rounded-full text-[11px] font-semibold border ${
                                (m.active_red_warnings || 0) > 0
                                  ? 'bg-red-900/70 text-red-200 border-red-700'
                                  : 'bg-amber-900/70 text-amber-200 border-amber-700'
                              }`}
                            >
                              {m.active_warnings} warn{m.active_warnings === 1 ? '' : 's'}
                            </button>
                          ) : (m.total_warnings || 0) > 0 ? (
                            <span className="text-[11px] text-gray-400">
                              {m.total_warnings} resolved
                            </span>
                          ) : (
                            <span className="text-[11px] text-gray-500">Clean</span>
                          )}
                          {(m.note_count || 0) > 0 && (
                            <button
                              type="button"
                              onClick={() => onOpenDossier(m.id, m.display_name)}
                              className="px-2 py-0.5 rounded-full text-[11px] bg-indigo-900/50 text-indigo-200 border border-indigo-700/60 hover:bg-indigo-900/80"
                            >
                              {m.note_count} note{m.note_count === 1 ? '' : 's'}
                            </button>
                          )}
                        </div>
                      </td>
                    )}

                    {/* Quick Actions */}
                    <td className="py-3 px-4 text-right whitespace-nowrap">
                      <div className="inline-flex items-center justify-end gap-1.5">
                        {canModerate && m.onboarding_status === 'waiting_room' && (
                          <button
                            type="button"
                            onClick={() => onQuickApprove(m)}
                            title="Approve member from Waiting Room"
                            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white"
                          >
                            <CheckBadgeIcon className="h-3.5 w-3.5" />
                            Approve
                          </button>
                        )}
                        {canManageWelcomeWagon &&
                          (m.onboarding_status === 'new_in_town' ||
                            m.onboarding_status === 'ready_to_graduate') && (
                            <button
                              type="button"
                              onClick={() => onQuickGraduate(m)}
                              title={`Graduate from New In Town (${m.message_count}/${threshold} msgs)`}
                              className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-teal-600 hover:bg-teal-500 text-white"
                            >
                              <AcademicCapIcon className="h-3.5 w-3.5" />
                              Graduate
                            </button>
                          )}
                        {canModerate && (
                          <button
                            type="button"
                            onClick={() => onOpenDossier(m.id, m.display_name)}
                            className="px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white"
                          >
                            Dossier
                          </button>
                        )}
                        <Link
                          to={guildPath(guildId, `/roles-permissions?user=${encodeURIComponent(m.id)}`)}
                          title="Inspect effective channel permissions"
                          aria-label={`Inspect permissions for ${m.display_name}`}
                          className="p-1.5 rounded-lg text-gray-400 hover:text-indigo-300 hover:bg-gray-700/70 transition"
                        >
                          <ShieldCheckIcon className="h-4 w-4" />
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
        <div className="flex flex-wrap items-center justify-between gap-3 text-xs text-gray-400">
          <div className="flex items-center gap-3">
            <span>
              {totalFiltered === 0
                ? '0 matching members'
                : `Showing ${formatNumber(Math.min(offset + 1, totalFiltered))}–${formatNumber(
                    Math.min(offset + pageSize, totalFiltered)
                  )} of ${formatNumber(totalFiltered)} matching members`}
            </span>
            <label className="inline-flex items-center gap-1.5">
              <span>Per page:</span>
              <select
                value={pageSize}
                onChange={(e) => onPageSizeChange(Number(e.target.value))}
                aria-label="Members per page"
                className="rounded bg-gray-800 border border-gray-700 px-2 py-1 text-xs text-white"
              >
                <option value={25}>25</option>
                <option value={50}>50</option>
                <option value={100}>100</option>
              </select>
            </label>
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={offset === 0}
              onClick={() => onOffsetChange(Math.max(0, offset - pageSize))}
              className="px-3 py-1.5 rounded-lg bg-gray-800 border border-gray-700 text-white hover:bg-gray-700 disabled:opacity-40"
            >
              Previous
            </button>
            <span className="tabular-nums text-gray-300">
              Page {Math.floor(offset / pageSize) + 1} of{' '}
              {Math.max(1, Math.ceil(totalFiltered / pageSize))}
            </span>
            <button
              type="button"
              disabled={offset + pageSize >= totalFiltered}
              onClick={() => onOffsetChange(offset + pageSize)}
              className="px-3 py-1.5 rounded-lg bg-gray-800 border border-gray-700 text-white hover:bg-gray-700 disabled:opacity-40"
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
