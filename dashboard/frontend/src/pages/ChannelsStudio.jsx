import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ArrowPathIcon,
  ExclamationTriangleIcon,
  FolderPlusIcon,
  PlusIcon,
  ShieldExclamationIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import StepUpConfirmModal, { STEP_UP_HEADER_NAME } from '../components/StepUpConfirmModal';
import ChannelTreePane from '../components/channels/ChannelTreePane';
import ChannelInspectorPane from '../components/channels/ChannelInspectorPane';
import BulkChannelActionBar from '../components/channels/BulkChannelActionBar';
import ChannelCreateModal from '../components/channels/ChannelCreateModal';
import ChannelCloneModal from '../components/channels/ChannelCloneModal';
import {
  buildChannelPositionUpdates,
  buildTreeStateFromSnapshot,
  findChannelInTree,
  flattenChannelsFromTree,
  formatBitrateKbps,
  moveChannelInTree,
  reorderCategoryInTree,
  reorderChannelWithinContainer,
} from '../components/channels/channelConstants';

function ChannelsStudio({ user, onDirtyChange }) {
  const toast = useToast();
  const metadataCtx = useGuildMetadata();
  const refreshMetadata = metadataCtx?.refreshMetadata;
  const loadGuard = useAbortableRequest();

  const [snapshot, setSnapshot] = useState(null);
  const [originalTree, setOriginalTree] = useState({ uncategorized: [], categories: [] });
  const [draftTree, setDraftTree] = useState({ uncategorized: [], categories: [] });
  const [syncOnMoveMap, setSyncOnMoveMap] = useState({});
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState('');

  const [selectedChannelId, setSelectedChannelId] = useState(null);
  const [mobileInspectorOpen, setMobileInspectorOpen] = useState(false);
  const [inspectorDirty, setInspectorDirty] = useState(false);
  const [pendingInspectorAction, setPendingInspectorAction] = useState(null);
  const [pendingReorderGuardAction, setPendingReorderGuardAction] = useState(null);

  const [selectedBulkIds, setSelectedBulkIds] = useState(() => new Set());
  const [bulkResultSummary, setBulkResultSummary] = useState(null);

  const [savingPositions, setSavingPositions] = useState(false);
  const [savingInspector, setSavingInspector] = useState(false);
  const [syncingChannel, setSyncingChannel] = useState(false);
  const [creatingChannel, setCreatingChannel] = useState(false);
  const [cloningChannel, setCloningChannel] = useState(false);
  const [deletingChannel, setDeletingChannel] = useState(false);
  const [runningBulk, setRunningBulk] = useState(false);

  const [createModal, setCreateModal] = useState({
    open: false,
    kind: 'text',
    parentId: '',
  });
  const [cloneTarget, setCloneTarget] = useState(null);
  const [syncTarget, setSyncTarget] = useState(null);
  const [deleteTarget, setDeleteTarget] = useState(null);
  const [deleteConfirmText, setDeleteConfirmText] = useState('');
  const [deleteReason, setDeleteReason] = useState('');

  const guildId = snapshot?.guild_id || user?.guild_id || metadataCtx?.guildId || null;

  const loadStudio = useCallback(
    async ({ keepSelection = true, selectId = null } = {}) => {
      const { signal, isCurrent } = loadGuard.begin();
      try {
        setLoading(true);
        setLoadError('');
        const data = await apiFetch('/api/channels/studio', { signal });
        if (!isCurrent()) return;
        setSnapshot(data);
        const tree = buildTreeStateFromSnapshot(data);
        setOriginalTree(tree);
        setDraftTree(tree);
        setSyncOnMoveMap({});

        const all = flattenChannelsFromTree(tree);
        const validIds = new Set(all.map((c) => c.id));
        setSelectedBulkIds((prev) => {
          const filtered = new Set();
          for (const id of prev) {
            if (validIds.has(id)) filtered.add(id);
          }
          return filtered;
        });

        setSelectedChannelId((prev) => {
          if (selectId && validIds.has(selectId)) return selectId;
          if (keepSelection && prev && validIds.has(prev)) return prev;
          const firstNonCat = all.find((c) => c.kind !== 'category');
          return firstNonCat?.id || all[0]?.id || null;
        });
        return tree;
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return null;
        setLoadError(err?.message || 'Could not load Discord channels.');
        return null;
      } finally {
        if (isCurrent()) {
          setLoading(false);
        }
      }
    },
    [loadGuard]
  );

  useEffect(() => {
    loadStudio({ keepSelection: false });
    return () => loadGuard.abort();
  }, [loadStudio, loadGuard]);

  const positionDiff = useMemo(
    () => buildChannelPositionUpdates(originalTree, draftTree, syncOnMoveMap),
    [originalTree, draftTree, syncOnMoveMap]
  );

  useEffect(() => {
    onDirtyChange?.(Boolean(positionDiff.hasChanges || inspectorDirty));
  }, [positionDiff.hasChanges, inspectorDirty, onDirtyChange]);

  useEffect(
    () => () => {
      onDirtyChange?.(false);
    },
    [onDirtyChange]
  );

  // [STUDIO-18] Guard any reload or mutation that would replace `draftTree` / `syncOnMoveMap`
  // while the admin has unsaved channel order changes.
  const runWithReorderGuard = useCallback(
    (label, fn) => {
      if (positionDiff.hasChanges) {
        setPendingReorderGuardAction({ label, run: fn });
        return false;
      }
      fn();
      return true;
    },
    [positionDiff.hasChanges]
  );

  const allChannels = useMemo(() => flattenChannelsFromTree(draftTree), [draftTree]);
  const nonCategoryChannels = useMemo(
    () => allChannels.filter((c) => c.kind !== 'category'),
    [allChannels]
  );

  const selectedChannel = useMemo(
    () => findChannelInTree(originalTree, selectedChannelId),
    [originalTree, selectedChannelId]
  );

  const selectedBulkChannels = useMemo(
    () => nonCategoryChannels.filter((ch) => selectedBulkIds.has(ch.id)),
    [nonCategoryChannels, selectedBulkIds]
  );

  const stats = useMemo(() => {
    const categoriesCount = draftTree.categories.length;
    const channelsCount = nonCategoryChannels.length;
    const syncedCount = nonCategoryChannels.filter((c) => c.sync_status === 'synced').length;
    const customCount = nonCategoryChannels.filter((c) => c.sync_status === 'custom').length;
    const lockedCount = nonCategoryChannels.filter((c) => Boolean(c.lock_status)).length;
    return {
      categoriesCount,
      channelsCount,
      syncedCount,
      customCount,
      lockedCount,
    };
  }, [draftTree.categories.length, nonCategoryChannels]);

  const canEdit = Boolean(
    snapshot?.bot_connected &&
      snapshot?.actor_can_manage_channels &&
      snapshot?.bot_can_manage_channels
  );
  const canSyncPermissions = Boolean(
    canEdit && snapshot?.actor_can_sync_permissions && snapshot?.bot_can_manage_roles
  );
  const maxGuildChannels = snapshot?.max_guild_channels || 500;
  const atChannelLimit = Boolean(
    snapshot && (snapshot.total_channel_count ?? 0) >= maxGuildChannels
  );

  const ribbonMetrics = useMemo(() => {
    const metrics = [
      { id: 'categories', label: 'Categories', value: stats.categoriesCount, tone: 'neutral' },
      { id: 'channels', label: 'Channels', value: stats.channelsCount, tone: 'accent' },
      {
        id: 'custom',
        label: 'Custom Perms',
        value: stats.customCount,
        tone: stats.customCount > 0 ? 'warning' : 'neutral',
      },
    ];
    if (stats.lockedCount > 0) {
      metrics.push({
        id: 'locked',
        label: 'Locked',
        value: stats.lockedCount,
        tone: 'danger',
      });
    }
    if (positionDiff.hasChanges) {
      metrics.push({
        id: 'unsaved_order',
        label: 'Unsaved Order',
        value: positionDiff.updates.length,
        tone: 'warning',
      });
    }
    return metrics;
  }, [stats, positionDiff.hasChanges, positionDiff.updates.length]);

  const handleSelectChannel = useCallback(
    (channelId) => {
      if (channelId === selectedChannelId) {
        setMobileInspectorOpen(true);
        return;
      }
      if (inspectorDirty) {
        setPendingInspectorAction({ type: 'select', channelId });
        return;
      }
      setSelectedChannelId(channelId);
      setMobileInspectorOpen(true);
    },
    [selectedChannelId, inspectorDirty]
  );

  const handleCloseMobileInspector = useCallback(() => {
    if (inspectorDirty) {
      setPendingInspectorAction({ type: 'closeMobile' });
      return;
    }
    setMobileInspectorOpen(false);
  }, [inspectorDirty]);

  const handleToggleBulkChannel = useCallback((channelId) => {
    setSelectedBulkIds((prev) => {
      const next = new Set(prev);
      if (next.has(channelId)) next.delete(channelId);
      else next.add(channelId);
      return next;
    });
  }, []);

  const handleToggleBulkCategory = useCallback((childIds, shouldSelect) => {
    setSelectedBulkIds((prev) => {
      const next = new Set(prev);
      for (const id of childIds) {
        if (shouldSelect) next.add(id);
        else next.delete(id);
      }
      return next;
    });
  }, []);

  const handleReorderCategory = useCallback((categoryId, targetIndex) => {
    setDraftTree((prev) => reorderCategoryInTree(prev, categoryId, targetIndex));
  }, []);

  const handleMoveChannelUpDown = useCallback((channelId, delta) => {
    setDraftTree((prev) => reorderChannelWithinContainer(prev, channelId, delta));
  }, []);

  const handleMoveChannelCategory = useCallback((channelId, targetCategoryId) => {
    setDraftTree((prev) => moveChannelInTree(prev, channelId, targetCategoryId, null));
  }, []);

  const handleDropChannelOnTarget = useCallback((channelId, targetCategoryId, beforeChannelId) => {
    setDraftTree((prev) => moveChannelInTree(prev, channelId, targetCategoryId, beforeChannelId));
  }, []);

  const handleToggleSyncOnMove = useCallback((channelId, checked) => {
    setSyncOnMoveMap((prev) => ({ ...prev, [channelId]: checked }));
  }, []);

  const handleDiscardPositions = useCallback(() => {
    setDraftTree(originalTree);
    setSyncOnMoveMap({});
  }, [originalTree]);

  const handleSavePositions = async () => {
    if (!positionDiff.hasChanges || savingPositions) return;
    try {
      setSavingPositions(true);
      await apiFetch('/api/channels/positions', {
        method: 'PUT',
        body: JSON.stringify({ positions: positionDiff.updates }),
      });
      toast.success(`Saved order for ${positionDiff.updates.length} channel position(s).`);
      await loadStudio({ keepSelection: true });
      refreshMetadata?.();
    } catch (err) {
      toast.error(err?.message || 'Could not save channel order.');
    } finally {
      setSavingPositions(false);
    }
  };

  const executeSaveChannelSettings = async (channelId, patch) => {
    if (savingInspector) return;
    try {
      setSavingInspector(true);
      const res = await apiFetch(`/api/channels/${encodeURIComponent(channelId)}`, {
        method: 'PATCH',
        body: JSON.stringify(patch),
      });
      toast.success(`Saved settings for ${res?.kind === 'category' ? res.name : `#${res?.name || 'channel'}`}.`);
      setInspectorDirty(false);
      await loadStudio({ keepSelection: true, selectId: channelId });
      refreshMetadata?.();
    } catch (err) {
      toast.error(err?.message || 'Could not save channel settings.');
    } finally {
      setSavingInspector(false);
    }
  };

  const handleSaveChannelSettings = async (channelId, patch) => {
    if (savingInspector) return;
    if (positionDiff.hasChanges) {
      setPendingReorderGuardAction({
        label: 'saving channel settings',
        run: () => executeSaveChannelSettings(channelId, patch),
      });
      return;
    }
    await executeSaveChannelSettings(channelId, patch);
  };

  const handleConfirmSyncPermissions = async () => {
    if (!syncTarget || syncingChannel) return;
    const targetId = syncTarget.id;
    const targetName = syncTarget.name;
    try {
      setSyncingChannel(true);
      await apiFetch(`/api/channels/${encodeURIComponent(targetId)}/sync-permissions`, {
        method: 'POST',
      });
      toast.success(`Synced permissions for #${targetName} with its category.`);
      setSyncTarget(null);
      await loadStudio({ keepSelection: true, selectId: targetId });
      refreshMetadata?.();
    } catch (err) {
      toast.error(err?.message || 'Could not sync channel permissions.');
    } finally {
      setSyncingChannel(false);
    }
  };

  const handleCreateChannel = async (payload) => {
    if (creatingChannel) return;
    try {
      setCreatingChannel(true);
      const res = await apiFetch('/api/channels', {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      const label = res?.kind === 'category' ? `category ${res.name}` : `#${res?.name || payload.name}`;
      toast.success(`Created ${label}.`);
      setCreateModal({ open: false, kind: 'text', parentId: '' });
      await loadStudio({ keepSelection: true, selectId: res?.channel_id || null });
      refreshMetadata?.();
    } catch (err) {
      toast.error(err?.message || 'Could not create channel.');
    } finally {
      setCreatingChannel(false);
    }
  };

  const handleCloneChannel = async (sourceId, payload) => {
    if (cloningChannel) return;
    try {
      setCloningChannel(true);
      const res = await apiFetch(`/api/channels/${encodeURIComponent(sourceId)}/clone`, {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      toast.success(`Cloned channel into #${res?.name || payload.name}.`);
      setCloneTarget(null);
      await loadStudio({ keepSelection: true, selectId: res?.channel_id || null });
      refreshMetadata?.();
    } catch (err) {
      toast.error(err?.message || 'Could not clone channel.');
    } finally {
      setCloningChannel(false);
    }
  };

  const openDeleteDialog = useCallback((channel) => {
    setDeleteTarget(channel);
    setDeleteConfirmText('');
    setDeleteReason('');
  }, []);

  const deleteChildCount = useMemo(() => {
    if (!deleteTarget || deleteTarget.kind !== 'category') return 0;
    const group = originalTree.categories.find((g) => g.category.id === deleteTarget.id);
    return group ? group.channels.length : 0;
  }, [deleteTarget, originalTree.categories]);

  const deleteRequiresTypedName = Boolean(
    deleteTarget &&
      ((deleteTarget.usages || []).length > 0 ||
        Boolean(deleteTarget.lock_status) ||
        (deleteTarget.kind === 'category' && deleteChildCount > 0))
  );

  const deleteNameMatches =
    !deleteRequiresTypedName ||
    deleteConfirmText.trim() === (deleteTarget?.name || '');

  const handleConfirmDelete = async (stepUpToken) => {
    if (!deleteTarget || deletingChannel || !deleteNameMatches) return;
    const ch = deleteTarget;
    const hasUsages = (ch.usages || []).length > 0;
    const params = new URLSearchParams({
      confirm: 'true',
      acknowledge_bot_usage: hasUsages ? 'true' : 'false',
    });
    if (deleteReason.trim()) {
      params.set('reason', deleteReason.trim());
    }

    try {
      setDeletingChannel(true);
      const res = await apiFetch(
        `/api/channels/${encodeURIComponent(ch.id)}?${params.toString()}`,
        {
          method: 'DELETE',
          headers: stepUpToken ? { [STEP_UP_HEADER_NAME]: stepUpToken } : {},
        }
      );
      const orphanNote =
        res?.orphaned_children_count > 0
          ? ` (${res.orphaned_children_count} child channel(s) moved to Uncategorized)`
          : '';
      toast.success(
        `Deleted ${ch.kind === 'category' ? `category ${ch.name}` : `#${ch.name}`}${orphanNote}.`
      );
      setDeleteTarget(null);
      setMobileInspectorOpen(false);
      await loadStudio({ keepSelection: false });
      refreshMetadata?.();
    } catch (err) {
      if (err?.status === 409 && err?.code === 'channel_in_bot_use') {
        toast.warning(
          err.message ||
            'This channel is referenced by bot features. Review the linked usages and type the channel name to confirm.'
        );
        const refreshedTree = await loadStudio({ keepSelection: true, selectId: ch.id });
        const refreshedChannel = refreshedTree ? findChannelInTree(refreshedTree, ch.id) : null;
        if (refreshedChannel) {
          setDeleteTarget(refreshedChannel);
          setDeleteConfirmText('');
        }
      } else if (err?.code === 'step_up_invalid' || err?.code === 'step_up_required') {
        toast.error(err?.message || 'Step-up confirmation expired. Request a fresh confirmation.');
        throw err;
      } else {
        toast.error(err?.message || 'Could not delete channel.');
      }
    } finally {
      setDeletingChannel(false);
    }
  };

  const executeBulkRequest = async (payload) => {
    if (runningBulk) return false;
    try {
      setRunningBulk(true);
      const res = await apiFetch('/api/channels/bulk', {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      const updatedCount = res?.updated?.length || 0;
      const skippedItems = Array.isArray(res?.skipped) ? res.skipped : [];
      const failedItems = Array.isArray(res?.failed) ? res.failed : [];
      const skippedCount = skippedItems.length;
      const failedCount = failedItems.length;
      if (failedCount > 0) {
        toast.warning(
          `Bulk update finished: ${updatedCount} updated, ${skippedCount} skipped, ${failedCount} failed.`
        );
        // [STUDIO-11] Keep failed channel IDs selected so staff can immediately inspect or retry them.
        setSelectedBulkIds(new Set(failedItems.map((item) => item.channel_id)));
        setBulkResultSummary({
          action: res?.action || payload.action,
          updatedCount,
          skipped: skippedItems,
          failed: failedItems,
        });
      } else {
        toast.success(
          `Bulk update finished: ${updatedCount} updated${skippedCount > 0 ? `, ${skippedCount} skipped` : ''}.`
        );
        setSelectedBulkIds(new Set());
        setBulkResultSummary(
          skippedCount > 0
            ? {
                action: res?.action || payload.action,
                updatedCount,
                skipped: skippedItems,
                failed: [],
              }
            : null
        );
      }
      await loadStudio({ keepSelection: true });
      refreshMetadata?.();
      return failedCount === 0;
    } catch (err) {
      toast.error(err?.message || 'Could not complete bulk channel update.');
      return false;
    } finally {
      setRunningBulk(false);
    }
  };

  const handleExecuteBulk = async (payload) => {
    if (runningBulk) return false;
    if (positionDiff.hasChanges) {
      setPendingReorderGuardAction({
        label: 'running this bulk channel update',
        run: () => executeBulkRequest(payload),
      });
      return false;
    }
    return executeBulkRequest(payload);
  };

  return (
    <PageGuideLayout
      pageKey="channels"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Channels & Categories"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={loading}
                onClick={() =>
                  runWithReorderGuard('refreshing channels', () =>
                    loadStudio({ keepSelection: true })
                  )
                }
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              <button
                type="button"
                disabled={!canEdit || atChannelLimit}
                title={
                  atChannelLimit
                    ? `Discord server channel limit reached (${maxGuildChannels} channels).`
                    : 'Create a new Discord category'
                }
                onClick={() =>
                  runWithReorderGuard('creating a category', () =>
                    setCreateModal({ open: true, kind: 'category', parentId: '' })
                  )
                }
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border disabled:opacity-45 disabled:cursor-not-allowed"
              >
                <FolderPlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                New Category
              </button>
              <button
                type="button"
                disabled={!canEdit || atChannelLimit}
                title={
                  atChannelLimit
                    ? `Discord server channel limit reached (${maxGuildChannels} channels).`
                    : 'Create a new Discord channel'
                }
                onClick={() =>
                  runWithReorderGuard('creating a channel', () =>
                    setCreateModal({ open: true, kind: 'text', parentId: '' })
                  )
                }
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-45 disabled:cursor-not-allowed"
              >
                <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                New Channel
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <div className={`space-y-5 ${selectedBulkChannels.length > 0 ? 'pb-28' : ''}`}>
        {/* Clean Eyebrow-Free Dispatch Ledger Header */}
        <header className="space-y-3">
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <section
              aria-label="Channels and categories overview"
              className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card"
            >
              <div className="xl:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
                <div>
                  <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold text-ink tracking-tight">
                    Channels &amp; Categories Studio
                  </h1>
                  <p className="text-sm text-ink-secondary mt-1 max-w-[65ch] leading-relaxed">
                    Organize server categories, edit channel topics, slowmode, voice limits, and forum tags, sync category permissions, and run safe bulk updates.
                  </p>
                </div>
              </div>

              {snapshot && (
                <div className="xl:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Server Capacity
                    </span>
                    <span className="text-sm font-mono font-bold text-ink tabular-nums">
                      {snapshot.total_channel_count} / {snapshot.max_guild_channels} channels
                    </span>
                    <span className="text-[11px] text-ink-muted">
                      {atChannelLimit ? 'Limit reached' : `${stats.categoriesCount} categories`}
                    </span>
                  </div>
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Permission Sync
                    </span>
                    <span className="text-sm font-mono font-bold text-ink tabular-nums">
                      {stats.syncedCount} synced / {stats.customCount} custom
                    </span>
                    <span className="text-[11px] text-ink-muted">Category inheritance</span>
                  </div>
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Voice Bitrate Cap
                    </span>
                    <span className="text-sm font-mono font-bold text-ink tabular-nums">
                      {formatBitrateKbps(snapshot.guild_max_bitrate)} (Tier {snapshot.premium_tier})
                    </span>
                    <span className="text-[11px] text-ink-muted">Server boost ceiling</span>
                  </div>
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Community Server
                    </span>
                    <span className="text-sm font-semibold text-ink">
                      {snapshot.has_community ? 'Enabled (Forum & Stage ready)' : 'Standard Server'}
                    </span>
                    <span className="text-[11px] text-ink-muted">Channel capabilities</span>
                  </div>
                </div>
              )}
            </section>
          </div>

          {/* Contextual Warning Banners */}
          {loadError && (
            <div
              role="alert"
              className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-2"
            >
              <span>{loadError}</span>
              <button
                type="button"
                onClick={() => loadStudio({ keepSelection: true })}
                className="wlm-pressable px-3 py-1 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
              >
                Retry
              </button>
            </div>
          )}

          {bulkResultSummary && (
            <div
              role="status"
              className={`rounded-xl border px-4 py-3 text-xs space-y-2 ${
                bulkResultSummary.failed.length > 0
                  ? 'bg-clay-bg border-clay-border text-clay-ink'
                  : 'bg-ochre-bg border-ochre-border text-ochre-ink'
              }`}
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="font-semibold">
                  Bulk update summary ({bulkResultSummary.action}): {bulkResultSummary.updatedCount}{' '}
                  updated
                  {bulkResultSummary.skipped.length > 0
                    ? `, ${bulkResultSummary.skipped.length} skipped`
                    : ''}
                  {bulkResultSummary.failed.length > 0
                    ? `, ${bulkResultSummary.failed.length} failed (kept selected for retry)`
                    : ''}
                </p>
                <button
                  type="button"
                  onClick={() => setBulkResultSummary(null)}
                  className="wlm-pressable px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-card border border-line text-ink hover:bg-hover"
                >
                  Dismiss
                </button>
              </div>
              {bulkResultSummary.failed.length > 0 && (
                <ul className="space-y-1 list-disc list-inside text-ink-secondary">
                  {bulkResultSummary.failed.map((item) => (
                    <li key={`fail-${item.channel_id}`}>
                      <span className="font-semibold text-ink">#{item.name}</span>: {item.error}
                    </li>
                  ))}
                </ul>
              )}
              {bulkResultSummary.skipped.length > 0 && (
                <ul className="space-y-1 list-disc list-inside text-ink-secondary">
                  {bulkResultSummary.skipped.map((item) => (
                    <li key={`skip-${item.channel_id}`}>
                      <span className="font-semibold text-ink">#{item.name}</span> (skipped):{' '}
                      {item.reason}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}

          {snapshot && !snapshot.bot_connected && (
            <div
              role="status"
              className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-sm text-ochre-ink flex items-start gap-2.5"
            >
              <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
              <div>
                <p className="font-semibold">Discord bot is currently offline</p>
                <p className="text-xs text-ink-secondary mt-0.5">
                  Reconnect the bot to load the live channel tree and make structural changes.
                </p>
              </div>
            </div>
          )}

          {snapshot?.bot_connected && snapshot.hidden_channel_count > 0 && (
            <div className="rounded-xl bg-sky-bg border border-sky-border px-4 py-2.5 text-xs text-sky-ink">
              {snapshot.hidden_channel_count} private channel
              {snapshot.hidden_channel_count === 1 ? ' is' : 's are'} hidden from the bot and omitted from this tree.
            </div>
          )}

          {snapshot?.bot_connected && (!snapshot.bot_can_manage_channels || !snapshot.actor_can_manage_channels) && (
            <div className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-xs text-ochre-ink flex items-start gap-2.5">
              <ShieldExclamationIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
              <div>
                <p className="font-semibold">Read-only mode active</p>
                <p className="text-ink-secondary mt-0.5">
                  {!snapshot.bot_can_manage_channels
                    ? 'Grant the bot Manage Channels in Discord to create, edit, reorder, or delete channels.'
                    : 'Your Discord account needs Administrator or Manage Channels in this server to make live channel changes.'}
                </p>
              </div>
            </div>
          )}
        </header>

        {/* Loading Skeleton */}
        {loading && !snapshot ? (
          <div className="grid grid-cols-1 xl:grid-cols-[minmax(0,3fr)_minmax(360px,2fr)] gap-5">
            <div className="wlm-ledger rounded-xl p-5 space-y-3">
              <div className="wlm-skeleton h-10 w-full" />
              <div className="wlm-skeleton h-12 w-full" />
              <div className="wlm-skeleton h-12 w-full" />
              <div className="wlm-skeleton h-12 w-full" />
            </div>
            <div className="wlm-ledger rounded-xl p-5 space-y-3">
              <div className="wlm-skeleton h-8 w-2/3" />
              <div className="wlm-skeleton h-20 w-full" />
              <div className="wlm-skeleton h-32 w-full" />
            </div>
          </div>
        ) : snapshot?.bot_connected ? (
          /* 60/40 Split Studio Workspace */
          <div className="grid grid-cols-1 xl:grid-cols-[minmax(0,3fr)_minmax(360px,2fr)] gap-5 items-start">
            <ChannelTreePane
              tree={draftTree}
              selectedChannelId={selectedChannelId}
              selectedBulkIds={selectedBulkIds}
              canEdit={canEdit}
              canSyncPermissions={canSyncPermissions}
              atChannelLimit={atChannelLimit}
              maxCategoryChildren={snapshot.max_category_children || 50}
              positionDiff={positionDiff}
              syncOnMoveMap={syncOnMoveMap}
              savingPositions={savingPositions}
              onSelectChannel={handleSelectChannel}
              onToggleBulkChannel={handleToggleBulkChannel}
              onToggleBulkCategory={handleToggleBulkCategory}
              onReorderCategory={handleReorderCategory}
              onMoveChannelUpDown={handleMoveChannelUpDown}
              onMoveChannelCategory={handleMoveChannelCategory}
              onDropChannelOnTarget={handleDropChannelOnTarget}
              onToggleSyncOnMove={handleToggleSyncOnMove}
              onDiscardPositions={handleDiscardPositions}
              onSavePositions={handleSavePositions}
              onQuickCreateInCategory={(catId) =>
                runWithReorderGuard('creating a channel', () =>
                  setCreateModal({ open: true, kind: 'text', parentId: catId })
                )
              }
            />

            <ChannelInspectorPane
              channel={selectedChannel}
              guildId={guildId}
              categories={originalTree.categories}
              guildEmojis={snapshot.guild_emojis || []}
              guildMaxBitrate={snapshot.guild_max_bitrate || 96000}
              stageMaxBitrate={snapshot.stage_max_bitrate || 64000}
              hasNewsFeature={Boolean(snapshot.has_news_feature)}
              canEdit={canEdit}
              atChannelLimit={atChannelLimit}
              saving={savingInspector}
              syncing={syncingChannel}
              mobileOpen={mobileInspectorOpen}
              onCloseMobile={handleCloseMobileInspector}
              onDirtyChange={setInspectorDirty}
              onSave={handleSaveChannelSettings}
              onRequestSync={(ch) =>
                runWithReorderGuard('syncing channel permissions', () => setSyncTarget(ch))
              }
              onRequestClone={(ch) =>
                runWithReorderGuard('cloning a channel', () => setCloneTarget(ch))
              }
              onRequestDelete={(ch) =>
                runWithReorderGuard('deleting a channel', () => openDeleteDialog(ch))
              }
            />
          </div>
        ) : null}
      </div>

      {/* Floating Bulk Action Bar */}
      {canEdit && (
        <BulkChannelActionBar
          selectedChannels={selectedBulkChannels}
          categories={originalTree.categories}
          canSyncPermissions={canSyncPermissions}
          busy={runningBulk}
          onClearSelection={() => setSelectedBulkIds(new Set())}
          onExecuteBulk={handleExecuteBulk}
        />
      )}

      {/* Create Channel / Category Modal */}
      <ChannelCreateModal
        open={createModal.open}
        initialKind={createModal.kind}
        initialParentId={createModal.parentId}
        categories={originalTree.categories}
        guildEmojis={snapshot?.guild_emojis || []}
        hasCommunity={Boolean(snapshot?.has_community)}
        hasNewsFeature={Boolean(snapshot?.has_news_feature)}
        guildMaxBitrate={snapshot?.guild_max_bitrate || 96000}
        stageMaxBitrate={snapshot?.stage_max_bitrate || 64000}
        canSyncPermissions={canSyncPermissions}
        busy={creatingChannel}
        onClose={() => setCreateModal({ open: false, kind: 'text', parentId: '' })}
        onCreate={handleCreateChannel}
      />

      {/* Clone Channel Modal */}
      <ChannelCloneModal
        open={Boolean(cloneTarget)}
        sourceChannel={cloneTarget}
        categories={originalTree.categories}
        canSyncPermissions={canSyncPermissions}
        busy={cloningChannel}
        onClose={() => setCloneTarget(null)}
        onClone={handleCloneChannel}
      />

      {/* Sync Permissions Confirmation */}
      <ConfirmDialog
        open={Boolean(syncTarget)}
        variant="warning"
        title={`Sync permissions for #${syncTarget?.name || ''}?`}
        description={`This will replace all custom permission overwrites on #${syncTarget?.name || ''} with the exact overwrites from ${syncTarget?.parent_name || 'its parent category'}.`}
        confirmLabel="Sync Permissions"
        busy={syncingChannel}
        onConfirm={handleConfirmSyncPermissions}
        onCancel={() => setSyncTarget(null)}
      />

      {/* Unsaved Inspector Switch / Mobile Drawer Close Guard */}
      <ConfirmDialog
        open={Boolean(pendingInspectorAction)}
        variant="warning"
        title="Discard unsaved channel edits?"
        description={
          pendingInspectorAction?.type === 'closeMobile'
            ? 'You have unsaved edits in the current channel inspector. Closing the inspector now will discard those edits.'
            : 'You have unsaved edits in the current channel inspector. Switching channels now will discard those edits.'
        }
        confirmLabel="Discard Edits"
        cancelLabel="Stay Here"
        onConfirm={() => {
          const action = pendingInspectorAction;
          setPendingInspectorAction(null);
          setInspectorDirty(false);
          if (action?.type === 'closeMobile') {
            setMobileInspectorOpen(false);
          } else if (action?.type === 'select' && action.channelId) {
            setSelectedChannelId(action.channelId);
            setMobileInspectorOpen(true);
          }
        }}
        onCancel={() => setPendingInspectorAction(null)}
      />

      {/* Unsaved Channel Order Guard */}
      <ConfirmDialog
        open={Boolean(pendingReorderGuardAction)}
        variant="warning"
        title="Discard unsaved channel order changes?"
        description={`You have ${positionDiff.updates.length} unsaved channel position change${positionDiff.updates.length === 1 ? '' : 's'}. Continuing with ${pendingReorderGuardAction?.label || 'this action'} will reload the server channel tree and discard your draft order.`}
        confirmLabel="Discard Order & Continue"
        cancelLabel="Stay Here"
        onConfirm={() => {
          const next = pendingReorderGuardAction;
          setPendingReorderGuardAction(null);
          setDraftTree(originalTree);
          setSyncOnMoveMap({});
          next?.run?.();
        }}
        onCancel={() => setPendingReorderGuardAction(null)}
      />

      {/* Delete Channel / Category Step-Up Confirmation */}
      <StepUpConfirmModal
        open={Boolean(deleteTarget)}
        actionType="channel_delete"
        targetId={deleteTarget ? String(deleteTarget.id) : ''}
        variant="danger"
        title={`Delete ${deleteTarget?.kind === 'category' ? `category ${deleteTarget.name}` : `#${deleteTarget?.name || ''}`}?`}
        description="Deleting a channel in Discord permanently removes the channel and its message history, and clears linked bot configuration references. This cannot be undone."
        confirmLabel={deleteTarget?.kind === 'category' ? 'Delete Category' : 'Delete Channel'}
        confirmDisabled={!deleteNameMatches}
        busy={deletingChannel}
        onConfirm={handleConfirmDelete}
        onCancel={() => setDeleteTarget(null)}
      >
        {deleteTarget && (
          <div className="space-y-3 text-xs">
            {deleteTarget.kind === 'category' && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3 text-ochre-ink">
                {deleteChildCount > 0 ? (
                  <p>
                    Deleting this category will move its <strong>{deleteChildCount}</strong> child channel
                    {deleteChildCount === 1 ? '' : 's'} to Uncategorized without deleting them. Each channel will keep its current permission overwrites.
                  </p>
                ) : (
                  <p>This category currently has no child channels.</p>
                )}
              </div>
            )}

            {(deleteTarget.usages || []).length > 0 && (
              <div className="rounded-xl bg-clay-bg border border-clay-border p-3 space-y-1.5 text-clay-ink">
                <p className="font-semibold">
                  Warning: Linked to {deleteTarget.usages.length} bot or server feature
                  {deleteTarget.usages.length === 1 ? '' : 's'}
                </p>
                <div className="flex flex-wrap gap-1.5">
                  {deleteTarget.usages.map((u) => (
                    <span
                      key={`${u.key}-${u.label}`}
                      className="px-2 py-0.5 rounded-md bg-card border border-clay-border text-clay-ink font-medium"
                    >
                      {u.label}
                    </span>
                  ))}
                </div>
              </div>
            )}

            {deleteTarget.lock_status && (
              <div className="rounded-xl bg-clay-bg border border-clay-border p-3 text-clay-ink">
                This channel currently has an active /lock. Deleting it will automatically remove its stored lock record.
              </div>
            )}

            <div>
              <label htmlFor="delete-channel-reason" className="block font-medium text-ink-secondary mb-1">
                Audit log reason (optional)
              </label>
              <input
                id="delete-channel-reason"
                type="text"
                maxLength={250}
                value={deleteReason}
                placeholder="Example: Retiring old event channel"
                onChange={(e) => setDeleteReason(e.target.value)}
                className="w-full px-3 py-1.5 rounded-xl bg-inset border border-line text-ink"
              />
            </div>

            {deleteRequiresTypedName && (
              <div>
                <label htmlFor="delete-channel-confirm-name" className="block font-medium text-ink-secondary mb-1">
                  Type <code className="font-mono font-bold text-ink">{deleteTarget.name}</code> to confirm deletion
                </label>
                <input
                  id="delete-channel-confirm-name"
                  type="text"
                  value={deleteConfirmText}
                  placeholder={deleteTarget.name}
                  onChange={(e) => setDeleteConfirmText(e.target.value)}
                  className="w-full px-3 py-1.5 rounded-xl bg-inset border border-line text-ink font-mono"
                />
              </div>
            )}
          </div>
        )}
      </StepUpConfirmModal>
    </PageGuideLayout>
  );
}

export default ChannelsStudio;
