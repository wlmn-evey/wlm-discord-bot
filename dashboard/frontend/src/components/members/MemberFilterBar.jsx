import React from 'react';
import {
  ArrowsUpDownIcon,
  FunnelIcon,
  MagnifyingGlassIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { formatNumber } from '../../utils/format';

function buildQuickChips(stats, canModerate) {
  const onlineAny =
    (stats?.presence?.online || 0) + (stats?.presence?.idle || 0) + (stats?.presence?.dnd || 0);

  const chips = [
    { id: 'all', label: 'All Members', count: stats?.human_members },
    { id: 'online', label: 'Online', count: onlineAny },
    { id: 'staff', label: 'Staff', count: stats?.staff?.total },
    { id: 'waiting_room', label: 'Waiting Room', count: stats?.onboarding?.waiting_room },
    { id: 'new_in_town', label: 'New In Town', count: stats?.onboarding?.new_in_town },
    {
      id: 'ready_to_graduate',
      label: 'Ready to Graduate',
      count: stats?.onboarding?.ready_for_graduation,
    },
    {
      id: 'pronoun_missing',
      label: 'Missing Pronouns',
      count: stats?.onboarding?.pronoun_missing,
    },
    { id: 'boosters', label: 'Boosters', count: stats?.onboarding?.boosters },
    { id: 'new_joins_7d', label: 'Joined <7d', count: stats?.engagement?.joined_7d },
    {
      id: 'new_accounts_14d',
      label: 'New Accts <14d',
      count: stats?.engagement?.new_accounts_14d,
    },
    { id: 'inactive_30d', label: 'Inactive 30d+', count: stats?.engagement?.inactive_30d },
  ];

  if (canModerate) {
    chips.push(
      { id: 'timed_out', label: 'Timed Out', count: stats?.moderation?.timed_out },
      {
        id: 'warned',
        label: 'Active Warnings',
        count: stats?.moderation?.members_with_active_warnings,
      },
      { id: 'noted', label: 'Has Notes', count: stats?.moderation?.members_with_notes },
      { id: 'splatted', label: '🍅 Splatted', count: stats?.moderation?.splatted }
    );
  }

  chips.push({ id: 'bots', label: 'Bots', count: stats?.bot_count });
  return chips;
}

function MemberFilterBar({
  search,
  onSearchChange,
  status,
  onStatusChange,
  roleId,
  onRoleIdChange,
  presence,
  onPresenceChange,
  includeBots,
  onIncludeBotsChange,
  sort,
  onSortChange,
  dir,
  onToggleDir,
  roles,
  stats,
  canModerate,
  hasActiveFilters,
  onReset,
}) {
  const chips = buildQuickChips(stats, canModerate);

  return (
    <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3.5">
      {/* Search + Primary Dropdowns */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-2.5">
        <div className="relative lg:col-span-5">
          <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-2.5 pointer-events-none" />
          <input
            type="text"
            value={search}
            onChange={(e) => onSearchChange(e.target.value)}
            aria-label="Search server members"
            placeholder="Search by display name, @username, nickname, ID, or role..."
            className="w-full pl-9 pr-8 py-2 rounded-lg bg-gray-900 border border-gray-700 text-sm text-white placeholder-gray-500 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
          />
          {search && (
            <button
              type="button"
              onClick={() => onSearchChange('')}
              aria-label="Clear search"
              className="absolute right-2.5 top-2.5 text-gray-400 hover:text-white"
            >
              <XMarkIcon className="h-4 w-4" />
            </button>
          )}
        </div>

        <select
          value={roleId}
          onChange={(e) => onRoleIdChange(e.target.value)}
          aria-label="Filter by role"
          className="lg:col-span-3 rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
        >
          <option value="">All Roles</option>
          <option value="none">No Roles (@everyone only)</option>
          {(roles || []).map((r) => (
            <option key={r.id} value={r.id}>
              @{r.name}
            </option>
          ))}
        </select>

        <select
          value={presence}
          onChange={(e) => onPresenceChange(e.target.value)}
          aria-label="Filter by presence"
          className="lg:col-span-2 rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
        >
          <option value="all">Any Presence</option>
          <option value="online">🟢 Online</option>
          <option value="idle">🟠 Idle</option>
          <option value="dnd">🔴 Do Not Disturb</option>
          <option value="offline">⚪ Offline</option>
        </select>

        <div className="lg:col-span-2 flex gap-1.5">
          <select
            value={sort}
            onChange={(e) => onSortChange(e.target.value)}
            aria-label="Sort members by"
            className="flex-1 min-w-0 rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-2 text-xs text-white"
          >
            <option value="display_name">Name</option>
            <option value="joined_at">Join Date</option>
            <option value="account_created_at">Account Age</option>
            <option value="xp">Level &amp; XP</option>
            <option value="messages">Messages</option>
            <option value="last_active">Last Active</option>
            <option value="coins">Tomato Coins</option>
            <option value="roles_count">Role Count</option>
            {canModerate && <option value="warnings">Warnings</option>}
          </select>
          <button
            type="button"
            onClick={onToggleDir}
            title={dir === 'asc' ? 'Ascending (click to flip)' : 'Descending (click to flip)'}
            aria-label={`Sort direction: ${dir === 'asc' ? 'ascending' : 'descending'}`}
            className="px-2.5 py-2 rounded-lg bg-gray-900 border border-gray-700 hover:bg-gray-700 text-gray-200 text-xs font-semibold inline-flex items-center gap-1 shrink-0"
          >
            <ArrowsUpDownIcon className="h-3.5 w-3.5" />
            {dir === 'asc' ? 'Asc' : 'Desc'}
          </button>
        </div>
      </div>

      {/* Smart Filter Chips */}
      <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Quick member filters">
        <span className="inline-flex items-center gap-1 text-[11px] font-medium text-gray-400 mr-1">
          <FunnelIcon className="h-3.5 w-3.5" />
          Quick Views:
        </span>
        {chips.map((chip) => {
          const active = status === chip.id;
          return (
            <button
              key={chip.id}
              type="button"
              onClick={() => onStatusChange(chip.id)}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs font-medium border transition ${
                active
                  ? 'bg-indigo-600 text-on-accent border-indigo-500 shadow-xs'
                  : 'bg-gray-900/80 text-gray-300 border-gray-700 hover:border-gray-500 hover:text-white'
              }`}
            >
              <span>{chip.label}</span>
              {chip.count !== undefined && chip.count !== null && (
                <span
                  className={`px-1.5 py-0.2 rounded-full text-[10px] tabular-nums ${
                    active ? 'bg-indigo-500/80 text-on-accent' : 'bg-gray-800 text-gray-400'
                  }`}
                >
                  {formatNumber(chip.count)}
                </span>
              )}
            </button>
          );
        })}
      </div>

      {/* Secondary Footer Strip */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 border-t border-gray-700/60 text-xs">
        <label className="inline-flex items-center gap-2 text-gray-300 cursor-pointer select-none">
          <input
            type="checkbox"
            checked={includeBots || status === 'bots'}
            disabled={status === 'bots'}
            onChange={(e) => onIncludeBotsChange(e.target.checked)}
            className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
          />
          Include bot accounts in results
        </label>

        {hasActiveFilters && (
          <button
            type="button"
            onClick={onReset}
            className="text-xs font-medium text-indigo-300 hover:text-indigo-200 hover:underline"
          >
            Reset all filters
          </button>
        )}
      </div>
    </div>
  );
}

export default MemberFilterBar;
