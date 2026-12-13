import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  AcademicCapIcon,
  ArrowDownTrayIcon,
  ArrowPathIcon,
  PlusIcon,
  TagIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, guildPath, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { isSandboxGuildId } from '../sandbox/constants';
import { useScrollSpy } from '../hooks/useScrollSpy';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, resolveServerLabels } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import MemberStatsSection from '../components/members/MemberStatsSection';
import MemberFilterBar from '../components/members/MemberFilterBar';
import MemberTable from '../components/members/MemberTable';
import BulkRoleModal from '../components/members/BulkRoleModal';
import { GraduateConfirmModal, QuickApproveModal } from '../components/welcome/WelcomeWagonModals';
import { IssueWarningModal } from '../components/moderation/ModerationModals';

function defaultDirForSort(sortKey) {
  return sortKey === 'display_name' ? 'asc' : 'desc';
}

function Members({ user }) {
  const toast = useToast();
  const { openDossier, refreshTick, notifyMutation } = useDossier();
  const guildMeta = useGuildMetadata();
  const { guildId, roles, getRole, rehearsalMode } = guildMeta;
  const liveActionsPaused = rehearsalMode && !isSandboxGuildId(guildId);
  const labels = useMemo(() => resolveServerLabels({ guildMeta, roles }), [guildMeta, roles]);
  const [searchParams, setSearchParams] = useSearchParams();

  const caps = user?.capabilities;
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canManageWelcomeWagon = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));

  // Query & filter state (initialized from URL search params for deep-linking)
  const [search, setSearch] = useState(() => searchParams.get('q') || '');
  const [status, setStatus] = useState(() => searchParams.get('status') || 'all');
  const [roleId, setRoleId] = useState(() => searchParams.get('role_id') || '');
  const [presence, setPresence] = useState(() => searchParams.get('presence') || 'all');
  const [includeBots, setIncludeBots] = useState(
    () => searchParams.get('include_bots') === 'true'
  );
  const [sort, setSort] = useState(() => searchParams.get('sort') || 'display_name');
  const [dir, setDir] = useState(
    () => searchParams.get('dir') || defaultDirForSort(searchParams.get('sort') || 'display_name')
  );
  const [pageSize, setPageSize] = useState(25);
  const [offset, setOffset] = useState(0);

  // Server data
  const [stats, setStats] = useState(null);
  const [directory, setDirectory] = useState(null);
  const [loadingDir, setLoadingDir] = useState(true);
  const [directoryError, setDirectoryError] = useState(null);
  const [refreshing, setRefreshing] = useState(false);
  const [exporting, setExporting] = useState(false);

  // Selection & modal state
  const [selectedIds, setSelectedIds] = useState([]);
  const selectedIdsRef = useRef([]);
  selectedIdsRef.current = selectedIds;
  const [selectedCache, setSelectedCache] = useState({});
  const [bulkFailures, setBulkFailures] = useState([]);
  const [bulkRoleOpen, setBulkRoleOpen] = useState(false);
  const [gradModalMembers, setGradModalMembers] = useState([]);
  const [approveTarget, setApproveTarget] = useState(null);
  const [issueWarnOpen, setIssueWarnOpen] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);
  const lastWrittenSearchRef = useRef(searchParams.toString());
  const statsGuard = useAbortableRequest();
  const dirGuard = useAbortableRequest();

  const partialDirectory = Boolean(directory?.bot_connected &&
    directory.cached_members < directory.total_guild_members);
  const cappedExport = Boolean(directory?.csv_row_limit && directory.filtered_count > directory.csv_row_limit);
  const partialExport = partialDirectory || cappedExport;
  const memberChapters = useMemo(
    () => [
      { id: 'members-roster', label: 'Directory' },
      { id: 'members-stats', label: 'Stats' },
      { id: 'members-analytics', label: 'Analytics' },
    ],
    []
  );

  const { activeId: activeChapterId, jumpTo: jumpToChapter } = useScrollSpy(
    memberChapters.map((c) => c.id),
    { scrollContainerId: 'main-content', offsetPx: 150 }
  );

  const buildFilterParams = useCallback(
    (includePagination = true) => {
      const params = new URLSearchParams();
      const term = search.trim().replace(/^<@!?(\d+)>$/, '$1').replace(/^@/, '');
      if (term) params.set('q', term);
      if (status && status !== 'all') params.set('status', status);
      if (roleId) params.set('role_id', roleId);
      if (presence && presence !== 'all') params.set('presence', presence);
      if (includeBots) params.set('include_bots', 'true');
      if (sort) params.set('sort', sort);
      if (dir) params.set('dir', dir);
      if (includePagination) {
        params.set('limit', String(pageSize));
        params.set('offset', String(offset));
      }
      return params;
    },
    [search, status, roleId, presence, includeBots, sort, dir, pageSize, offset]
  );

  // Re-sync filter state whenever external navigation or browser history updates URL query params
  const searchString = searchParams.toString();
  const externalNavigation = searchString !== lastWrittenSearchRef.current;
  useEffect(() => {
    if (!externalNavigation) return;
    lastWrittenSearchRef.current = searchString;
    const nextSort = searchParams.get('sort') || 'display_name';
    setSearch(searchParams.get('q') || '');
    setStatus(searchParams.get('status') || 'all');
    setRoleId(searchParams.get('role_id') || '');
    setPresence(searchParams.get('presence') || 'all');
    setIncludeBots(searchParams.get('include_bots') === 'true');
    setSort(nextSort);
    setDir(searchParams.get('dir') || defaultDirForSort(nextSort));
    setOffset(0);
    setSelectedIds([]);
  }, [externalNavigation, searchString, searchParams]);

  // Keep URL search params tidy for shareable filtered views
  useEffect(() => {
    if (externalNavigation) return;
    const next = new URLSearchParams();
    if (search.trim()) next.set('q', search.trim());
    if (status !== 'all') next.set('status', status);
    if (roleId) next.set('role_id', roleId);
    if (presence !== 'all') next.set('presence', presence);
    if (includeBots) next.set('include_bots', 'true');
    if (sort !== 'display_name') next.set('sort', sort);
    if (dir !== defaultDirForSort(sort)) next.set('dir', dir);
    const nextStr = next.toString();
    if (nextStr !== lastWrittenSearchRef.current) {
      lastWrittenSearchRef.current = nextStr;
      setSearchParams(next, { replace: true });
    }
  }, [search, status, roleId, presence, includeBots, sort, dir, setSearchParams, externalNavigation]);

  const loadStats = useCallback(async () => {
    const { signal, isCurrent } = statsGuard.begin();
    try {
      const data = await apiFetch('/api/members/stats', { signal });
      if (!isCurrent()) return;
      setStats(data);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setStats(null);
      throw err;
    }
  }, [statsGuard]);

  const loadDirectory = useCallback(async () => {
    const { signal, isCurrent } = dirGuard.begin();
    try {
      setLoadingDir(true);
      setDirectoryError(null);
      const params = buildFilterParams(true);
      const data = await apiFetch(`/api/members/directory?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const totalFiltered = data.filtered_count ?? 0;
      if (offset > 0 && (totalFiltered === 0 || offset >= totalFiltered)) {
        setOffset(totalFiltered === 0 ? 0 : Math.floor((totalFiltered - 1) / pageSize) * pageSize);
        return;
      }
      setDirectory(data);
      // Keep only active cross-page selections plus the current page in cache so memory stays bounded
      setSelectedCache((prev) => {
        const next = {};
        for (const id of selectedIdsRef.current) {
          if (prev[id]) next[id] = prev[id];
        }
        for (const m of data.members || []) {
          next[m.id] = m;
        }
        return next;
      });
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setDirectory(null);
      setDirectoryError(err.message || 'Could not load members.');
    } finally {
      if (isCurrent()) setLoadingDir(false);
    }
  }, [buildFilterParams, offset, pageSize, dirGuard]);

  // Clear cross-page selection cache when switching guilds
  useEffect(() => {
    setSelectedIds([]);
    setSelectedCache({});
    setBulkFailures([]);
    setBulkRoleOpen(false);
  }, [guildId]);

  // Prune unselected historical page entries whenever selection or current page changes
  useEffect(() => {
    const activeSet = new Set(selectedIds);
    const pageIds = new Set((directory?.members || []).map((m) => m.id));
    setSelectedCache((prev) => {
      const keys = Object.keys(prev);
      if (keys.length === 0) return prev;
      let pruned = false;
      const next = {};
      for (const key of keys) {
        if (activeSet.has(key) || pageIds.has(key)) {
          next[key] = prev[key];
        } else {
          pruned = true;
        }
      }
      return pruned ? next : prev;
    });
  }, [selectedIds, directory]);

  // Load stats on mount & after mutations
  useEffect(() => {
    loadStats().catch((err) => {
      if (!isAbortError(err)) toast.error(`Couldn't load member stats: ${err.message}`);
    });
  }, [loadStats, refreshTick, toast]);

  // Load directory whenever filters/pagination/mutations change (debounced for search typing)
  useEffect(() => {
    setLoadingDir(true);
    setDirectoryError(null);
    const timer = window.setTimeout(loadDirectory, search.trim() ? 220 : 0);
    return () => {
      window.clearTimeout(timer);
      dirGuard.abort();
    };
  }, [loadDirectory, search, refreshTick, dirGuard]);

  const refreshAll = useCallback(async () => {
    try {
      setRefreshing(true);
      await Promise.all([loadStats(), loadDirectory()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRefreshing(false);
    }
  }, [loadStats, loadDirectory, toast]);

  const hasActiveFilters =
    Boolean(search.trim()) ||
    status !== 'all' ||
    Boolean(roleId) ||
    presence !== 'all' ||
    includeBots ||
    sort !== 'display_name' ||
    dir !== 'asc';

  const handleResetFilters = () => {
    setSearch('');
    setStatus('all');
    setRoleId('');
    setPresence('all');
    setIncludeBots(false);
    setSort('display_name');
    setDir('asc');
    setOffset(0);
    setSelectedIds([]);
  };

  const handleSortChange = (nextSort) => {
    setSort(nextSort);
    setDir(defaultDirForSort(nextSort));
    setOffset(0);
  };

  const handleQuickFilter = (nextStatus) => {
    setStatus(nextStatus);
    setOffset(0);
    setSelectedIds([]);
  };

  const handleSelectRole = (nextRoleId) => {
    setRoleId(nextRoleId);
    setOffset(0);
    setSelectedIds([]);
  };

  const handleToggleSelect = (id) => {
    setSelectedIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleToggleSelectPage = (pageIds) => {
    const allChecked = pageIds.length > 0 && pageIds.every((id) => selectedIds.includes(id));
    if (allChecked) {
      setSelectedIds((prev) => prev.filter((id) => !pageIds.includes(id)));
    } else {
      setSelectedIds((prev) => Array.from(new Set([...prev, ...pageIds])));
    }
  };

  const selectedNewInTownMembers = useMemo(
    () =>
      selectedIds
        .map((id) => selectedCache[id])
        .filter(
          (m) =>
            m && !m.graduation_queued &&
            (m.onboarding_status === 'new_in_town' || m.onboarding_status === 'ready_to_graduate')
        ),
    [selectedIds, selectedCache]
  );

  const handleCopyId = async (id, name) => {
    try {
      await navigator.clipboard.writeText(id);
      toast.info(`Copied Discord ID for ${name} (${id}).`);
    } catch {
      toast.info(`Discord ID: ${id}`);
    }
  };

  const handleExportCsv = async () => {
    try {
      setExporting(true);
      const params = buildFilterParams(false);
      const { filename, truncated } = await apiDownload(`/api/members/directory.csv?${params.toString()}`, {
        returnMeta: true,
        filenameFallback: partialExport ? 'wlm-members-directory-partial.csv' : 'wlm-members-directory.csv',
      });
      if (truncated) toast.warning(`Downloaded ${filename}. This is a partial directory export.`);
      else toast.success(`Downloaded ${filename}.`);
    } catch (err) {
      toast.error(`CSV export failed: ${err.message}`);
    } finally {
      setExporting(false);
    }
  };

  const handleConfirmBulkRole = async ({ role_id, mode, reason }) => {
    try {
      setActionBusy(true);
      const res = await apiFetch('/api/members/bulk/roles', {
        method: 'POST',
        body: JSON.stringify({
          user_ids: selectedIds,
          role_id,
          mode,
          reason,
        }),
      });
      const parts = [];
      if (res.updated.length) parts.push(`${res.updated.length} updated`);
      if (res.skipped.length) parts.push(`${res.skipped.length} unchanged`);
      if (res.failed.length) parts.push(`${res.failed.length} failed`);

      const summary = `@${res.role_name}: ${parts.join(', ') || 'no changes'}.`;
      if (res.updated.length === 0 && res.failed.length > 0) {
        toast.error(`Bulk role update failed: ${summary}`);
      } else if (res.failed.length > 0) {
        toast.warning(`Bulk role update finished with issues: ${summary}`);
      } else {
        toast.success(`Bulk role update complete: ${summary}`);
      }
      setBulkFailures(res.failed.map((failure) => ({
        ...failure,
        name: selectedCache[failure.user_id]?.display_name,
      })));
      setSelectedIds(res.failed.map((failure) => failure.user_id));
      if (res.failed.length === 0) setBulkRoleOpen(false);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setActionBusy(false);
    }
  };

  const handleConfirmGraduate = async ({ announce, channelId }) => {
    if (!gradModalMembers.length) return;
    try {
      setActionBusy(true);
      let graduatedIds = gradModalMembers.map((m) => m.id);
      if (gradModalMembers.length === 1) {
        const m = gradModalMembers[0];
        const res = await apiFetch(`/api/welcome-wagon/graduate/${encodeURIComponent(m.id)}`, {
          method: 'POST',
          body: JSON.stringify({ announce, channel_id: channelId }),
        });
        toast.success(
          res.status === 'graduated'
            ? `Graduated ${m.display_name}${res.announced ? ' and posted celebration card!' : '!'}`
            : `Queued graduation for ${m.display_name} until the bot reconnects.`
        );
      } else {
        const res = await apiFetch('/api/welcome-wagon/graduate/batch', {
          method: 'POST',
          body: JSON.stringify({
            user_ids: graduatedIds,
            announce,
            channel_id: channelId,
          }),
        });
        graduatedIds = graduatedIds.filter((id) => !res.failed.includes(id));
        const parts = [];
        if (res.graduated.length) parts.push(`${res.graduated.length} graduated`);
        if (res.queued.length) parts.push(`${res.queued.length} queued`);
        if (res.skipped.length) parts.push(`${res.skipped.length} skipped`);
        if (res.failed.length) parts.push(`${res.failed.length} failed`);
        if (res.announced) parts.push('celebration posted');
        if (res.graduated.length === 0 && res.queued.length === 0 && res.failed.length > 0) {
          toast.error(`Batch graduation could not complete: ${parts.join(', ')}.`);
        } else if (res.failed.length > 0) {
          toast.warning(`Batch graduation finished with issues: ${parts.join(', ')}.`);
        } else {
          toast.success(`Batch graduation complete: ${parts.join(', ')}.`);
        }
      }
      setSelectedIds((prev) => prev.filter((id) => !graduatedIds.includes(id)));
      setSelectedCache((prev) => {
        const next = { ...prev };
        for (const id of graduatedIds) {
          delete next[id];
        }
        return next;
      });
      setGradModalMembers([]);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setActionBusy(false);
    }
  };

  const handleConfirmApprove = async (payload) => {
    if (!approveTarget) return;
    try {
      setActionBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(approveTarget.id)}/approve`, {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      if (res.status === 'already_approved') {
        toast.info(`${res.display_name} is already approved.`);
      } else if (res.pronoun_warning) {
        toast.warning(`Approved ${res.display_name}. ${res.pronoun_warning}`);
      } else {
        toast.success(
          `Approved ${res.display_name}${
            res.granted_new_in_town ? ` and added ${labels.newcomerRole}!` : '!'
          }`
        );
      }
      setApproveTarget(null);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setActionBusy(false);
    }
  };

  const handleIssueWarning = async (payload) => {
    try {
      setActionBusy(true);
      const res = await apiFetch('/api/warnings', {
        method: 'POST',
        body: JSON.stringify({
          user_id: payload.user_id,
          severity: payload.severity,
          reason: payload.reason,
          dm_user: payload.dm_user,
        }),
      });
      toast.success(
        `Issued ${payload.severity === 'red' ? 'Red' : 'Yellow'} warning to ${payload.display_name} (${
          res.dm_sent ? 'DM sent' : 'no DM sent'
        }).`
      );
      setIssueWarnOpen(false);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setActionBusy(false);
    }
  };

  const ribbonMetrics = useMemo(() => {
    if (!stats) return [];
    const onlineCount =
      (stats.presence?.online || 0) + (stats.presence?.idle || 0) + (stats.presence?.dnd || 0);
    const list = [
      { id: 'humans', value: formatNumber(stats.human_members || 0), label: 'Members', tone: 'accent' },
      { id: 'online', value: formatNumber(onlineCount), label: 'Online', tone: 'success' },
      {
        id: 'ready',
        value: formatNumber(stats.onboarding?.ready_for_graduation || 0),
        label: 'Ready',
        tone: (stats.onboarding?.ready_for_graduation || 0) > 0 ? 'success' : 'neutral',
      },
    ];
    if (canModerate && stats.moderation) {
      list.push({
        id: 'warned',
        value: formatNumber(stats.moderation.members_with_active_warnings || 0),
        label: 'Warned',
        tone: (stats.moderation.members_with_active_warnings || 0) > 0 ? 'warning' : 'neutral',
      });
    }
    return list;
  }, [stats, canModerate]);

  return (
    <PageGuideLayout
      pageKey="members"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Member Directory"
          metrics={ribbonMetrics}
          chapters={memberChapters}
          activeChapterId={activeChapterId}
          onSelectChapter={jumpToChapter}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {canModerate && (
                <button
                  type="button"
                  disabled={liveActionsPaused}
                  title={liveActionsPaused ? 'Member warnings are paused during rehearsal.' : undefined}
                  onClick={() => setIssueWarnOpen(true)}
                  className="wlm-pressable disabled:opacity-50 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-ochre-fill text-on-accent"
                >
                  <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Issue Warning
                </button>
              )}
              <button
                type="button"
                disabled={exporting || loadingDir || !directory?.bot_connected}
                onClick={handleExportCsv}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowDownTrayIcon className="h-3.5 w-3.5" aria-hidden="true" />
                {exporting ? 'Exporting...' : partialExport ? 'Export partial CSV' : 'Export CSV'}
              </button>
              <button
                type="button"
                disabled={refreshing}
                onClick={refreshAll}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <section
          aria-label="Member directory overview"
          className="bg-card px-5 sm:px-6 py-5"
        >
          <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
            Member Directory
          </h1>
          <p className="text-sm text-ink-secondary mt-1.5 max-w-2xl leading-relaxed">
            {canModerate
              ? 'Search members or open a dossier for staff notes, roles and moderation history.'
              : 'Search members and check onboarding progress.'}
          </p>
          {canModerate && (
            <Link
              className="inline-flex items-center min-h-11 text-sm text-accent-ink font-semibold underline underline-offset-2"
              to={guildPath(guildId, '/announcements?tab=profiles')}
            >
              Browse member profiles
            </Link>
          )}
          {liveActionsPaused && (
            <p role="status" className="mt-2 text-sm text-ochre-ink">
              Member role changes, approvals, graduations and warnings are paused during rehearsal.
            </p>
          )}
          {!loadingDir && partialDirectory && (
            <p role="status" className="mt-3 rounded-lg border border-ochre-border bg-ochre-bg p-3 text-sm text-ochre-ink">
              Loaded {formatNumber(directory.cached_members)} of {formatNumber(directory.total_guild_members)} members.
              {' '}{formatNumber(directory.filtered_count)} match your filters. Counts and CSV downloads cover
              only loaded members. Refresh to check for more.
            </p>
          )}
          {!loadingDir && cappedExport && (
            <p role="status" className="mt-2 text-sm text-ochre-ink">
              CSV exports include the first {formatNumber(directory.csv_row_limit)} matches.
              Narrow your filters for a complete download.
            </p>
          )}
          {status === 'activity_unknown' && (
            <p className="mt-2 text-sm text-ink-secondary">
              There is too little recorded activity to determine whether these members are inactive.
            </p>
          )}
        </section>

        <div id="members-roster" className="divide-y divide-line">
          <MemberFilterBar
            search={search}
            onSearchChange={(val) => {
              setSearch(val);
              setOffset(0);
              setSelectedIds([]);
            }}
            status={status}
            onStatusChange={handleQuickFilter}
            roleId={roleId}
            onRoleIdChange={handleSelectRole}
            presence={presence}
            onPresenceChange={(val) => {
              setPresence(val);
              setOffset(0);
              setSelectedIds([]);
            }}
            includeBots={includeBots}
            onIncludeBotsChange={(val) => {
              setIncludeBots(val);
              setOffset(0);
              setSelectedIds([]);
            }}
            sort={sort}
            onSortChange={handleSortChange}
            dir={dir}
            onToggleDir={() => {
              setDir((prev) => (prev === 'asc' ? 'desc' : 'asc'));
              setOffset(0);
            }}
            roles={roles}
            stats={stats}
            canModerate={canModerate}
            hasActiveFilters={hasActiveFilters}
            onReset={handleResetFilters}
          />

          {/* Bulk Action Toolbar */}
          {selectedIds.length > 0 && directory?.bot_connected && !loadingDir && (
            <div className="bg-accent-soft px-5 py-3 flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-2 text-sm text-ink">
                <span className="px-2 py-0.5 rounded-md bg-accent text-on-accent font-mono text-xs font-bold tabular-nums">
                  {selectedIds.length}
                </span>
                <span className="font-semibold">
                  member{selectedIds.length === 1 ? '' : 's'} selected
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {canModerate && (
                  <button
                    type="button"
                    disabled={liveActionsPaused}
                    title={liveActionsPaused ? 'Member role changes are paused during rehearsal.' : undefined}
                    onClick={() => setBulkRoleOpen(true)}
                    className="wlm-pressable disabled:opacity-50 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                  >
                    <TagIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    Add / Remove Role
                  </button>
                )}
                {canManageWelcomeWagon && selectedNewInTownMembers.length > 0 && (
                  <button
                    type="button"
                    disabled={liveActionsPaused}
                    onClick={() => setGradModalMembers(selectedNewInTownMembers)}
                    className="wlm-pressable disabled:opacity-50 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
                  >
                    <AcademicCapIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    Graduate {labels.newcomerRole} ({selectedNewInTownMembers.length})
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => setSelectedIds([])}
                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line"
                >
                  <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Clear
                </button>
              </div>
            </div>
          )}

          {directoryError ? (
            <div role="alert" className="px-5 py-4 text-sm bg-ochre-bg text-ochre-ink">
              <p>Couldn&apos;t load the member directory. {directoryError}</p>
              <button type="button" onClick={loadDirectory} className="min-h-11 font-semibold underline">
                Retry directory
              </button>
            </div>
          ) : (
            <MemberTable
              liveActionsPaused={liveActionsPaused}
              data={loadingDir ? null : directory}
              loading={loadingDir}
              selectedIds={selectedIds}
              onToggleSelect={handleToggleSelect}
              onToggleSelectPage={handleToggleSelectPage}
              getRole={getRole}
              onFilterRole={handleSelectRole}
              onOpenDossier={openDossier}
              onQuickGraduate={(member) => setGradModalMembers([member])}
              onQuickApprove={(member) => setApproveTarget(member)}
              onCopyId={handleCopyId}
              pageSize={pageSize}
              onPageSizeChange={(nextSize) => {
                setPageSize(nextSize);
                setOffset(0);
              }}
              offset={offset}
              onOffsetChange={setOffset}
              canModerate={canModerate}
              canManageWelcomeWagon={canManageWelcomeWagon}
            />
          )}
        </div>

        <MemberStatsSection
          stats={stats}
          activeStatus={status}
          activeRoleId={roleId}
          onQuickFilter={(nextStatus) => {
            handleQuickFilter(nextStatus);
            jumpToChapter('members-roster');
          }}
          onSelectRole={(nextRoleId) => {
            handleSelectRole(nextRoleId);
            jumpToChapter('members-roster');
          }}
        />
      </div>

      <BulkRoleModal
        open={bulkRoleOpen}
        failures={bulkFailures}
        selectedCount={selectedIds.length}
        roles={roles}
        busy={actionBusy}
        onConfirm={handleConfirmBulkRole}
        onCancel={() => { setBulkRoleOpen(false); setBulkFailures([]); }}
      />

      <GraduateConfirmModal
        labels={labels}
        open={gradModalMembers.length > 0}
        members={gradModalMembers}
        threshold={directory?.graduation_threshold || stats?.graduation_threshold || 50}
        busy={actionBusy}
        onConfirm={handleConfirmGraduate}
        onCancel={() => setGradModalMembers([])}
      />

      <QuickApproveModal
        labels={labels}
        open={Boolean(approveTarget)}
        member={approveTarget}
        busy={actionBusy}
        onConfirm={handleConfirmApprove}
        onCancel={() => setApproveTarget(null)}
      />

      {canModerate && (
        <IssueWarningModal
          open={issueWarnOpen}
          busy={actionBusy}
          onSubmit={handleIssueWarning}
          onCancel={() => setIssueWarnOpen(false)}
        />
      )}
    </PageGuideLayout>
  );
}

export default Members;
