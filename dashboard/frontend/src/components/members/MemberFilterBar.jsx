import React, { useState } from 'react';
import {
  ArrowsUpDownIcon,
  MagnifyingGlassIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { formatNumber, resolveServerLabels } from '../../utils/format';
import { useGuildMetadata } from '../../context/GuildMetadataContext';

function buildQuickChips(stats, canModerate, labels) {
  const onlineAny =
    (stats?.presence?.online || 0) + (stats?.presence?.idle || 0) + (stats?.presence?.dnd || 0);

  const chips = [
    { id: 'all', label: 'All Members', count: stats?.human_members },
    { id: 'online', label: 'Online', count: onlineAny },
    { id: 'staff', label: 'Staff', count: stats?.staff?.total },
    { id: 'waiting_room', label: labels?.waitingRoomRole || 'Waiting Room', count: stats?.onboarding?.waiting_room },
    { id: 'new_in_town', label: labels?.newcomerRole || 'Newcomer Role', count: stats?.onboarding?.new_in_town },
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
    { id: 'activity_unknown', label: 'Activity unknown', count: stats?.engagement?.activity_unknown },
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
      { id: 'splatted', label: 'Splatted', count: stats?.moderation?.splatted }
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
  const guildMeta = useGuildMetadata();
  const labels = resolveServerLabels({ guildMeta, roles });
  const chips = buildQuickChips(stats, canModerate, labels);
  const [allViews, setAllViews] = useState(false);
  const visibleChips = allViews
    ? chips
    : chips.filter((chip) => ['all', 'waiting_room', 'ready_to_graduate', status].includes(chip.id));

  return (
    <div className="px-5 sm:px-6 py-4 bg-canvas/50 space-y-3.5">
      {/* Search + Primary Dropdowns */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-2.5">
        <div className="relative lg:col-span-5">
          <MagnifyingGlassIcon
            className="h-4 w-4 text-ink-muted absolute left-3 top-3.5 pointer-events-none"
            aria-hidden="true"
          />
          <input
            type="text"
            value={search}
            onChange={(e) => onSearchChange(e.target.value)}
            aria-label="Search server members"
            placeholder="Name, @username, ID or role"
            className="w-full min-h-11 pl-9 pr-11 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted"
          />
          {search && (
            <button
              type="button"
              onClick={() => onSearchChange('')}
              aria-label="Clear search"
              className="absolute right-0 top-0 h-11 w-11 inline-flex justify-center items-center text-ink-muted hover:text-ink"
            >
              <XMarkIcon className="h-4 w-4" aria-hidden="true" />
            </button>
          )}
        </div>

        <select
          value={roleId}
          onChange={(e) => onRoleIdChange(e.target.value)}
          aria-label="Filter by role"
          className="lg:col-span-3 min-h-11 min-w-0 rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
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
          className="lg:col-span-2 min-h-11 min-w-0 rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
        >
          <option value="all">Any Presence</option>
          <option value="online">Online</option>
          <option value="idle">Idle</option>
          <option value="dnd">Do Not Disturb</option>
          <option value="offline">Offline</option>
        </select>

        <div className="lg:col-span-2 min-h-11 flex gap-1.5">
          <select
            value={sort}
            onChange={(e) => onSortChange(e.target.value)}
            aria-label="Sort members by"
            className="flex-1 min-w-0 rounded-lg bg-card border border-line px-2.5 py-2 text-xs text-ink"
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
            className="px-2.5 py-2 rounded-lg bg-card border border-line hover:bg-hover text-ink text-xs font-mono font-semibold inline-flex items-center gap-1 shrink-0"
          >
            <ArrowsUpDownIcon className="h-3.5 w-3.5" aria-hidden="true" />
            {dir === 'asc' ? 'Asc' : 'Desc'}
          </button>
        </div>
      </div>

      {/* Smart Filter Chips */}
      <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Quick member filters">
        <span className="font-mono text-[11px] font-bold uppercase tracking-wider text-ink-muted mr-1">
          Views:
        </span>
        {visibleChips.map((chip) => {
          const active = status === chip.id;
          return (
            <button
              key={chip.id}
              type="button"
              aria-pressed={active}
              onClick={() => onStatusChange(chip.id)}
              className={`min-h-11 inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs font-semibold border transition-colors ${
                active
                  ? 'bg-accent text-on-accent border-accent'
                  : 'bg-card text-ink-secondary border-line hover:border-line-strong hover:text-ink'
              }`}
            >
              <span>{chip.label}</span>
              {chip.count !== undefined && chip.count !== null && (
                <span
                  className={`font-mono text-[11px] tabular-nums ${
                    active ? 'opacity-90' : 'text-ink-muted'
                  }`}
                >
                  {formatNumber(chip.count)}
                </span>
              )}
            </button>
          );
        })}
        <button
          type="button"
          aria-expanded={allViews}
          onClick={() => setAllViews((open) => !open)}
          className="min-h-11 px-2 text-xs font-semibold text-accent-ink hover:underline"
        >
          {allViews ? 'Fewer views' : 'More views'}
        </button>
      </div>

      {/* Secondary Footer Strip */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-line/70 text-xs">
        <label className="inline-flex items-center gap-2 text-ink-secondary cursor-pointer select-none">
          <input
            type="checkbox"
            checked={includeBots || status === 'bots'}
            disabled={status === 'bots'}
            onChange={(e) => onIncludeBotsChange(e.target.checked)}
            className="rounded border-line-strong accent-accent"
          />
          Include bot accounts in results
        </label>

        {hasActiveFilters && (
          <button
            type="button"
            onClick={onReset}
            className="text-xs font-semibold text-accent-ink hover:underline"
          >
            Reset all filters
          </button>
        )}
      </div>
    </div>
  );
}

export default MemberFilterBar;
