import React from 'react';
import { Link } from 'react-router-dom';
import { LockOpenIcon, MagnifyingGlassIcon } from '@heroicons/react/24/outline';
import { guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { actionBadgeClasses, formatNumber, humanizeAction } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';

export function MemberLookupTab({
  memberSearch,
  onMemberSearchChange,
  memberRole,
  onMemberRoleChange,
  roles,
  members,
  onOpenDossier,
}) {
  const { guildId } = useGuildMetadata();
  return (
    <div className="space-y-4">
      <div className="rounded-xl bg-indigo-950/40 border border-indigo-500/35 px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs">
        <p className="text-indigo-100">
          Looking for full server search, community statistics, bulk role actions, or CSV exports?
        </p>
        <Link
          to={guildPath(guildId, '/members')}
          className="font-semibold text-indigo-300 hover:text-indigo-200 hover:underline shrink-0"
        >
          Open Member Directory →
        </Link>
      </div>
      <div className="flex flex-wrap gap-2.5 bg-gray-800 border border-gray-700 rounded-xl p-3.5">
        <div className="relative flex-1 min-w-[220px]">
          <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-2.5" />
          <input
            type="text"
            value={memberSearch}
            onChange={(e) => onMemberSearchChange(e.target.value)}
            aria-label="Search server members"
            placeholder="Search members by nickname, username, or ID..."
            className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-900 border border-gray-700 text-sm text-white placeholder-gray-500"
          />
        </div>
        <select
          value={memberRole}
          onChange={(e) => onMemberRoleChange(e.target.value)}
          aria-label="Filter members by role"
          className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white min-w-[180px]"
        >
          <option value="">All Roles</option>
          {roles.map((r) => (
            <option key={r.id} value={r.id}>
              @{r.name}
            </option>
          ))}
        </select>
      </div>

      <div className="rounded-xl bg-gray-800 border border-gray-700 divide-y divide-gray-700/70">
        {members.length === 0 ? (
          <p className="p-8 text-center text-sm text-gray-400">
            No server members matched that search.
          </p>
        ) : (
          members.map((m) => (
            <div
              key={m.id}
              className="px-4 py-3 flex items-center justify-between gap-3 hover:bg-gray-700/40"
            >
              <div className="flex items-center gap-3 min-w-0">
                <img
                  src={m.avatar_url}
                  alt={m.display_name}
                  className="h-9 w-9 rounded-full border border-gray-600"
                />
                <div className="min-w-0">
                  <p className="text-sm font-semibold text-white truncate">{m.display_name}</p>
                  <p className="text-xs text-gray-400">
                    @{m.username}
                    {m.communication_disabled_until && (
                      <span className="ml-2 text-orange-300 font-medium">Timed Out</span>
                    )}
                  </p>
                </div>
              </div>
              <button
                type="button"
                onClick={() => onOpenDossier(m.id, m.display_name)}
                className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white shrink-0"
              >
                Open Dossier
              </button>
            </div>
          ))
        )}
      </div>
    </div>
  );
}

export function ModerationLogsTab({
  logData,
  logAction,
  setLogAction,
  logSearch,
  setLogSearch,
  logFrom,
  setLogFrom,
  logTo,
  setLogTo,
  logDisciplinary,
  setLogDisciplinary,
  logOffset,
  setLogOffset,
  pageSize,
  onOpenDossier,
  onInspectCase,
}) {
  return (
    <div className="space-y-4">
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2.5 bg-gray-800 border border-gray-700 rounded-xl p-3.5">
        <select
          value={logAction}
          onChange={(e) => {
            setLogAction(e.target.value);
            setLogOffset(0);
          }}
          aria-label="Filter log action"
          className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
        >
          <option value="">All Actions</option>
          {(logData?.available_actions || []).map((a) => (
            <option key={a} value={a}>
              {humanizeAction(a)}
            </option>
          ))}
        </select>
        <input
          type="text"
          value={logSearch}
          onChange={(e) => {
            setLogSearch(e.target.value);
            setLogOffset(0);
          }}
          aria-label="Search moderation log details"
          placeholder="Search details..."
          className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white placeholder-gray-500"
        />
        <label className="flex items-center gap-1.5 text-xs text-gray-400">
          <span className="shrink-0">From</span>
          <input
            type="date"
            value={logFrom}
            onChange={(e) => {
              setLogFrom(e.target.value);
              setLogOffset(0);
            }}
            aria-label="From date"
            className="flex-1 min-w-0 rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-2 text-xs text-white"
          />
        </label>
        <label className="flex items-center gap-1.5 text-xs text-gray-400">
          <span className="shrink-0">To</span>
          <input
            type="date"
            value={logTo}
            onChange={(e) => {
              setLogTo(e.target.value);
              setLogOffset(0);
            }}
            aria-label="To date"
            className="flex-1 min-w-0 rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-2 text-xs text-white"
          />
        </label>
        <label className="flex items-center gap-2 text-xs text-gray-200 px-2 cursor-pointer">
          <input
            type="checkbox"
            checked={logDisciplinary}
            onChange={(e) => {
              setLogDisciplinary(e.target.checked);
              setLogOffset(0);
            }}
            className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
          />
          Disciplinary only
        </label>
      </div>

      <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
        {!logData ? (
          <p className="p-6 text-sm text-gray-400">Loading moderation log...</p>
        ) : logData.logs.length === 0 ? (
          <p className="p-8 text-center text-sm text-gray-400">No log entries match those filters.</p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
              <tr>
                <th className="py-3 px-4">Case / Action</th>
                <th className="py-3 px-4">Target</th>
                <th className="py-3 px-4">Details</th>
                <th className="py-3 px-4">Staff</th>
                <th className="py-3 px-4 text-right">When</th>
                <th className="py-3 px-4 text-right">Case</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-700/70">
              {logData.logs.map((row) => (
                <tr key={row.id} className={`hover:bg-gray-700/40 ${row.voided_at ? 'opacity-70' : ''}`}>
                  <td className="py-3 px-4 whitespace-nowrap">
                    <div className="flex items-center gap-1.5">
                      <span className="font-mono text-[11px] text-gray-400">#{row.id}</span>
                      <span
                        className={`px-2 py-0.5 rounded-full text-xs font-medium ${actionBadgeClasses(row.action)}`}
                      >
                        {humanizeAction(row.action)}
                      </span>
                      {row.voided_at && (
                        <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-rose-500/20 text-rose-300 border border-rose-500/40">
                          VOIDED
                        </span>
                      )}
                    </div>
                  </td>
                  <td className="py-3 px-4 whitespace-nowrap">
                    {row.target_user_id ? (
                      <button
                        type="button"
                        onClick={() => onOpenDossier(row.target_user_id, row.target_user_name)}
                        className="text-indigo-300 hover:underline font-medium"
                      >
                        {row.target_user_name || 'Member'}
                      </button>
                    ) : (
                      <span className="text-gray-300">{row.channel_name || 'Server'}</span>
                    )}
                  </td>
                  <td className="py-3 px-4 text-xs text-gray-300 max-w-md break-words">
                    {row.reason || 'No note added'}
                  </td>
                  <td className="py-3 px-4 text-xs text-gray-400 whitespace-nowrap">
                    {row.moderator_name}
                  </td>
                  <td className="py-3 px-4 text-xs text-gray-400 text-right whitespace-nowrap">
                    <TimeDisplay value={row.created_at} />
                  </td>
                  <td className="py-3 px-4 text-right whitespace-nowrap">
                    {onInspectCase && (
                      <button
                        type="button"
                        onClick={() => onInspectCase(row.id)}
                        className="rounded-lg bg-gray-700 hover:bg-gray-600 px-2.5 py-1 text-xs font-semibold text-gray-100"
                      >
                        Inspect
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      {logData && (logOffset > 0 || logData.total_count > pageSize) && (
        <div className="flex items-center justify-between text-xs text-gray-400">
          <span>
            {logData.total_count === 0
              ? 'No matching entries'
              : `Showing ${Math.min(logOffset + 1, logData.total_count)} to ${Math.min(
                  logOffset + pageSize,
                  logData.total_count
                )} of ${formatNumber(logData.total_count)}`}
          </span>
          <div className="flex gap-2">
            <button
              type="button"
              disabled={logOffset === 0}
              onClick={() => setLogOffset((o) => Math.max(0, o - pageSize))}
              className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
            >
              Previous
            </button>
            <button
              type="button"
              disabled={logOffset + pageSize >= logData.total_count}
              onClick={() => setLogOffset((o) => o + pageSize)}
              className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
            >
              Next
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export function ChannelLocksTab({ locks, onUnlock }) {
  return (
    <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
      {(locks || []).length === 0 ? (
        <div className="p-8 text-center text-sm text-gray-400">
          No channels are locked right now. Channels locked with <code>/lock</code> appear here so
          staff can unlock them anytime.
        </div>
      ) : (
        <table className="w-full text-left text-sm">
          <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
            <tr>
              <th className="py-3 px-4">Channel</th>
              <th className="py-3 px-4">Locked By</th>
              <th className="py-3 px-4">Locked</th>
              <th className="py-3 px-4 text-right">Action</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-700/70">
            {locks.map((lock) => (
              <tr key={lock.channel_id} className="hover:bg-gray-700/40">
                <td className="py-3 px-4 font-semibold text-white">{lock.channel_name}</td>
                <td className="py-3 px-4 text-xs text-gray-300">{lock.locked_by_name}</td>
                <td className="py-3 px-4 text-xs text-gray-400">
                  <TimeDisplay value={lock.locked_at} />
                </td>
                <td className="py-3 px-4 text-right">
                  <button
                    type="button"
                    onClick={() => onUnlock(lock)}
                    className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white"
                  >
                    <LockOpenIcon className="h-4 w-4" />
                    Unlock Channel
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

export function BannedUsersTab({
  bansData,
  banSearch,
  onBanSearchChange,
  onOpenDossier,
  onUnban,
}) {
  const bans = bansData?.bans || [];
  const canUnban = Boolean(bansData?.can_unban);

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap gap-2.5 bg-gray-800 border border-gray-700 rounded-xl p-3.5">
        <div className="relative flex-1 min-w-[220px]">
          <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-2.5" />
          <input
            type="text"
            value={banSearch}
            onChange={(e) => onBanSearchChange(e.target.value)}
            aria-label="Search banned users"
            placeholder="Search banned users by name, user ID, or ban reason..."
            className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-900 border border-gray-700 text-sm text-white placeholder-gray-500"
          />
        </div>
      </div>

      <div className="rounded-xl bg-gray-800 border border-gray-700 divide-y divide-gray-700/70">
        {!bansData ? (
          <p className="p-6 text-sm text-gray-400">Loading server ban list...</p>
        ) : !bansData.bot_connected ? (
          <p className="p-8 text-center text-sm text-gray-400">
            Bot must be connected to Discord to inspect the server ban list.
          </p>
        ) : bans.length === 0 ? (
          <p className="p-8 text-center text-sm text-gray-400">
            {banSearch.trim() ? 'No banned users matched that search.' : 'No users are currently banned.'}
          </p>
        ) : (
          bans.map((b) => (
            <div
              key={b.user_id}
              className="px-4 py-3 flex items-center justify-between gap-3 hover:bg-gray-700/40"
            >
              <div className="flex items-center gap-3 min-w-0">
                <img
                  src={b.avatar_url}
                  alt={b.display_name}
                  className="h-9 w-9 rounded-full border border-red-700/70 shrink-0"
                />
                <div className="min-w-0">
                  <p className="text-sm font-semibold text-white truncate">{b.display_name}</p>
                  <p className="text-xs text-gray-400">
                    @{b.username} · <span className="font-mono text-[11px]">{b.user_id}</span>
                  </p>
                  {b.reason && (
                    <p className="text-xs text-red-200/80 mt-0.5 break-words">{b.reason}</p>
                  )}
                </div>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                <button
                  type="button"
                  onClick={() => onOpenDossier(b.user_id, b.display_name)}
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-gray-700 hover:bg-gray-600 text-white"
                >
                  Dossier
                </button>
                {canUnban && (
                  <button
                    type="button"
                    onClick={() => onUnban(b)}
                    className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white"
                  >
                    Unban
                  </button>
                )}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
