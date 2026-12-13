import React from 'react';
import { Link } from 'react-router-dom';
import { LockOpenIcon, MagnifyingGlassIcon } from '@heroicons/react/24/outline';
import { guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { actionBadgeClasses, formatNumber, humanizeAction } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';

export function MemberLookupTab({
  queueState,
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
    <div className="divide-y divide-line bg-card">
      <div className="bg-accent-soft/65 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-2 text-xs">
        <p className="text-ink">
          Looking for full server search, community statistics, bulk role actions, or CSV exports?
        </p>
        <Link
          to={guildPath(guildId, '/members')}
          className="font-semibold text-accent-ink hover:underline shrink-0"
        >
          Open Member Directory →
        </Link>
      </div>
      <div className="flex flex-wrap gap-2.5 bg-inset/40 px-4 sm:px-5 py-3.5">
        <div className="relative flex-1 min-w-[220px]">
          <MagnifyingGlassIcon
            className="h-4 w-4 text-ink-muted absolute left-3 top-2.5"
            aria-hidden="true"
          />
          <input
            type="text"
            value={memberSearch}
            onChange={(e) => onMemberSearchChange(e.target.value)}
            aria-label="Search server members"
            placeholder="Search members by nickname, username, or ID..."
            className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
        <select
          value={memberRole}
          onChange={(e) => onMemberRoleChange(e.target.value)}
          aria-label="Filter members by role"
          className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink min-w-[180px]"
        >
          <option value="">All Roles</option>
          {roles.map((r) => (
            <option key={r.id} value={r.id}>
              @{r.name}
            </option>
          ))}
        </select>
      </div>

      <div className="divide-y divide-line bg-card">
        {queueState || (!members ? null : members.length === 0 ? (
          <p className="p-8 text-center text-sm text-ink-muted">
            No server members matched that search.
          </p>
        ) : (
          members.map((m) => (
            <div
              key={m.id}
              className="px-4 sm:px-5 py-3 flex items-center justify-between gap-3 hover:bg-hover/60 transition-colors"
            >
              <div className="flex items-center gap-3 min-w-0">
                <img
                  src={m.avatar_url}
                  alt={m.display_name}
                  className="h-9 w-9 rounded-full border border-line"
                />
                <div className="min-w-0">
                  <p className="text-sm font-semibold text-ink truncate">{m.display_name}</p>
                  <p className="text-xs text-ink-muted">
                    @{m.username}
                    {m.communication_disabled_until && (
                      <span className="ml-2 text-ochre-ink font-semibold">Timed Out</span>
                    )}
                  </p>
                </div>
              </div>
              <button
                type="button"
                onClick={() => onOpenDossier(m.id, m.display_name)}
                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent shrink-0"
              >
                Open Dossier
              </button>
            </div>
          ))
        ))}
      </div>
    </div>
  );
}

export function ModerationLogsTab({
  queueState,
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
    <div className="divide-y divide-line bg-card">
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2.5 bg-inset/40 px-4 sm:px-5 py-3.5">
        <select
          value={logAction}
          onChange={(e) => {
            setLogAction(e.target.value);
            setLogOffset(0);
          }}
          aria-label="Filter log action"
          className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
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
          className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
        />
        <label className="flex items-center gap-1.5 text-xs text-ink-muted">
          <span className="shrink-0">From</span>
          <input
            type="date"
            value={logFrom}
            onChange={(e) => {
              setLogFrom(e.target.value);
              setLogOffset(0);
            }}
            aria-label="From date"
            className="flex-1 min-w-0 rounded-lg bg-card border border-line px-2.5 py-2 text-xs text-ink"
          />
        </label>
        <label className="flex items-center gap-1.5 text-xs text-ink-muted">
          <span className="shrink-0">To</span>
          <input
            type="date"
            value={logTo}
            onChange={(e) => {
              setLogTo(e.target.value);
              setLogOffset(0);
            }}
            aria-label="To date"
            className="flex-1 min-w-0 rounded-lg bg-card border border-line px-2.5 py-2 text-xs text-ink"
          />
        </label>
        <label className="flex items-center gap-2 text-xs text-ink px-2 cursor-pointer">
          <input
            type="checkbox"
            checked={logDisciplinary}
            onChange={(e) => {
              setLogDisciplinary(e.target.checked);
              setLogOffset(0);
            }}
            className="rounded border-line bg-card accent-accent"
          />
          Disciplinary only
        </label>
      </div>

      <div className="overflow-x-auto bg-card">
        {!logData ? (
          queueState || <p className="p-6 text-sm text-ink-muted">Loading moderation log...</p>
        ) : logData.logs.length === 0 ? (
          <p className="p-8 text-center text-sm text-ink-muted">No log entries match those filters.</p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
              <tr>
                <th className="py-3 px-4">Case / Action</th>
                <th className="py-3 px-4">Target</th>
                <th className="py-3 px-4">Details</th>
                <th className="py-3 px-4">Staff</th>
                <th className="py-3 px-4 text-right">When</th>
                <th className="py-3 px-4 text-right">Case</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {logData.logs.map((row) => (
                <tr
                  key={row.id}
                  className={`hover:bg-hover/60 transition-colors ${row.voided_at ? 'opacity-65' : ''}`}
                >
                  <td className="py-3 px-4 whitespace-nowrap">
                    <div className="flex items-center gap-1.5">
                      <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                        #{row.id}
                      </span>
                      <span
                        className={`px-2 py-0.5 rounded-md text-xs font-medium ${actionBadgeClasses(row.action)}`}
                      >
                        {humanizeAction(row.action)}
                      </span>
                      {row.voided_at && (
                        <span className="px-1.5 py-0.5 rounded font-mono text-[11px] font-bold bg-clay-bg text-clay-ink border border-clay-border">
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
                        className="text-accent-ink hover:underline font-semibold"
                      >
                        {row.target_user_name || 'Member'}
                      </button>
                    ) : (
                      <span className="text-ink-secondary">{row.channel_name || 'Server'}</span>
                    )}
                  </td>
                  <td className="py-3 px-4 text-xs text-ink-secondary max-w-md break-words">
                    {row.reason || 'No note added'}
                  </td>
                  <td className="py-3 px-4 text-xs text-ink-muted whitespace-nowrap">
                    {row.moderator_name}
                  </td>
                  <td className="py-3 px-4 text-xs text-ink-muted text-right whitespace-nowrap">
                    <TimeDisplay value={row.created_at} />
                  </td>
                  <td className="py-3 px-4 text-right whitespace-nowrap">
                    {onInspectCase && (
                      <button
                        type="button"
                        onClick={() => onInspectCase(row.id)}
                        className="wlm-pressable rounded-lg bg-canvas hover:bg-hover border border-line px-2.5 py-1 text-xs font-semibold text-ink"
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
        <div className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
          <span className="font-mono tabular-nums">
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
              className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
            >
              Previous
            </button>
            <button
              type="button"
              disabled={logOffset + pageSize >= logData.total_count}
              onClick={() => setLogOffset((o) => o + pageSize)}
              className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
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
    <div className="bg-card overflow-x-auto">
      {(locks || []).length === 0 ? (
        <div className="p-8 text-center text-sm text-ink-muted">
          No channels are locked right now. Channels locked with{' '}
          <code className="font-mono text-ink">/lock</code> appear here so staff can unlock them anytime.
        </div>
      ) : (
        <table className="w-full text-left text-sm">
          <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
            <tr>
              <th className="py-3 px-4">Channel</th>
              <th className="py-3 px-4">Locked By</th>
              <th className="py-3 px-4">Locked</th>
              <th className="py-3 px-4 text-right">Action</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {locks.map((lock) => (
              <tr key={lock.channel_id} className="hover:bg-hover/60 transition-colors">
                <td className="py-3 px-4 font-semibold text-ink">{lock.channel_name}</td>
                <td className="py-3 px-4 text-xs text-ink-secondary">{lock.locked_by_name}</td>
                <td className="py-3 px-4 text-xs text-ink-muted">
                  <TimeDisplay value={lock.locked_at} />
                </td>
                <td className="py-3 px-4 text-right">
                  <button
                    type="button"
                    onClick={() => onUnlock(lock)}
                    className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
                  >
                    <LockOpenIcon className="h-4 w-4" aria-hidden="true" />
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
  queueState,
  bansData,
  banSearch,
  onBanSearchChange,
  onOpenDossier,
  onUnban,
}) {
  const bans = bansData?.bans || [];
  const canUnban = Boolean(bansData?.can_unban);

  return (
    <div className="divide-y divide-line bg-card">
      <div className="flex flex-wrap gap-2.5 bg-inset/40 px-4 sm:px-5 py-3.5">
        <div className="relative flex-1 min-w-[220px]">
          <MagnifyingGlassIcon
            className="h-4 w-4 text-ink-muted absolute left-3 top-2.5"
            aria-hidden="true"
          />
          <input
            type="text"
            value={banSearch}
            onChange={(e) => onBanSearchChange(e.target.value)}
            aria-label="Search banned users"
            placeholder="Search banned users by name, user ID, or ban reason..."
            className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
      </div>

      <div className="divide-y divide-line bg-card">
        {!bansData ? (
          queueState || <p className="p-6 text-sm text-ink-muted">Loading server ban list...</p>
        ) : !bansData.bot_connected ? (
          <p className="p-8 text-center text-sm text-ink-muted">
            Bot must be connected to Discord to inspect the server ban list.
          </p>
        ) : bans.length === 0 ? (
          <p className="p-8 text-center text-sm text-ink-muted">
            {banSearch.trim() ? 'No banned users matched that search.' : 'No users are currently banned.'}
          </p>
        ) : (
          bans.map((b) => (
            <div
              key={b.user_id}
              className="px-4 sm:px-5 py-3 flex items-center justify-between gap-3 hover:bg-hover/60 transition-colors"
            >
              <div className="flex items-center gap-3 min-w-0">
                <img
                  src={b.avatar_url}
                  alt={b.display_name}
                  className="h-9 w-9 rounded-full border border-clay-border shrink-0"
                />
                <div className="min-w-0">
                  <p className="text-sm font-semibold text-ink truncate">{b.display_name}</p>
                  <p className="text-xs text-ink-muted">
                    @{b.username} · <span className="font-mono text-[11px]">{b.user_id}</span>
                  </p>
                  {b.reason && (
                    <p className="text-xs text-clay-ink mt-0.5 break-words">{b.reason}</p>
                  )}
                </div>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                <button
                  type="button"
                  onClick={() => onOpenDossier(b.user_id, b.display_name)}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                >
                  Dossier
                </button>
                {canUnban && (
                  <button
                    type="button"
                    onClick={() => onUnban(b)}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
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
