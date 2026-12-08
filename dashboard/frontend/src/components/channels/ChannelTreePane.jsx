import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowDownIcon,
  ArrowUpIcon,
  Bars3Icon,
  ChevronDownIcon,
  ChevronRightIcon,
  FolderIcon,
  FolderOpenIcon,
  LockClosedIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import {
  formatSlowmode,
  getChannelKindMeta,
  getChannelSortGroup,
  isChannelManageable,
} from './channelConstants';

const TYPE_FILTERS = [
  { id: 'all', label: 'All Types' },
  { id: 'text', label: 'Text & News' },
  { id: 'forum', label: 'Forum' },
  { id: 'voice', label: 'Voice & Stage' },
];

const STATUS_FILTERS = [
  { id: 'all', label: 'All' },
  { id: 'synced', label: 'Synced' },
  { id: 'custom', label: 'Custom Perms' },
  { id: 'bot_linked', label: 'Bot-Linked' },
  { id: 'locked', label: 'Locked' },
];

function usageBadgeClasses(tone) {
  if (tone === 'critical') {
    return 'bg-clay-bg text-clay-ink border-clay-border';
  }
  if (tone === 'warning') {
    return 'bg-ochre-bg text-ochre-ink border-ochre-border';
  }
  return 'bg-sky-bg text-sky-ink border-sky-border';
}

function syncChipMeta(status) {
  if (status === 'synced') {
    return {
      label: 'Synced',
      className: 'bg-sage-bg text-sage-ink border-sage-border',
    };
  }
  if (status === 'custom') {
    return {
      label: 'Custom',
      className: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (status === 'uncategorized') {
    return {
      label: 'Top-level',
      className: 'bg-inset text-ink-muted border-line',
    };
  }
  return null;
}

function matchesTypeFilter(channel, typeFilter) {
  if (typeFilter === 'all') return true;
  if (typeFilter === 'text') return channel.kind === 'text' || channel.kind === 'news';
  if (typeFilter === 'forum') return channel.kind === 'forum';
  if (typeFilter === 'voice') return channel.kind === 'voice' || channel.kind === 'stage';
  return true;
}

function matchesStatusFilter(channel, statusFilter) {
  if (statusFilter === 'all') return true;
  if (statusFilter === 'synced') return channel.sync_status === 'synced';
  if (statusFilter === 'custom') return channel.sync_status === 'custom';
  if (statusFilter === 'bot_linked') return (channel.usages || []).length > 0;
  if (statusFilter === 'locked') return Boolean(channel.lock_status);
  return true;
}

function matchesSearchQuery(channel, queryLower, parentNameLower = '') {
  if (!queryLower) return true;
  if ((channel.name || '').toLowerCase().includes(queryLower)) return true;
  if (channel.id && channel.id.includes(queryLower)) return true;
  if ((channel.topic || '').toLowerCase().includes(queryLower)) return true;
  if (parentNameLower && parentNameLower.includes(queryLower)) return true;
  if (
    (channel.usages || []).some((u) =>
      (u.label || '').toLowerCase().includes(queryLower)
    )
  ) {
    return true;
  }
  return false;
}

function ChannelRow({
  channel,
  containerChannels,
  categories,
  selected,
  checked,
  canReorder,
  canEdit,
  onSelect,
  onToggleChecked,
  onMoveChannelUpDown,
  onMoveChannelCategory,
  dragState,
  onDragStart,
  onDragOverChannel,
  onDropOnChannel,
  onDragEnd,
}) {
  const kindMeta = getChannelKindMeta(channel.kind);
  const Icon = kindMeta.icon;
  const syncChip = syncChipMeta(channel.sync_status);
  const usages = channel.usages || [];
  const visibleUsages = usages.slice(0, 2);
  const overflowCount = Math.max(0, usages.length - visibleUsages.length);

  const rowManageable = isChannelManageable(channel);
  const canReorderRow = canReorder && rowManageable;
  const sameGroupIds = containerChannels
    .filter((c) => getChannelSortGroup(c.kind) === getChannelSortGroup(channel.kind))
    .map((c) => c.id);
  const idxInGroup = sameGroupIds.indexOf(channel.id);
  const canMoveUp = canReorderRow && idxInGroup > 0;
  const canMoveDown = canReorderRow && idxInGroup !== -1 && idxInGroup < sameGroupIds.length - 1;
  const isDropTarget =
    dragState?.overType === 'channel' && dragState?.overId === channel.id;

  return (
    <div
      draggable={canReorderRow}
      onDragStart={(e) => canReorderRow && onDragStart(e, { type: 'channel', id: channel.id })}
      onDragOver={(e) => canReorder && onDragOverChannel(e, channel)}
      onDrop={(e) => canReorder && onDropOnChannel(e, channel)}
      onDragEnd={onDragEnd}
      className={`group flex flex-wrap items-center gap-2 px-3 py-2.5 border-b border-line last:border-b-0 transition-colors ${
        selected
          ? 'bg-accent-soft ring-1 ring-inset ring-accent-border'
          : 'bg-card hover:bg-hover'
      } ${isDropTarget ? 'ring-2 ring-inset ring-accent' : ''}`}
    >
      <input
        type="checkbox"
        checked={checked}
        disabled={!canEdit || !rowManageable}
        aria-label={`Select #${channel.name} for bulk actions`}
        onChange={() => onToggleChecked(channel.id)}
        className="rounded border-line-strong text-accent focus:ring-accent shrink-0 disabled:opacity-40"
      />

      {canReorderRow && (
        <span
          title="Drag to reorder or move channel"
          className="text-ink-muted cursor-grab active:cursor-grabbing shrink-0 hidden sm:inline-flex"
          aria-hidden="true"
        >
          <Bars3Icon className="h-4 w-4" />
        </span>
      )}

      <button
        type="button"
        onClick={() => onSelect(channel.id)}
        className="flex-1 min-w-[140px] flex items-center gap-2 text-left rounded-md"
      >
        <Icon className="h-4 w-4 text-ink-muted shrink-0" aria-hidden="true" />
        <span className="text-sm font-medium text-ink truncate">{channel.name}</span>
      </button>

      {/* Compact status chips */}
      <div className="flex flex-wrap items-center gap-1.5">
        {syncChip && (
          <span
            className={`px-1.5 py-0.5 rounded-md text-[11px] font-medium border ${syncChip.className}`}
          >
            {syncChip.label}
          </span>
        )}
        {channel.rate_limit_per_user > 0 && (
          <span className="px-1.5 py-0.5 rounded-md text-[11px] font-mono bg-inset text-ink-secondary border border-line">
            {formatSlowmode(channel.rate_limit_per_user)}
          </span>
        )}
        {channel.nsfw && (
          <span className="px-1.5 py-0.5 rounded-md text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
            18+
          </span>
        )}
        {channel.lock_status && (
          <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
            <LockClosedIcon className="h-3 w-3" aria-hidden="true" />
            Locked
          </span>
        )}
        {visibleUsages.map((u) => (
          <span
            key={`${channel.id}-${u.key}-${u.label}`}
            className={`px-1.5 py-0.5 rounded-md text-[11px] font-medium border ${usageBadgeClasses(u.tone)}`}
          >
            {u.label}
          </span>
        ))}
        {overflowCount > 0 && (
          <span className="px-1.5 py-0.5 rounded-md text-[11px] font-mono bg-inset text-ink-muted border border-line">
            +{overflowCount}
          </span>
        )}
      </div>

      {/* Keyboard-accessible reorder & quick move-category controls */}
      {canReorderRow && (
        <div className="flex items-center gap-1 shrink-0 ml-auto">
          <button
            type="button"
            disabled={!canMoveUp}
            onClick={() => onMoveChannelUpDown(channel, -1)}
            aria-label={`Move #${channel.name} up`}
            title="Move up"
            className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-inset border border-transparent hover:border-line disabled:opacity-30"
          >
            <ArrowUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
          <button
            type="button"
            disabled={!canMoveDown}
            onClick={() => onMoveChannelUpDown(channel, 1)}
            aria-label={`Move #${channel.name} down`}
            title="Move down"
            className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-inset border border-transparent hover:border-line disabled:opacity-30"
          >
            <ArrowDownIcon className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
          <select
            aria-label={`Category for #${channel.name}`}
            value={channel.parent_id || ''}
            onChange={(e) => onMoveChannelCategory(channel, e.target.value || null)}
            className="px-1.5 py-1 rounded-lg text-xs bg-inset border border-line text-ink-secondary max-w-[126px]"
          >
            <option value="">Uncategorized</option>
            {categories.map((g) => (
              <option key={g.category.id} value={g.category.id}>
                {g.category.name}
              </option>
            ))}
          </select>
        </div>
      )}
    </div>
  );
}

function ChannelTreePane({
  tree,
  selectedChannelId,
  selectedBulkIds,
  canEdit,
  canSyncPermissions,
  atChannelLimit = false,
  maxCategoryChildren = 50,
  positionDiff,
  syncOnMoveMap,
  savingPositions,
  onSelectChannel,
  onToggleBulkChannel,
  onToggleBulkCategory,
  onReorderCategory,
  onMoveChannelUpDown,
  onMoveChannelCategory,
  onDropChannelOnTarget,
  onToggleSyncOnMove,
  onDiscardPositions,
  onSavePositions,
  onQuickCreateInCategory,
}) {
  const [searchQuery, setSearchQuery] = useState('');
  const [typeFilter, setTypeFilter] = useState('all');
  const [statusFilter, setStatusFilter] = useState('all');
  const [collapsedIds, setCollapsedIds] = useState(() => new Set());
  const [dragState, setDragState] = useState(null);
  const [liveAnnouncement, setLiveAnnouncement] = useState('');
  const announceRafRef = useRef(null);

  useEffect(
    () => () => {
      if (announceRafRef.current != null) {
        window.cancelAnimationFrame(announceRafRef.current);
      }
    },
    []
  );

  const announceMove = (message) => {
    setLiveAnnouncement('');
    if (announceRafRef.current != null) {
      window.cancelAnimationFrame(announceRafRef.current);
    }
    announceRafRef.current = window.requestAnimationFrame(() => {
      announceRafRef.current = null;
      setLiveAnnouncement(message);
    });
  };

  const handleMoveChannelStep = (channel, delta) => {
    onMoveChannelUpDown(channel.id, delta);
    announceMove(`Moved #${channel.name} ${delta < 0 ? 'up' : 'down'}.`);
  };

  const handleMoveChannelToCategory = (channel, targetCategoryId) => {
    onMoveChannelCategory(channel.id, targetCategoryId);
    const targetCatName = targetCategoryId
      ? tree.categories.find((g) => g.category.id === targetCategoryId)?.category?.name ||
        'selected category'
      : 'Uncategorized';
    announceMove(`Moved #${channel.name} to ${targetCatName}.`);
  };

  const handleMoveCategoryStep = (cat, targetIndex, directionLabel) => {
    onReorderCategory(cat.id, targetIndex);
    announceMove(`Moved category ${cat.name} ${directionLabel}.`);
  };

  const hasActiveFilters =
    searchQuery.trim() !== '' || typeFilter !== 'all' || statusFilter !== 'all';
  const canReorder = canEdit && !hasActiveFilters;
  const queryLower = searchQuery.trim().toLowerCase();

  const toggleCollapsed = (id) => {
    setCollapsedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const expandAll = () => setCollapsedIds(new Set());
  const collapseAll = () => {
    const ids = new Set(['__uncategorized__']);
    for (const g of tree.categories) {
      ids.add(g.category.id);
    }
    setCollapsedIds(ids);
  };

  const filteredData = useMemo(() => {
    const uncat = tree.uncategorized.filter(
      (ch) =>
        matchesTypeFilter(ch, typeFilter) &&
        matchesStatusFilter(ch, statusFilter) &&
        matchesSearchQuery(ch, queryLower, 'uncategorized')
    );

    const cats = [];
    for (const group of tree.categories) {
      const cat = group.category;
      const catNameLower = (cat.name || '').toLowerCase();
      const catSelfMatches =
        typeFilter === 'all' &&
        (statusFilter === 'all' ||
          (statusFilter === 'bot_linked' && (cat.usages || []).length > 0)) &&
        matchesSearchQuery(cat, queryLower, '');

      const matchedChildren = group.channels.filter(
        (ch) =>
          matchesTypeFilter(ch, typeFilter) &&
          matchesStatusFilter(ch, statusFilter) &&
          matchesSearchQuery(ch, queryLower, catNameLower)
      );

      if (!hasActiveFilters || catSelfMatches || matchedChildren.length > 0) {
        cats.push({
          category: cat,
          channels: hasActiveFilters ? matchedChildren : group.channels,
          totalChildrenCount: group.channels.length,
        });
      }
    }

    return { uncategorized: uncat, categories: cats };
  }, [tree, typeFilter, statusFilter, queryLower, hasActiveFilters]);

  const handleDragStart = (e, payload) => {
    setDragState({ ...payload, overType: null, overId: null });
    try {
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', `${payload.type}:${payload.id}`);
    } catch {
      // jsdom or restricted drag environment
    }
  };

  const handleDragEnd = () => {
    setDragState(null);
  };

  const handleDropOnCategory = (e, targetCategoryId) => {
    e.preventDefault();
    if (!dragState || !canReorder) {
      setDragState(null);
      return;
    }
    if (dragState.type === 'category' && targetCategoryId && dragState.id !== targetCategoryId) {
      const targetIdx = tree.categories.findIndex((g) => g.category.id === targetCategoryId);
      if (targetIdx !== -1) {
        onReorderCategory(dragState.id, targetIdx);
      }
    } else if (dragState.type === 'channel') {
      onDropChannelOnTarget(dragState.id, targetCategoryId, null);
    }
    setDragState(null);
  };

  const handleDropOnChannel = (e, targetChannel) => {
    e.preventDefault();
    if (!dragState || !canReorder) {
      setDragState(null);
      return;
    }
    if (dragState.type === 'channel' && dragState.id !== targetChannel.id) {
      onDropChannelOnTarget(
        dragState.id,
        targetChannel.parent_id || null,
        targetChannel.id
      );
    }
    setDragState(null);
  };

  return (
    <div className="space-y-4">
      <div className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {liveAnnouncement}
      </div>

      {/* Filter Toolbar */}
      <div className="wlm-ledger rounded-xl p-4 space-y-3">
        <div className="flex flex-wrap items-center gap-2.5">
          <div className="relative flex-1 min-w-[200px]">
            <MagnifyingGlassIcon
              className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              aria-hidden="true"
            />
            <input
              type="search"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Filter by channel name, category, topic, ID, or bot feature..."
              aria-label="Search channels and categories"
              className="w-full pl-9 pr-8 py-2 rounded-xl text-sm bg-inset border border-line text-ink placeholder:text-ink-muted"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery('')}
                aria-label="Clear channel search"
                className="absolute right-2 top-1/2 -translate-y-1/2 p-1 rounded-md text-ink-muted hover:text-ink"
              >
                <XMarkIcon className="h-4 w-4" aria-hidden="true" />
              </button>
            )}
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            <button
              type="button"
              onClick={expandAll}
              className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-medium bg-inset hover:bg-hover text-ink-secondary border border-line"
            >
              Expand All
            </button>
            <button
              type="button"
              onClick={collapseAll}
              className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-medium bg-inset hover:bg-hover text-ink-secondary border border-line"
            >
              Collapse All
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2.5 pt-1 border-t border-line">
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter by channel type">
            {TYPE_FILTERS.map((f) => {
              const active = typeFilter === f.id;
              return (
                <button
                  key={f.id}
                  type="button"
                  onClick={() => setTypeFilter(f.id)}
                  aria-pressed={active}
                  className={`wlm-pressable px-2.5 py-1 rounded-lg text-xs font-medium border ${
                    active
                      ? 'bg-accent-soft text-accent-ink border-accent-border'
                      : 'bg-inset text-ink-secondary border-line hover:bg-hover'
                  }`}
                >
                  {f.label}
                </button>
              );
            })}
          </div>

          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter by channel status">
            {STATUS_FILTERS.map((f) => {
              const active = statusFilter === f.id;
              return (
                <button
                  key={f.id}
                  type="button"
                  onClick={() => setStatusFilter(f.id)}
                  aria-pressed={active}
                  className={`wlm-pressable px-2.5 py-1 rounded-lg text-xs font-medium border ${
                    active
                      ? 'bg-accent-soft text-accent-ink border-accent-border'
                      : 'bg-inset text-ink-secondary border-line hover:bg-hover'
                  }`}
                >
                  {f.label}
                </button>
              );
            })}
          </div>
        </div>

        {hasActiveFilters && canEdit && (
          <div className="flex items-center justify-between gap-2 px-3 py-2 rounded-xl bg-ochre-bg border border-ochre-border text-xs text-ochre-ink">
            <span>Clear filters to reorder channels safely.</span>
            <button
              type="button"
              onClick={() => {
                setSearchQuery('');
                setTypeFilter('all');
                setStatusFilter('all');
              }}
              className="wlm-pressable font-semibold underline underline-offset-2"
            >
              Reset Filters
            </button>
          </div>
        )}
      </div>

      {/* Sticky Unsaved Order Bar */}
      {positionDiff.hasChanges && (
        <div
          role="region"
          aria-label="Unsaved channel order changes"
          className="sticky top-14 z-10 rounded-xl bg-ochre-bg border border-ochre-border p-3.5 space-y-2.5"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="text-sm font-semibold text-ochre-ink">
              Unsaved channel order ({positionDiff.updates.length} position update
              {positionDiff.updates.length === 1 ? '' : 's'})
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={savingPositions}
                onClick={onDiscardPositions}
                className="wlm-pressable px-3 py-1.5 rounded-xl text-xs font-medium bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                Discard
              </button>
              <button
                type="button"
                disabled={savingPositions}
                onClick={onSavePositions}
                className="wlm-pressable px-3.5 py-1.5 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {savingPositions ? 'Saving Order...' : 'Save Order'}
              </button>
            </div>
          </div>

          {positionDiff.movedChannels.filter((m) => Boolean(m.newParentId)).length > 0 && (
            <div className="pt-2 border-t border-ochre-border/60 space-y-1.5">
              <p className="text-xs font-medium text-ochre-ink">
                Moved to a new category: optionally sync permissions on save
              </p>
              <div className="flex flex-wrap gap-2">
                {positionDiff.movedChannels
                  .filter((m) => Boolean(m.newParentId))
                  .map((m) => {
                    const syncBlocked = m.isLocked || !canSyncPermissions;
                    const title = m.isLocked
                      ? 'Cannot sync permissions while this channel has an active /lock'
                      : !canSyncPermissions
                        ? 'Manage Roles permission is required to sync permissions'
                        : `Sync #${m.name} permissions with ${m.newParentName || 'new category'}`;
                    return (
                      <label
                        key={m.id}
                        title={title}
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs border bg-card border-line ${
                          syncBlocked ? 'opacity-60 cursor-not-allowed' : 'cursor-pointer'
                        }`}
                      >
                        <input
                          type="checkbox"
                          disabled={syncBlocked || savingPositions}
                          checked={Boolean(syncOnMoveMap[m.id]) && !syncBlocked}
                          onChange={(e) => onToggleSyncOnMove(m.id, e.target.checked)}
                          aria-label={`Sync perms for #${m.name}`}
                          className="rounded border-line-strong text-accent"
                        />
                        <span className="font-medium text-ink">#{m.name}</span>
                        <span className="text-ink-muted">Sync perms</span>
                      </label>
                    );
                  })}
              </div>
            </div>
          )}
        </div>
      )}

      {/* Uncategorized (Top-Level) Group */}
      {(filteredData.uncategorized.length > 0 || !hasActiveFilters) && (
        <section
          aria-label="Uncategorized channels"
          className={`wlm-ledger rounded-xl overflow-hidden ${
            dragState?.overType === 'uncategorized' ? 'ring-2 ring-accent' : ''
          }`}
          onDragOver={(e) => {
            if (!canReorder || dragState?.type !== 'channel') return;
            e.preventDefault();
            if (dragState?.overType !== 'uncategorized') {
              setDragState((prev) =>
                prev ? { ...prev, overType: 'uncategorized', overId: null } : prev
              );
            }
          }}
          onDrop={(e) => handleDropOnCategory(e, null)}
        >
          <div className="flex items-center justify-between gap-2 px-3 py-2.5 bg-inset border-b border-line">
            <button
              type="button"
              onClick={() => toggleCollapsed('__uncategorized__')}
              aria-expanded={!collapsedIds.has('__uncategorized__')}
              className="flex items-center gap-2 text-left min-w-0"
            >
              {collapsedIds.has('__uncategorized__') ? (
                <ChevronRightIcon className="h-4 w-4 text-ink-muted shrink-0" aria-hidden="true" />
              ) : (
                <ChevronDownIcon className="h-4 w-4 text-ink-muted shrink-0" aria-hidden="true" />
              )}
              <span className="font-display text-xs font-bold uppercase tracking-wider text-ink-secondary">
                Uncategorized (Top-Level)
              </span>
              <span className="text-xs font-mono text-ink-muted">
                ({filteredData.uncategorized.length})
              </span>
            </button>
          </div>

          {!collapsedIds.has('__uncategorized__') && (
            <div>
              {filteredData.uncategorized.length === 0 ? (
                <p className="px-4 py-3 text-xs text-ink-muted">
                  No uncategorized channels. Drag a channel here or choose Uncategorized from its category menu.
                </p>
              ) : (
                filteredData.uncategorized.map((ch) => (
                  <ChannelRow
                    key={ch.id}
                    channel={ch}
                    containerChannels={tree.uncategorized}
                    categories={tree.categories}
                    selected={selectedChannelId === ch.id}
                    checked={selectedBulkIds.has(ch.id)}
                    canReorder={canReorder}
                    canEdit={canEdit}
                    onSelect={onSelectChannel}
                    onToggleChecked={onToggleBulkChannel}
                    onMoveChannelUpDown={handleMoveChannelStep}
                    onMoveChannelCategory={handleMoveChannelToCategory}
                    dragState={dragState}
                    onDragStart={handleDragStart}
                    onDragOverChannel={(e, target) => {
                      if (!canReorder || dragState?.type !== 'channel') return;
                      e.preventDefault();
                      if (dragState?.overId !== target.id) {
                        setDragState((prev) =>
                          prev ? { ...prev, overType: 'channel', overId: target.id } : prev
                        );
                      }
                    }}
                    onDropOnChannel={handleDropOnChannel}
                    onDragEnd={handleDragEnd}
                  />
                ))
              )}
            </div>
          )}
        </section>
      )}

      {/* Category Groups */}
      {filteredData.categories.length === 0 && filteredData.uncategorized.length === 0 ? (
        <div className="wlm-ledger rounded-xl p-8 text-center space-y-2">
          <p className="text-sm font-semibold text-ink">No channels match your current filters.</p>
          <p className="text-xs text-ink-muted">
            Try clearing the search query or switching back to All Types and All statuses.
          </p>
        </div>
      ) : (
        <div className="space-y-3">
          {filteredData.categories.map((group) => {
            const cat = group.category;
            const isCollapsed = collapsedIds.has(cat.id);
            const catIndex = tree.categories.findIndex((g) => g.category.id === cat.id);
            const catManageable = isChannelManageable(cat);
            const canReorderCat = canReorder && catManageable;
            const childIds = group.channels.filter(isChannelManageable).map((c) => c.id);
            const allChildrenSelected =
              childIds.length > 0 && childIds.every((id) => selectedBulkIds.has(id));
            const someChildrenSelected =
              childIds.some((id) => selectedBulkIds.has(id)) && !allChildrenSelected;
            const isSelected = selectedChannelId === cat.id;
            const isCatDropTarget =
              dragState?.overType === 'category' && dragState?.overId === cat.id;

            return (
              <section
                key={cat.id}
                aria-label={`Category ${cat.name}`}
                className={`wlm-ledger rounded-xl overflow-hidden ${
                  isCatDropTarget ? 'ring-2 ring-accent' : ''
                }`}
              >
                <div
                  draggable={canReorderCat}
                  onDragStart={(e) => canReorderCat && handleDragStart(e, { type: 'category', id: cat.id })}
                  onDragOver={(e) => {
                    if (!canReorder || !dragState) return;
                    e.preventDefault();
                    if (dragState.overType !== 'category' || dragState.overId !== cat.id) {
                      setDragState((prev) =>
                        prev ? { ...prev, overType: 'category', overId: cat.id } : prev
                      );
                    }
                  }}
                  onDrop={(e) => handleDropOnCategory(e, cat.id)}
                  onDragEnd={handleDragEnd}
                  className={`flex flex-wrap items-center gap-2 px-3 py-2.5 border-b border-line transition-colors ${
                    isSelected ? 'bg-accent-soft ring-1 ring-inset ring-accent-border' : 'bg-inset'
                  }`}
                >
                  <input
                    type="checkbox"
                    checked={allChildrenSelected}
                    ref={(el) => {
                      if (el) el.indeterminate = someChildrenSelected;
                    }}
                    disabled={!canEdit || childIds.length === 0}
                    aria-label={`Select all channels in ${cat.name}`}
                    onChange={() => onToggleBulkCategory(childIds, !allChildrenSelected)}
                    className="rounded border-line-strong text-accent focus:ring-accent shrink-0 disabled:opacity-40"
                  />

                  {canReorderCat && (
                    <span
                      title="Drag to reorder category"
                      className="text-ink-muted cursor-grab active:cursor-grabbing shrink-0 hidden sm:inline-flex"
                      aria-hidden="true"
                    >
                      <Bars3Icon className="h-4 w-4" />
                    </span>
                  )}

                  <button
                    type="button"
                    onClick={() => toggleCollapsed(cat.id)}
                    aria-expanded={!isCollapsed}
                    aria-label={`${isCollapsed ? 'Expand' : 'Collapse'} category ${cat.name}`}
                    className="p-0.5 rounded-md text-ink-muted hover:text-ink hover:bg-hover shrink-0"
                  >
                    {isCollapsed ? (
                      <ChevronRightIcon className="h-4 w-4" aria-hidden="true" />
                    ) : (
                      <ChevronDownIcon className="h-4 w-4" aria-hidden="true" />
                    )}
                  </button>

                  <button
                    type="button"
                    onClick={() => onSelectChannel(cat.id)}
                    className="flex-1 min-w-[140px] flex items-center gap-2 text-left rounded-md"
                  >
                    {isCollapsed ? (
                      <FolderIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                    ) : (
                      <FolderOpenIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                    )}
                    <span className="font-display text-xs font-extrabold uppercase tracking-wider text-ink truncate">
                      {cat.name}
                    </span>
                    <span className="text-xs font-mono tabular-nums text-ink-muted shrink-0">
                      {group.totalChildrenCount} / {maxCategoryChildren}
                    </span>
                  </button>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {(cat.usages || []).slice(0, 2).map((u) => (
                      <span
                        key={`${cat.id}-${u.key}-${u.label}`}
                        className={`px-1.5 py-0.5 rounded-md text-[11px] font-medium border ${usageBadgeClasses(u.tone)}`}
                      >
                        {u.label}
                      </span>
                    ))}
                  </div>

                  <div className="flex items-center gap-1 shrink-0 ml-auto">
                    {canEdit && (
                      <button
                        type="button"
                        disabled={atChannelLimit || group.totalChildrenCount >= maxCategoryChildren}
                        onClick={() => onQuickCreateInCategory(cat.id)}
                        aria-label={`Add channel inside ${cat.name}`}
                        title={
                          atChannelLimit
                            ? 'Server channel limit reached'
                            : group.totalChildrenCount >= maxCategoryChildren
                              ? `Category limit reached (${maxCategoryChildren} channels)`
                              : `Add channel inside ${cat.name}`
                        }
                        className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-accent-ink hover:bg-accent-soft disabled:opacity-35 disabled:cursor-not-allowed"
                      >
                        <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                    {canReorderCat && (
                      <>
                        <button
                          type="button"
                          disabled={catIndex <= 0}
                          onClick={() => handleMoveCategoryStep(cat, catIndex - 1, 'up')}
                          aria-label={`Move category ${cat.name} up`}
                          title="Move category up"
                          className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-30"
                        >
                          <ArrowUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          disabled={catIndex === -1 || catIndex >= tree.categories.length - 1}
                          onClick={() => handleMoveCategoryStep(cat, catIndex + 1, 'down')}
                          aria-label={`Move category ${cat.name} down`}
                          title="Move category down"
                          className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-30"
                        >
                          <ArrowDownIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                      </>
                    )}
                  </div>
                </div>

                {!isCollapsed && (
                  <div>
                    {group.channels.length === 0 ? (
                      <p className="px-4 py-3 text-xs text-ink-muted">
                        Empty category. Add a channel or drag channels into this category.
                      </p>
                    ) : (
                      group.channels.map((ch) => (
                        <ChannelRow
                          key={ch.id}
                          channel={ch}
                          containerChannels={
                            tree.categories.find((g) => g.category.id === cat.id)?.channels || []
                          }
                          categories={tree.categories}
                          selected={selectedChannelId === ch.id}
                          checked={selectedBulkIds.has(ch.id)}
                          canReorder={canReorder}
                          canEdit={canEdit}
                          onSelect={onSelectChannel}
                          onToggleChecked={onToggleBulkChannel}
                          onMoveChannelUpDown={handleMoveChannelStep}
                          onMoveChannelCategory={handleMoveChannelToCategory}
                          dragState={dragState}
                          onDragStart={handleDragStart}
                          onDragOverChannel={(e, target) => {
                            if (!canReorder || dragState?.type !== 'channel') return;
                            e.preventDefault();
                            if (dragState?.overId !== target.id) {
                              setDragState((prev) =>
                                prev ? { ...prev, overType: 'channel', overId: target.id } : prev
                              );
                            }
                          }}
                          onDropOnChannel={handleDropOnChannel}
                          onDragEnd={handleDragEnd}
                        />
                      ))
                    )}
                  </div>
                )}
              </section>
            );
          })}
        </div>
      )}
    </div>
  );
}

export default ChannelTreePane;
