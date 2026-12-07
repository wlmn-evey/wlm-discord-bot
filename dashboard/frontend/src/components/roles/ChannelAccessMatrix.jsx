import React, { useMemo, useState } from 'react';
import {
  ChevronDownIcon,
  ChevronRightIcon,
  FunnelIcon,
  MagnifyingGlassIcon,
} from '@heroicons/react/24/outline';
import { ROLE_KIND_META, channelKindIcon, roleColorHex } from './permissionDefs';

const ROLE_FILTERS = [
  { id: 'all', label: 'All Roles' },
  { id: 'staff_bot', label: 'Staff & Bot' },
  { id: 'member_onboarding', label: 'Member & Onboarding' },
  { id: 'cosmetic', label: 'Cosmetic & Rewards' },
];

const CHANNEL_KIND_FILTERS = [
  { id: 'all', label: 'All Channels' },
  { id: 'text', label: 'Text & News' },
  { id: 'voice', label: 'Voice & Stage' },
  { id: 'forum', label: 'Forums' },
];

const ROLE_KIND_BADGE = {
  staff: 'bg-accent-soft text-accent-ink border-accent-border',
  bot: 'bg-sky-bg text-sky-ink border-sky-border',
  splatted: 'bg-clay-bg text-clay-ink border-clay-border',
  onboarding: 'bg-sky-bg text-sky-ink border-sky-border',
  reward: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  booster: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border',
  cosmetic: 'bg-sage-bg text-sage-ink border-sage-border',
  everyone: 'bg-inset text-ink-muted border-line',
};

function accessCellVisual(cell, channelKind) {
  if (!cell) {
    return {
      text: '-',
      cls: 'bg-inset/60 text-ink-muted border-line',
      title: 'No access data',
    };
  }
  const isVoiceLike = channelKind === 'voice' || channelKind === 'stage';
  if (cell.level === 'admin') {
    return {
      text: 'Admin',
      cls: 'bg-accent-soft text-accent-ink border-accent-border hover:bg-accent-soft-hover',
      title: 'Administrator bypass (full access)',
    };
  }
  if (cell.level === 'read_write') {
    return {
      text: channelKind === 'category' ? '✓ Access' : isVoiceLike ? '✓ Voice' : '✓ Chat',
      cls: 'bg-sage-bg text-sage-ink border-sage-border hover:opacity-90',
      title: isVoiceLike ? 'Can view, connect, and speak' : 'Can view and send messages',
    };
  }
  if (cell.level === 'read_only') {
    const label = isVoiceLike ? (cell.can_connect ? '🎧 Listen' : '👁 View') : '👁 Read';
    return {
      text: label,
      cls: 'bg-ochre-bg text-ochre-ink border-ochre-border hover:opacity-90',
      title: isVoiceLike
        ? cell.can_connect
          ? 'Can connect and listen (cannot speak)'
          : 'Can see channel only (cannot connect)'
        : 'Read-only (can view, cannot send messages)',
    };
  }
  return {
    text: '✕ None',
    cls: 'bg-inset/75 text-ink-muted border-line hover:bg-hover hover:text-ink',
    title: 'Cannot view this channel',
  };
}

export default function ChannelAccessMatrix({
  roles,
  channels,
  conflicts = [],
  focusedRoleId,
  onClearFocusedRole,
  focusedChannelId = null,
  onClearFocusedChannel,
  onSelectRoleHeader,
  onSelectCell,
}) {
  const [search, setSearch] = useState('');
  const [roleFilter, setRoleFilter] = useState('all');
  const [channelKindFilter, setChannelKindFilter] = useState('all');
  const [onlyOverwrites, setOnlyOverwrites] = useState(false);
  const [onlyRestricted, setOnlyRestricted] = useState(false);
  const [collapsedCategories, setCollapsedCategories] = useState(() => new Set());

  const cellConflictMap = useMemo(() => {
    const map = new Map();
    for (const c of conflicts) {
      if (!c.channel_id || c.severity === 'info') continue;
      for (const rid of c.role_ids || []) {
        const key = `${c.channel_id}:${rid}`;
        const prev = map.get(key);
        if (!prev || (prev.severity !== 'error' && c.severity === 'error')) {
          map.set(key, c);
        }
      }
    }
    return map;
  }, [conflicts]);

  const visibleRoles = useMemo(() => {
    if (focusedRoleId) {
      return roles.filter((r) => r.id === focusedRoleId || r.is_everyone);
    }
    if (roleFilter === 'all') return roles;
    if (roleFilter === 'staff_bot') {
      return roles.filter((r) => r.role_kind === 'staff' || r.role_kind === 'bot' || r.is_everyone);
    }
    if (roleFilter === 'member_onboarding') {
      return roles.filter((r) => r.role_kind === 'onboarding' || r.is_everyone);
    }
    if (roleFilter === 'cosmetic') {
      return roles.filter((r) =>
        ['splatted', 'cosmetic', 'reward', 'booster', 'everyone'].includes(r.role_kind)
      );
    }
    return roles;
  }, [roles, roleFilter, focusedRoleId]);

  const focusedChannel = useMemo(
    () => (focusedChannelId ? channels.find((c) => c.id === focusedChannelId) || null : null),
    [channels, focusedChannelId]
  );

  // Group channels by category while preserving Discord order
  const groupedSections = useMemo(() => {
    const q = search.trim().toLowerCase();
    const categoriesById = new Map();
    const uncategorized = [];
    const byParent = new Map();

    for (const ch of channels) {
      if (ch.kind === 'category') {
        categoriesById.set(ch.id, ch);
        if (!byParent.has(ch.id)) byParent.set(ch.id, []);
      }
    }

    const matchesFocusedChannel = (ch) => {
      if (!focusedChannelId) return true;
      if (ch.id === focusedChannelId) return true;
      if (focusedChannel?.kind === 'category' && ch.parent_id === focusedChannelId) {
        return true;
      }
      return false;
    };

    const matchesChannel = (ch) => {
      if (!matchesFocusedChannel(ch)) return false;
      if (
        q &&
        !ch.name.toLowerCase().includes(q) &&
        !(ch.parent_name || '').toLowerCase().includes(q)
      ) {
        return false;
      }
      if (channelKindFilter === 'text' && !['text', 'news'].includes(ch.kind)) return false;
      if (channelKindFilter === 'voice' && !['voice', 'stage'].includes(ch.kind)) return false;
      if (channelKindFilter === 'forum' && ch.kind !== 'forum') return false;
      if (onlyOverwrites) {
        const hasAny = visibleRoles.some((r) => ch.access?.[r.id]?.has_explicit_overwrite);
        if (!hasAny) return false;
      }
      if (onlyRestricted) {
        const hasRestriction = visibleRoles.some((r) => {
          const lvl = ch.access?.[r.id]?.level;
          return lvl === 'none' || lvl === 'read_only';
        });
        if (!hasRestriction) return false;
      }
      return true;
    };

    for (const ch of channels) {
      if (ch.kind === 'category') continue;
      if (!matchesChannel(ch)) continue;
      if (ch.parent_id && byParent.has(ch.parent_id)) {
        byParent.get(ch.parent_id).push(ch);
      } else {
        uncategorized.push(ch);
      }
    }

    const sections = [];
    if (uncategorized.length > 0) {
      sections.push({
        id: '__uncategorized__',
        category: null,
        name: 'Top-Level Channels',
        items: uncategorized,
      });
    }
    for (const ch of channels) {
      if (ch.kind !== 'category') continue;
      const items = byParent.get(ch.id) || [];
      const isFocusedCat = Boolean(focusedChannelId && ch.id === focusedChannelId);
      const catMatchesQuery = !q || ch.name.toLowerCase().includes(q);
      if (
        items.length > 0 ||
        isFocusedCat ||
        (!focusedChannelId &&
          channelKindFilter === 'all' &&
          !onlyOverwrites &&
          !onlyRestricted &&
          catMatchesQuery)
      ) {
        sections.push({
          id: ch.id,
          category: ch,
          name: ch.name,
          items,
        });
      }
    }
    return sections;
  }, [
    channels,
    visibleRoles,
    search,
    channelKindFilter,
    onlyOverwrites,
    onlyRestricted,
    focusedChannelId,
    focusedChannel,
  ]);

  const toggleCategory = (catId) => {
    setCollapsedCategories((prev) => {
      const next = new Set(prev);
      if (next.has(catId)) next.delete(catId);
      else next.add(catId);
      return next;
    });
  };

  const focusedRole = focusedRoleId ? roles.find((r) => r.id === focusedRoleId) || null : null;

  return (
    <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
      {/* Filter & Search Toolbar */}
      <div className="bg-inset/40 px-4 sm:px-5 py-4 space-y-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="relative flex-1 min-w-[220px]">
            <MagnifyingGlassIcon
              className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              aria-hidden="true"
            />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              aria-label="Filter channels or categories"
              placeholder="Filter channels or categories..."
              className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <FunnelIcon className="h-4 w-4 text-ink-muted mr-0.5" aria-hidden="true" />
            {CHANNEL_KIND_FILTERS.map((opt) => (
              <button
                key={opt.id}
                type="button"
                onClick={() => setChannelKindFilter(opt.id)}
                className={`wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                  channelKindFilter === opt.id
                    ? 'bg-accent-soft text-accent-ink border-accent-border'
                    : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>

        {focusedChannelId && (
          <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 rounded-lg bg-accent-soft/75 border border-accent-border text-xs text-accent-ink">
            <span>
              {focusedChannel ? (
                <>
                  Focused on channel{' '}
                  <strong>
                    {focusedChannel.kind === 'category'
                      ? focusedChannel.name
                      : `#${focusedChannel.name}`}
                  </strong>
                  {focusedChannel.kind === 'category' ? ' (category and child channels)' : ''}
                </>
              ) : (
                <>
                  Focused channel ID <strong className="font-mono">{focusedChannelId}</strong> is
                  not visible to the bot or no longer exists.
                </>
              )}
            </span>
            <button
              type="button"
              onClick={() => onClearFocusedChannel?.()}
              className="underline hover:text-ink font-semibold"
            >
              Show all channels
            </button>
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3 pt-3 border-t border-line">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted mr-1">
              Roles
            </span>
            {focusedRole ? (
              <div className="inline-flex items-center gap-2 px-2.5 py-1 rounded-lg bg-accent-soft border border-accent-border text-xs text-accent-ink">
                <span>
                  Focused on <strong>@{focusedRole.name}</strong> (+ @everyone)
                </span>
                <button
                  type="button"
                  onClick={onClearFocusedRole}
                  className="underline hover:text-ink font-semibold"
                >
                  Show all
                </button>
              </div>
            ) : (
              ROLE_FILTERS.map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => setRoleFilter(opt.id)}
                  className={`wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold border transition-colors ${
                    roleFilter === opt.id
                      ? 'bg-accent-soft text-accent-ink border-accent-border'
                      : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
                  }`}
                >
                  {opt.label}
                </button>
              ))
            )}
          </div>

          <div className="flex flex-wrap items-center gap-4 text-xs text-ink-secondary">
            <label className="inline-flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                checked={onlyOverwrites}
                onChange={(e) => setOnlyOverwrites(e.target.checked)}
                className="rounded border-line-strong bg-card accent-accent"
              />
              Explicit overwrites only
            </label>
            <label className="inline-flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                checked={onlyRestricted}
                onChange={(e) => setOnlyRestricted(e.target.checked)}
                className="rounded border-line-strong bg-card accent-accent"
              />
              Hidden / read-only channels
            </label>
          </div>
        </div>
      </div>

      {/* Legend Strip */}
      <div className="bg-canvas/75 px-4 sm:px-5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-ink-muted">
        <div className="flex flex-wrap items-center gap-3">
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-accent-soft text-accent-ink border border-accent-border font-semibold text-[11px]">
              Admin
            </span>
            Full bypass
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border font-semibold text-[11px]">
              ✓ Chat
            </span>
            View &amp; send / speak
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold text-[11px]">
              👁 Read
            </span>
            View only
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-inset text-ink-muted border border-line font-semibold text-[11px]">
              ✕ None
            </span>
            No access
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="w-2 h-2 rounded-full bg-accent inline-block" />
            Explicit channel overwrite
          </span>
          {cellConflictMap.size > 0 && (
            <span className="inline-flex items-center gap-1.5">
              <span className="w-2 h-2 rounded-full bg-clay-fill inline-block" />
              Permission conflict
            </span>
          )}
        </div>
        <span className="text-ink-muted">
          Click any cell to inspect or edit channel overwrites · Roles ordered highest → lowest
        </span>
      </div>

      {/* Matrix Table */}
      {groupedSections.length === 0 || visibleRoles.length === 0 ? (
        <div className="bg-card p-10 text-center text-sm text-ink-muted">
          No channels or roles match your current filter.
        </div>
      ) : (
        <div className="bg-card overflow-auto max-h-[68vh]">
          <table className="w-full border-collapse text-left">
            <thead>
              <tr className="bg-inset border-b border-line">
                <th
                  scope="col"
                  className="sticky top-0 left-0 z-30 bg-inset px-4 py-3 font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted border-r border-line min-w-[230px]"
                >
                  Channel / Category
                </th>
                {visibleRoles.map((role, idx) => {
                  const hex = roleColorHex(role.color);
                  const kindMeta = ROLE_KIND_META[role.role_kind] || ROLE_KIND_META.cosmetic;
                  const kindBadge =
                    ROLE_KIND_BADGE[role.role_kind] || ROLE_KIND_BADGE.cosmetic;
                  return (
                    <th
                      key={role.id}
                      scope="col"
                      className="sticky top-0 z-20 bg-inset px-2.5 py-2.5 border-r border-line min-w-[118px] align-bottom"
                    >
                      <button
                        type="button"
                        onClick={() => onSelectRoleHeader?.(role.id)}
                        title={`Priority #${role.position} · ${role.member_count} members · Click to focus`}
                        className="w-full text-left group space-y-1"
                      >
                        <div className="flex items-center justify-between gap-1 text-[10px] text-ink-muted">
                          <span className="font-mono tabular-nums">
                            {role.is_everyone ? 'Base' : `#${idx + 1} (p${role.position})`}
                          </span>
                          <span
                            className={`px-1.5 py-0.5 rounded border font-mono text-[9px] font-semibold leading-none ${kindBadge}`}
                          >
                            {kindMeta.label}
                          </span>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <span
                            className="w-2.5 h-2.5 rounded-full shrink-0 border border-line-strong"
                            style={{ backgroundColor: hex || 'var(--ink-muted)' }}
                          />
                          <span className="text-xs font-semibold text-ink group-hover:text-accent-ink truncate max-w-[115px] transition-colors">
                            {role.is_everyone ? '@everyone' : role.name}
                          </span>
                        </div>
                      </button>
                    </th>
                  );
                })}
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {groupedSections.map((section) => {
                const isCollapsed = !focusedChannelId && collapsedCategories.has(section.id);
                return (
                  <React.Fragment key={section.id}>
                    {/* Category Header Row */}
                    <tr className="bg-inset/75 border-t border-line">
                      <td className="sticky left-0 z-10 bg-inset px-3 py-2 border-r border-line">
                        <div className="flex items-center justify-between gap-2">
                          <button
                            type="button"
                            onClick={() => toggleCategory(section.id)}
                            className="flex items-center gap-1.5 font-mono text-[11px] font-bold uppercase tracking-[0.06em] text-ink hover:text-accent-ink min-w-0 transition-colors"
                          >
                            {isCollapsed ? (
                              <ChevronRightIcon
                                className="h-3.5 w-3.5 shrink-0 text-ink-muted"
                                aria-hidden="true"
                              />
                            ) : (
                              <ChevronDownIcon
                                className="h-3.5 w-3.5 shrink-0 text-ink-muted"
                                aria-hidden="true"
                              />
                            )}
                            <span className="truncate">{section.name}</span>
                            <span className="font-mono text-[10px] font-normal text-ink-muted tabular-nums">
                              ({section.items.length})
                            </span>
                          </button>
                        </div>
                      </td>
                      {visibleRoles.map((role) => {
                        if (!section.category) {
                          return (
                            <td
                              key={role.id}
                              className="px-2 py-2 border-r border-line text-center font-mono text-[10px] text-ink-muted"
                            >
                              -
                            </td>
                          );
                        }
                        const cell = section.category.access?.[role.id];
                        const vis = accessCellVisual(cell, 'category');
                        return (
                          <td
                            key={role.id}
                            className="px-1.5 py-1.5 border-r border-line text-center"
                          >
                            <button
                              type="button"
                              onClick={() => onSelectCell(section.category, role, cell)}
                              title={`${section.category.name} (Category) · ${role.name}: ${vis.title}`}
                              className={`wlm-pressable relative w-full px-2 py-1 rounded-md border text-[11px] font-semibold transition-colors ${vis.cls}`}
                            >
                              {vis.text}
                              {cell?.has_explicit_overwrite && (
                                <span
                                  className="absolute top-1 right-1 w-1.5 h-1.5 rounded-full bg-accent"
                                  aria-label="Explicit overwrite"
                                />
                              )}
                            </button>
                          </td>
                        );
                      })}
                    </tr>

                    {/* Child Channel Rows */}
                    {!isCollapsed &&
                      section.items.map((ch) => (
                        <tr
                          key={ch.id}
                          className={`transition-colors ${
                            focusedChannelId === ch.id
                              ? 'bg-accent-soft/30 hover:bg-accent-soft/45'
                              : 'bg-card hover:bg-hover/45'
                          }`}
                        >
                          <td className="sticky left-0 z-10 bg-card px-4 py-2 border-r border-line">
                            <div className="flex items-center justify-between gap-2 min-w-0">
                              <div className="flex items-center gap-1.5 min-w-0">
                                <span className="text-ink-muted text-xs shrink-0">
                                  {channelKindIcon(ch.kind)}
                                </span>
                                <span className="text-xs font-medium text-ink truncate">
                                  {ch.name}
                                </span>
                              </div>
                              <div className="flex items-center gap-1 shrink-0">
                                {ch.synced_with_parent === false && (
                                  <span
                                    title="Channel permissions differ from its parent category"
                                    className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold"
                                  >
                                    Custom
                                  </span>
                                )}
                                {!ch.bot_can_manage && (
                                  <span
                                    title="Bot lacks Manage Roles in this channel (view-only)"
                                    className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-inset text-ink-muted border border-line font-semibold"
                                  >
                                    RO
                                  </span>
                                )}
                              </div>
                            </div>
                          </td>
                          {visibleRoles.map((role) => {
                            const cell = ch.access?.[role.id];
                            const vis = accessCellVisual(cell, ch.kind);
                            const cellConflict = cellConflictMap.get(`${ch.id}:${role.id}`);
                            return (
                              <td
                                key={role.id}
                                className="px-1.5 py-1.5 border-r border-line text-center"
                              >
                                <button
                                  type="button"
                                  onClick={() => onSelectCell(ch, role, cell)}
                                  title={`#${ch.name} · ${role.name}: ${vis.title}${
                                    cell?.has_explicit_overwrite ? ' (explicit overwrite)' : ''
                                  }${cellConflict ? ` · ⚠ ${cellConflict.title}` : ''}`}
                                  className={`wlm-pressable relative w-full px-2 py-1 rounded-md border text-[11px] font-semibold transition-colors ${vis.cls} ${
                                    cellConflict?.severity === 'error'
                                      ? 'ring-1 ring-clay-fill'
                                      : cellConflict
                                        ? 'ring-1 ring-ochre-fill'
                                        : ''
                                  }`}
                                >
                                  {vis.text}
                                  {cellConflict && (
                                    <span
                                      className={`absolute top-1 left-1 w-1.5 h-1.5 rounded-full ${
                                        cellConflict.severity === 'error'
                                          ? 'bg-clay-fill'
                                          : 'bg-ochre-fill'
                                      }`}
                                      aria-label="Permission conflict"
                                    />
                                  )}
                                  {cell?.has_explicit_overwrite && (
                                    <span
                                      className="absolute top-1 right-1 w-1.5 h-1.5 rounded-full bg-accent"
                                      aria-label="Explicit overwrite"
                                    />
                                  )}
                                </button>
                              </td>
                            );
                          })}
                        </tr>
                      ))}
                  </React.Fragment>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
