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

function accessCellVisual(cell, channelKind) {
  if (!cell) {
    return {
      text: '—',
      cls: 'bg-gray-900/50 text-gray-600 border-gray-800',
      title: 'No access data',
    };
  }
  const isVoiceLike = channelKind === 'voice' || channelKind === 'stage';
  if (cell.level === 'admin') {
    return {
      text: 'Admin',
      cls: 'bg-purple-500/20 text-purple-200 border-purple-500/40 hover:bg-purple-500/30',
      title: 'Administrator bypass (full access)',
    };
  }
  if (cell.level === 'read_write') {
    return {
      text: channelKind === 'category' ? '✓ Access' : isVoiceLike ? '✓ Voice' : '✓ Chat',
      cls: 'bg-emerald-500/15 text-emerald-200 border-emerald-500/35 hover:bg-emerald-500/25',
      title: isVoiceLike ? 'Can view, connect, and speak' : 'Can view and send messages',
    };
  }
  if (cell.level === 'read_only') {
    const label = isVoiceLike ? (cell.can_connect ? '🎧 Listen' : '👁 View') : '👁 Read';
    return {
      text: label,
      cls: 'bg-amber-500/15 text-amber-200 border-amber-500/35 hover:bg-amber-500/25',
      title: isVoiceLike
        ? cell.can_connect
          ? 'Can connect and listen (cannot speak)'
          : 'Can see channel only (cannot connect)'
        : 'Read-only (can view, cannot send messages)',
    };
  }
  return {
    text: '✕ None',
    cls: 'bg-gray-900/70 text-gray-500 border-gray-800 hover:bg-gray-800 hover:text-gray-300',
    title: 'Cannot view this channel',
  };
}

export default function ChannelAccessMatrix({
  roles,
  channels,
  conflicts = [],
  focusedRoleId,
  onClearFocusedRole,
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

    const matchesChannel = (ch) => {
      if (q && !ch.name.toLowerCase().includes(q) && !(ch.parent_name || '').toLowerCase().includes(q)) {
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
      const catMatchesQuery = !q || ch.name.toLowerCase().includes(q);
      if (items.length > 0 || (channelKindFilter === 'all' && !onlyOverwrites && !onlyRestricted && catMatchesQuery)) {
        sections.push({
          id: ch.id,
          category: ch,
          name: ch.name,
          items,
        });
      }
    }
    return sections;
  }, [channels, visibleRoles, search, channelKindFilter, onlyOverwrites, onlyRestricted]);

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
    <div className="space-y-4">
      {/* Filter & Search Bar */}
      <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 space-y-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="relative flex-1 min-w-[220px]">
            <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter channels or categories..."
              className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-900 border border-gray-700 text-sm text-white placeholder-gray-500 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <FunnelIcon className="h-4 w-4 text-gray-400 mr-0.5" aria-hidden="true" />
            {CHANNEL_KIND_FILTERS.map((opt) => (
              <button
                key={opt.id}
                type="button"
                onClick={() => setChannelKindFilter(opt.id)}
                className={`px-2.5 py-1.5 rounded-lg text-xs font-medium border transition ${
                  channelKindFilter === opt.id
                    ? 'bg-indigo-600/25 text-indigo-200 border-indigo-500/50'
                    : 'bg-gray-900 text-gray-400 border-gray-700 hover:text-white'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-gray-700/70">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-xs text-gray-400 mr-1">Roles:</span>
            {focusedRole ? (
              <div className="inline-flex items-center gap-2 px-2.5 py-1 rounded-lg bg-indigo-600/20 border border-indigo-500/50 text-xs text-indigo-200">
                <span>
                  Focused on <strong>@{focusedRole.name}</strong> (+ @everyone)
                </span>
                <button
                  type="button"
                  onClick={onClearFocusedRole}
                  className="underline hover:text-white font-semibold"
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
                  className={`px-2.5 py-1 rounded-lg text-xs font-medium border transition ${
                    roleFilter === opt.id
                      ? 'bg-indigo-600/25 text-indigo-200 border-indigo-500/50'
                      : 'bg-gray-900 text-gray-400 border-gray-700 hover:text-white'
                  }`}
                >
                  {opt.label}
                </button>
              ))
            )}
          </div>

          <div className="flex flex-wrap items-center gap-4 text-xs text-gray-300">
            <label className="inline-flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                checked={onlyOverwrites}
                onChange={(e) => setOnlyOverwrites(e.target.checked)}
                className="rounded border-gray-600 bg-gray-900 text-indigo-500 focus:ring-indigo-500"
              />
              Explicit overwrites only
            </label>
            <label className="inline-flex items-center gap-2 cursor-pointer select-none">
              <input
                type="checkbox"
                checked={onlyRestricted}
                onChange={(e) => setOnlyRestricted(e.target.checked)}
                className="rounded border-gray-600 bg-gray-900 text-indigo-500 focus:ring-indigo-500"
              />
              Hidden / read-only channels
            </label>
          </div>
        </div>
      </div>

      {/* Legend */}
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-400 px-1">
        <div className="flex flex-wrap items-center gap-3">
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-purple-500/20 text-purple-200 border border-purple-500/40 font-medium">
              Admin
            </span>
            Full bypass
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-emerald-500/15 text-emerald-200 border border-emerald-500/35 font-medium">
              ✓ Chat
            </span>
            View &amp; send / speak
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-200 border border-amber-500/35 font-medium">
              👁 Read
            </span>
            View only
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="px-1.5 py-0.5 rounded bg-gray-900 text-gray-500 border border-gray-800 font-medium">
              ✕ None
            </span>
            No access
          </span>
          <span className="inline-flex items-center gap-1.5">
            <span className="w-2 h-2 rounded-full bg-indigo-400 inline-block" />
            Explicit channel overwrite
          </span>
          {cellConflictMap.size > 0 && (
            <span className="inline-flex items-center gap-1.5">
              <span className="w-2 h-2 rounded-full bg-red-400 inline-block" />
              Permission conflict
            </span>
          )}
        </div>
        <span className="text-gray-400">
          Click any cell to inspect or edit channel overwrites · Roles ordered highest → lowest
        </span>
      </div>

      {/* Matrix Table */}
      {groupedSections.length === 0 || visibleRoles.length === 0 ? (
        <div className="bg-gray-800/70 border border-gray-700 rounded-xl p-10 text-center text-sm text-gray-400">
          No channels or roles match your current filter.
        </div>
      ) : (
        <div className="bg-gray-900 border border-gray-700 rounded-xl overflow-hidden shadow-lg">
          <div className="overflow-auto max-h-[68vh]">
            <table className="w-full border-collapse text-left">
              <thead>
                <tr className="bg-gray-800/95 border-b border-gray-700">
                  <th
                    scope="col"
                    className="sticky top-0 left-0 z-30 bg-gray-800 px-4 py-3 text-xs font-semibold uppercase tracking-wider text-gray-300 border-r border-gray-700 min-w-[230px]"
                  >
                    Channel / Category
                  </th>
                  {visibleRoles.map((role, idx) => {
                    const hex = roleColorHex(role.color);
                    const kindMeta = ROLE_KIND_META[role.role_kind] || ROLE_KIND_META.cosmetic;
                    return (
                      <th
                        key={role.id}
                        scope="col"
                        className="sticky top-0 z-20 bg-gray-800/95 px-2.5 py-2.5 border-r border-gray-700/60 min-w-[118px] align-bottom"
                      >
                        <button
                          type="button"
                          onClick={() => onSelectRoleHeader?.(role.id)}
                          title={`Priority #${role.position} · ${role.member_count} members · Click to focus`}
                          className="w-full text-left group space-y-1"
                        >
                          <div className="flex items-center justify-between gap-1 text-[10px] text-gray-400">
                            <span className="font-mono">
                              {role.is_everyone ? 'Base' : `#${idx + 1} (p${role.position})`}
                            </span>
                            <span
                              className={`px-1.5 py-0.2 rounded border text-[9px] font-semibold ${kindMeta.badgeClass}`}
                            >
                              {kindMeta.label}
                            </span>
                          </div>
                          <div className="flex items-center gap-1.5">
                            <span
                              className="w-2.5 h-2.5 rounded-full shrink-0 border border-white/15"
                              style={{ backgroundColor: hex || '#6b7280' }}
                            />
                            <span className="text-xs font-semibold text-white group-hover:text-indigo-300 truncate max-w-[115px]">
                              {role.is_everyone ? '@everyone' : role.name}
                            </span>
                          </div>
                        </button>
                      </th>
                    );
                  })}
                </tr>
              </thead>
              <tbody className="divide-y divide-gray-800/80">
                {groupedSections.map((section) => {
                  const isCollapsed = collapsedCategories.has(section.id);
                  return (
                    <React.Fragment key={section.id}>
                      {/* Category Header Row */}
                      <tr className="bg-gray-800/60 border-t border-gray-700/80">
                        <td className="sticky left-0 z-10 bg-gray-800/95 px-3 py-2 border-r border-gray-700">
                          <div className="flex items-center justify-between gap-2">
                            <button
                              type="button"
                              onClick={() => toggleCategory(section.id)}
                              className="flex items-center gap-1.5 text-xs font-bold uppercase tracking-wider text-gray-200 hover:text-white min-w-0"
                            >
                              {isCollapsed ? (
                                <ChevronRightIcon className="h-3.5 w-3.5 shrink-0 text-gray-400" />
                              ) : (
                                <ChevronDownIcon className="h-3.5 w-3.5 shrink-0 text-gray-400" />
                              )}
                              <span className="truncate">{section.name}</span>
                              <span className="text-[10px] font-normal text-gray-400">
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
                                className="px-2 py-2 border-r border-gray-800/60 text-center text-[10px] text-gray-600"
                              >
                                —
                              </td>
                            );
                          }
                          const cell = section.category.access?.[role.id];
                          const vis = accessCellVisual(cell, 'category');
                          return (
                            <td
                              key={role.id}
                              className="px-1.5 py-1.5 border-r border-gray-800/60 text-center"
                            >
                              <button
                                type="button"
                                onClick={() => onSelectCell(section.category, role, cell)}
                                title={`${section.category.name} (Category) · ${role.name}: ${vis.title}`}
                                className={`relative w-full px-2 py-1 rounded-md border text-[11px] font-medium transition ${vis.cls}`}
                              >
                                {vis.text}
                                {cell?.has_explicit_overwrite && (
                                  <span
                                    className="absolute top-1 right-1 w-1.5 h-1.5 rounded-full bg-indigo-400"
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
                          <tr key={ch.id} className="hover:bg-gray-800/35 transition-colors">
                            <td className="sticky left-0 z-10 bg-gray-900 px-4 py-2 border-r border-gray-700/80">
                              <div className="flex items-center justify-between gap-2 min-w-0">
                                <div className="flex items-center gap-1.5 min-w-0">
                                  <span className="text-gray-400 text-xs shrink-0">
                                    {channelKindIcon(ch.kind)}
                                  </span>
                                  <span className="text-xs font-medium text-gray-100 truncate">
                                    {ch.name}
                                  </span>
                                </div>
                                <div className="flex items-center gap-1 shrink-0">
                                  {ch.synced_with_parent === false && (
                                    <span
                                      title="Channel permissions differ from its parent category"
                                      className="text-[10px] px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-300 border border-amber-500/30"
                                    >
                                      Custom
                                    </span>
                                  )}
                                  {!ch.bot_can_manage && (
                                    <span
                                      title="Bot lacks Manage Roles in this channel (view-only)"
                                      className="text-[10px] px-1.5 py-0.5 rounded bg-gray-800 text-gray-400 border border-gray-700"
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
                                  className="px-1.5 py-1.5 border-r border-gray-800/60 text-center"
                                >
                                  <button
                                    type="button"
                                    onClick={() => onSelectCell(ch, role, cell)}
                                    title={`#${ch.name} · ${role.name}: ${vis.title}${
                                      cell?.has_explicit_overwrite ? ' (explicit overwrite)' : ''
                                    }${cellConflict ? ` · ⚠ ${cellConflict.title}` : ''}`}
                                    className={`relative w-full px-2 py-1 rounded-md border text-[11px] font-medium transition ${vis.cls} ${
                                      cellConflict?.severity === 'error'
                                        ? 'ring-1 ring-red-400/70'
                                        : cellConflict
                                        ? 'ring-1 ring-amber-400/60'
                                        : ''
                                    }`}
                                  >
                                    {vis.text}
                                    {cellConflict && (
                                      <span
                                        className={`absolute top-1 left-1 w-1.5 h-1.5 rounded-full ${
                                          cellConflict.severity === 'error'
                                            ? 'bg-red-400'
                                            : 'bg-amber-400'
                                        }`}
                                        aria-label="Permission conflict"
                                      />
                                    )}
                                    {cell?.has_explicit_overwrite && (
                                      <span
                                        className="absolute top-1 right-1 w-1.5 h-1.5 rounded-full bg-indigo-400"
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
        </div>
      )}
    </div>
  );
}
