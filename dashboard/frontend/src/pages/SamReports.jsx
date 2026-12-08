import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  Cog6ToothIcon,
  MagnifyingGlassIcon,
  PlayIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, guildPath, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useScrollSpy } from '../hooks/useScrollSpy';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, pluralize } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import ObservatoryStage from '../components/synthesis/ObservatoryStage';

function scorePillClasses(score) {
  if (score >= 85) return 'bg-accent-soft text-accent-ink border-accent-border';
  if (score >= 70) return 'bg-sage-bg text-sage-ink border-sage-border';
  if (score >= 50) return 'bg-ochre-bg text-ochre-ink border-ochre-border';
  return 'bg-clay-bg text-clay-ink border-clay-border';
}

function activityBarColor(score) {
  if (score >= 85) return 'var(--accent)';
  if (score >= 70) return 'var(--success-fill)';
  if (score >= 50) return 'var(--warning-fill)';
  return 'var(--danger-fill)';
}

function issueTagsFor(report) {
  const tags = [];
  if (!report.permissions_ok) tags.push({ label: 'Unlocked', tone: 'danger' });
  if (!report.has_topic) tags.push({ label: 'No topic', tone: 'danger' });
  if (!report.has_pinned_messages) tags.push({ label: 'No pins', tone: 'warning' });
  if (!report.naming_convention_ok) tags.push({ label: 'Naming', tone: 'warning' });
  if (report.is_underutilized) tags.push({ label: 'Quiet', tone: 'warning' });
  return tags;
}

function categorySlug(name, idx) {
  const clean = String(name || 'uncategorized')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/(^-|-$)/g, '');
  return `sam-cat-${clean || 'group'}-${idx}`;
}

function SamReports({ user }) {
  const toast = useToast();
  const { guildId } = useGuildMetadata();
  const isAdmin = Boolean(user?.capabilities && user.capabilities.is_admin);

  const [data, setData] = useState(null);
  const dataRef = useRef(null);
  const [runs, setRuns] = useState([]);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [runningCheck, setRunningCheck] = useState(false);
  const [exporting, setExporting] = useState(false);

  const [search, setSearch] = useState('');
  const [filterChip, setFilterChip] = useState('all');
  const [lockedChannel, setLockedChannel] = useState(null);
  const [channelHistory, setChannelHistory] = useState([]);
  const [channelHistoryLoading, setChannelHistoryLoading] = useState(false);
  const [channelHistoryError, setChannelHistoryError] = useState(null);

  const reportsGuard = useAbortableRequest();
  const channelHistoryGuard = useAbortableRequest();

  const loadReports = useCallback(
    async (isRefresh = false, silentError = false) => {
      const { signal, isCurrent } = reportsGuard.begin();
      const hasData = Boolean(dataRef.current);
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const [repRes, histRes] = await Promise.all([
          apiFetch('/api/sam/reports', { signal }),
          apiFetch('/api/sam/history?limit=20', { signal }),
        ]);
        if (!isCurrent()) return;
        dataRef.current = repRes;
        setData(repRes);
        setRuns(histRes.runs || []);
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (isRefresh && hasData) {
          if (!silentError) toast.error(err.message);
        } else {
          setError(err.message);
        }
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [toast, reportsGuard]
  );

  useEffect(() => {
    loadReports(false);
  }, [loadReports]);

  // Poll automatically while a SAM health check is in progress
  useEffect(() => {
    if (!data?.appraisal_in_progress) return undefined;
    let inFlight = false;
    const timer = window.setInterval(async () => {
      if (document.hidden || inFlight) return;
      inFlight = true;
      try {
        await loadReports(true, true);
      } finally {
        inFlight = false;
      }
    }, 5_000);
    return () => window.clearInterval(timer);
  }, [data?.appraisal_in_progress, loadReports]);

  // Fetch per-channel history whenever staff locks onto a channel
  useEffect(() => {
    if (!lockedChannel) {
      channelHistoryGuard.abort();
      setChannelHistory([]);
      setChannelHistoryError(null);
      setChannelHistoryLoading(false);
      return undefined;
    }

    const { signal, isCurrent } = channelHistoryGuard.begin();
    setChannelHistoryLoading(true);
    setChannelHistoryError(null);
    apiFetch(`/api/sam/channels/${encodeURIComponent(lockedChannel.channel_id)}/history?limit=15`, {
      signal,
    })
      .then((res) => {
        if (!isCurrent()) return;
        setChannelHistory(res.history || []);
      })
      .catch((err) => {
        if (isAbortError(err) || !isCurrent()) return;
        setChannelHistory([]);
        setChannelHistoryError(err.message || 'Could not load channel check history.');
      })
      .finally(() => {
        if (isCurrent()) setChannelHistoryLoading(false);
      });

    return () => {
      channelHistoryGuard.abort();
    };
  }, [lockedChannel, channelHistoryGuard]);

  // Escape unpins a selected channel back to category view (unless a modal dialog is open)
  useEffect(() => {
    if (!lockedChannel) return undefined;
    const onKeyDown = (e) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
      setLockedChannel(null);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [lockedChannel]);

  const handleRunHealthCheck = async () => {
    try {
      setRunningCheck(true);
      const res = await apiFetch('/api/sam/refresh', { method: 'POST' });
      toast.success(
        `Finished checking ${pluralize(res.reports?.length || 0, 'channel')} (Check #${res.run_id}).`
      );
      await loadReports(true);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRunningCheck(false);
    }
  };

  const handleExportCsv = async () => {
    try {
      setExporting(true);
      const filename = await apiDownload('/api/sam/reports.csv', {
        filenameFallback: 'channel-health-report.csv',
      });
      toast.success(`Exported ${filename}.`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setExporting(false);
    }
  };

  const reports = useMemo(() => data?.reports || [], [data]);

  const filtered = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return reports.filter((r) => {
      if (filterChip === 'attention' && r.health_score >= 70) return false;
      if (filterChip === 'quiet' && !r.is_underutilized) return false;
      if (filterChip === 'perms' && r.permissions_ok) return false;
      if (!needle) return true;
      return (
        r.channel_name.toLowerCase().includes(needle) ||
        (r.category_name || '').toLowerCase().includes(needle)
      );
    });
  }, [reports, search, filterChip]);

  // Group channels by Discord category for scroll-synced Observatory narration
  const groupedCategories = useMemo(() => {
    const map = new Map();
    for (const r of filtered) {
      const catName = r.category_name || 'Uncategorized';
      if (!map.has(catName)) map.set(catName, []);
      map.get(catName).push(r);
    }
    return Array.from(map.entries()).map(([name, items], idx) => {
      const avg = Math.round(
        items.reduce((acc, item) => acc + (Number(item.health_score) || 0), 0) /
          Math.max(1, items.length)
      );
      const totalMsgs = items.reduce((acc, item) => acc + (Number(item.message_count_14d) || 0), 0);
      const quietCount = items.filter((item) => item.is_underutilized).length;
      const issueCount = items.filter((item) => issueTagsFor(item).length > 0).length;
      return {
        id: categorySlug(name, idx),
        name,
        items,
        avgScore: avg,
        totalMsgs,
        quietCount,
        issueCount,
      };
    });
  }, [filtered]);

  const categoryIds = useMemo(() => groupedCategories.map((c) => c.id), [groupedCategories]);

  const { activeId: activeCatId, jumpTo: jumpToCategory } = useScrollSpy(categoryIds, {
    scrollContainerId: 'main-content',
    offsetPx: 180,
  });

  const activeCategory = useMemo(
    () => groupedCategories.find((c) => c.id === activeCatId) || groupedCategories[0] || null,
    [groupedCategories, activeCatId]
  );

  // Sync locked channel reference after refreshes
  const activeLocked = useMemo(() => {
    if (!lockedChannel) return null;
    return reports.find((r) => r.channel_id === lockedChannel.channel_id) || lockedChannel;
  }, [lockedChannel, reports]);

  const serverTrajectory = useMemo(() => {
    const ordered = [...runs].slice(0, 15).reverse();
    return ordered.map((run) => ({
      value: Number(run.avg_score) || 0,
      label: `Check #${run.id}: ${run.avg_score}/100 (${run.channel_count} channels)`,
    }));
  }, [runs]);

  const channelTrajectory = useMemo(() => {
    const ordered = [...channelHistory].slice(0, 15).reverse();
    return ordered.map((pt) => ({
      value: Number(pt.health_score) || 0,
      label: `Score ${pt.health_score}/100 (${pt.message_count_14d} msgs)`,
    }));
  }, [channelHistory]);

  const observatoryProps = useMemo(() => {
    if (activeLocked) {
      const rubric = [
        {
          ok: activeLocked.permissions_ok,
          text: activeLocked.permissions_ok
            ? 'Announcement permissions look properly locked'
            : 'Lock Send Messages for @everyone on this announcement channel (-20 pts)',
        },
        {
          ok: activeLocked.has_topic,
          text: activeLocked.has_topic
            ? 'Channel topic is set'
            : `Add a clear topic to #${activeLocked.channel_name} (-10 pts)`,
        },
        {
          ok: activeLocked.has_pinned_messages,
          text: activeLocked.has_pinned_messages
            ? 'Pinned orientation message present'
            : `Pin a starter note or guideline in #${activeLocked.channel_name} (-5 pts)`,
        },
        {
          ok: activeLocked.naming_convention_ok,
          text: activeLocked.naming_convention_ok
            ? 'Follows lowercase-hyphen naming'
            : 'Rename channel to lowercase with hyphens (-5 pts)',
        },
        {
          ok: !activeLocked.is_underutilized,
          text: !activeLocked.is_underutilized
            ? `Active channel (${activeLocked.message_count_14d >= 100 ? '100+' : formatNumber(activeLocked.message_count_14d)} msgs in 14d)`
            : 'Under 10 human messages in 14 days: consider archiving or skip-listing (-15 pts)',
        },
      ];

      const delta = activeLocked.score_delta;
      return {
        eyebrow: 'SELECTED CHANNEL',
        modeLabel: 'Pinned Channel',
        isLocked: true,
        onUnlock: () => setLockedChannel(null),
        title: `#${activeLocked.channel_name}`,
        subtitle: `Category: ${activeLocked.category_name || 'Uncategorized'}`,
        score: activeLocked.health_score,
        deltaText:
          delta !== null && delta !== undefined && delta !== 0
            ? `${delta > 0 ? `+${delta}` : delta} pts since previous check`
            : 'No change since previous check',
        deltaPositive: delta > 0 ? true : delta < 0 ? false : null,
        stats: [
          {
            label: '14-Day Messages',
            value:
              activeLocked.message_count_14d >= 100
                ? '100+'
                : formatNumber(activeLocked.message_count_14d),
          },
          {
            label: 'Last Message',
            value: (
              <TimeDisplay value={activeLocked.last_message_at} fallback="None recently" />
            ),
          },
        ],
        trajectory: channelTrajectory,
        trajectoryLabel: `#${activeLocked.channel_name} Trajectory`,
        trajectoryLoading: channelHistoryLoading,
        trajectoryError: channelHistoryError,
        checklist: rubric,
        checklistTitle: '5-Point Health Rubric',
        footerText: 'Press Escape or click "Back to category view" to return to the category summary.',
      };
    }

    if (activeCategory) {
      const tuningItems = [];
      for (const ch of activeCategory.items) {
        if (!ch.permissions_ok) {
          tuningItems.push({
            ok: false,
            text: `Lock posting permissions on #${ch.channel_name}`,
          });
        } else if (!ch.has_topic) {
          tuningItems.push({
            ok: false,
            text: `Add channel topic to #${ch.channel_name}`,
          });
        } else if (ch.is_underutilized) {
          tuningItems.push({
            ok: false,
            text: `Review quiet channel #${ch.channel_name} (${formatNumber(ch.message_count_14d)} msgs in 14d)`,
          });
        } else if (!ch.has_pinned_messages) {
          tuningItems.push({
            ok: false,
            text: `Add a pinned guide in #${ch.channel_name}`,
          });
        }
        if (tuningItems.length >= 4) break;
      }
      if (tuningItems.length === 0) {
        tuningItems.push({
          ok: true,
          text: `All ${pluralize(activeCategory.items.length, 'channel')} in ${activeCategory.name} passed health checks.`,
        });
      }

      const serverDiff =
        runs.length >= 2
          ? Number((runs[0].avg_score - runs[Math.min(runs.length - 1, 14)].avg_score).toFixed(1))
          : null;

      return {
        eyebrow: 'CHANNEL HEALTH',
        modeLabel: 'Category Summary',
        isLocked: false,
        title: activeCategory.name,
        subtitle: `${pluralize(activeCategory.items.length, 'channel')} in view · Click any channel row to pin its full rubric`,
        score: activeCategory.avgScore,
        deltaText:
          serverDiff !== null && serverDiff !== 0
            ? `Server trend: ${serverDiff > 0 ? `+${serverDiff}` : serverDiff} pts across ${Math.min(runs.length, 15)} checks`
            : `Server average: ${data?.avg_score ?? 'N/A'}/100`,
        deltaPositive: serverDiff > 0 ? true : serverDiff < 0 ? false : null,
        stats: [
          {
            label: 'Category 14d Msgs',
            value: formatNumber(activeCategory.totalMsgs),
          },
          {
            label: 'Needs Tuning',
            value: `${activeCategory.issueCount} / ${activeCategory.items.length}`,
          },
          {
            label: 'Quiet Channels',
            value: formatNumber(activeCategory.quietCount),
          },
          {
            label: 'Server Avg Score',
            value:
              data?.avg_score !== null && data?.avg_score !== undefined
                ? `${data.avg_score}/100`
                : 'N/A',
          },
        ],
        trajectory: serverTrajectory,
        trajectoryLabel: 'Server Health Trajectory',
        trajectoryLoading: false,
        checklist: tuningItems,
        checklistTitle: 'What Needs Tuning',
        footerText: `Scroll the ledger to switch categories automatically · ${pluralize(data?.history_run_count || 0, 'saved check')}.`,
      };
    }

    return {
      eyebrow: 'CHANNEL HEALTH',
      modeLabel: 'Awaiting Data',
      isLocked: false,
      title: 'Channel Health',
      subtitle: 'Run your first channel appraisal to populate scores and trends.',
      score: data?.avg_score ?? null,
      stats: [],
      trajectory: serverTrajectory,
      trajectoryLabel: 'Server Health Trajectory',
      checklist: [
        {
          ok: true,
          text: isAdmin
            ? 'Click "Run Health Check" in the top bar to score all visible text channels.'
            : 'Ask an admin to run /sam-update or trigger a check here.',
        },
      ],
      checklistTitle: 'Getting Started',
    };
  }, [
    activeLocked,
    activeCategory,
    channelTrajectory,
    channelHistoryLoading,
    channelHistoryError,
    serverTrajectory,
    runs,
    data,
    isAdmin,
  ]);

  return (
    <PageGuideLayout
      pageKey="sam-reports"
      flush
      renderHeader={({ guideButton }) => (
        <header className="bg-card border-b border-line px-5 lg:px-7 py-4 flex flex-wrap items-center justify-between gap-4">
          <div className="min-w-0 space-y-1">
            <h1 className="font-display text-2xl sm:text-3xl font-extrabold text-ink tracking-tight">
              Channel Health
            </h1>
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 font-mono text-xs text-ink-muted tabular-nums">
              <span>{pluralize(reports.length, 'channel')}</span>
              <span aria-hidden="true">·</span>
              <span>
                Avg{' '}
                <strong className="text-ink">
                  {data?.avg_score !== null && data?.avg_score !== undefined
                    ? `${data.avg_score}/100`
                    : 'N/A'}
                </strong>
              </span>
              <span aria-hidden="true">·</span>
              <span>{formatNumber(data?.underutilized_count || 0)} quiet</span>
              <span aria-hidden="true">·</span>
              <span>
                Updated <TimeDisplay value={data?.last_appraised_at} fallback="Not run yet" />
              </span>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            {isAdmin && (
              <>
                <Link
                  to={guildPath(guildId, '/configuration?step=sam')}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                >
                  <Cog6ToothIcon className="h-4 w-4" aria-hidden="true" />
                  Manage Skip List
                </Link>
                <button
                  type="button"
                  disabled={runningCheck || data?.appraisal_in_progress}
                  onClick={handleRunHealthCheck}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  <PlayIcon className="h-4 w-4" aria-hidden="true" />
                  {runningCheck || data?.appraisal_in_progress
                    ? 'Checking Channels...'
                    : 'Run Health Check'}
                </button>
              </>
            )}
            <button
              type="button"
              disabled={exporting || reports.length === 0}
              onClick={handleExportCsv}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-40"
            >
              <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
              Export CSV
            </button>
            <button
              type="button"
              disabled={refreshing}
              onClick={() => loadReports(true)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
            >
              <ArrowPathIcon
                className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
              Refresh
            </button>
            {guideButton}
          </div>
        </header>
      )}
    >
      {loading && !data ? (
        <div className="grid grid-cols-1 lg:grid-cols-12 min-h-[60vh]">
          <div className="lg:col-span-7 p-6 space-y-3">
            <div className="wlm-skeleton h-9 w-72" />
            <div className="wlm-skeleton h-12 w-full" />
            <div className="wlm-skeleton h-12 w-full" />
            <div className="wlm-skeleton h-12 w-full" />
          </div>
          <div className="lg:col-span-5 wlm-band-lagoon p-6 space-y-4">
            <div className="h-5 w-40 rounded bg-band-lagoon-surface" />
            <div className="h-32 w-32 mx-auto rounded-full bg-band-lagoon-surface" />
            <div className="h-24 w-full rounded bg-band-lagoon-surface" />
          </div>
        </div>
      ) : error && !data ? (
        <div className="m-6 rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
          <span>Could not load channel health reports: {error}</span>
          <button
            type="button"
            onClick={() => loadReports(false)}
            className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : data ? (
        <div className="grid grid-cols-1 lg:grid-cols-12 items-stretch min-h-[calc(100vh-145px)]">
          {/* ==============================================================
              LEFT 60%: OPEN RAG-PAPER HAIRLINE CHANNEL LEDGER
             ============================================================== */}
          <div className="order-last lg:order-first lg:col-span-7 xl:col-span-7 px-5 lg:px-7 py-5 space-y-5 bg-canvas">
            {/* Filter & Category Jump Bar */}
            <div className="space-y-3 pb-4 border-b border-line">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="relative flex-1 min-w-[210px] max-w-sm">
                  <MagnifyingGlassIcon
                    className="h-4 w-4 text-ink-muted absolute left-3 top-2.5"
                    aria-hidden="true"
                  />
                  <input
                    type="text"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    aria-label="Filter channels by name or category"
                    placeholder="Filter by channel or category..."
                    className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted"
                  />
                </div>

                <div className="flex flex-wrap gap-1.5">
                  {[
                    { id: 'all', label: `All (${reports.length})` },
                    {
                      id: 'attention',
                      label: `Needs Care (${reports.filter((r) => r.health_score < 70).length})`,
                    },
                    {
                      id: 'quiet',
                      label: `Quiet (${reports.filter((r) => r.is_underutilized).length})`,
                    },
                    {
                      id: 'perms',
                      label: `Permissions (${reports.filter((r) => !r.permissions_ok).length})`,
                    },
                  ].map((chip) => {
                    const active = filterChip === chip.id;
                    return (
                      <button
                        key={chip.id}
                        type="button"
                        aria-pressed={active}
                        onClick={() => {
                          setFilterChip(chip.id);
                          setLockedChannel(null);
                        }}
                        className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                          active
                            ? 'bg-accent text-on-accent border-accent'
                            : 'bg-card border-line text-ink-secondary hover:text-ink hover:border-line-strong'
                        }`}
                      >
                        {chip.label}
                      </button>
                    );
                  })}
                </div>
              </div>

              {/* Category Quick Jump Strip */}
              {groupedCategories.length > 1 && (
                <div className="flex items-center gap-1.5 overflow-x-auto wlm-no-scrollbar pt-0.5">
                  <span className="font-mono text-[11px] uppercase tracking-wider text-ink-muted shrink-0 mr-1">
                    Categories:
                  </span>
                  {groupedCategories.map((cat) => {
                    const active = !activeLocked && activeCategory?.id === cat.id;
                    return (
                      <button
                        key={cat.id}
                        type="button"
                        onClick={() => {
                          setLockedChannel(null);
                          jumpToCategory(cat.id);
                        }}
                        className={`shrink-0 px-2.5 py-1 rounded-md text-xs font-medium border transition-colors ${
                          active
                            ? 'bg-accent-soft border-accent-border text-accent-ink font-semibold'
                            : 'bg-card border-line text-ink-muted hover:text-ink'
                        }`}
                      >
                        {cat.name}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Channel Ledger Rows Grouped by Category */}
            {reports.length === 0 ? (
              <div className="py-12 text-center space-y-2 border-t border-line">
                <p className="text-base font-semibold text-ink">
                  No channel health checks have been saved yet.
                </p>
                <p className="text-sm text-ink-muted max-w-md mx-auto">
                  {isAdmin
                    ? 'Click "Run Health Check" above to score all visible text channels.'
                    : 'Ask an admin to run a health check with /sam-update or from this page.'}
                </p>
              </div>
            ) : groupedCategories.length === 0 ? (
              <div className="py-12 text-center text-sm text-ink-muted">
                No channels match your current search or filter.
              </div>
            ) : (
              <div className="space-y-7">
                {/* Column Guide Line */}
                <div className="hidden sm:grid grid-cols-12 gap-3 pb-2 border-b border-line-strong font-mono text-[11px] font-bold uppercase tracking-[0.08em] text-ink-muted">
                  <span className="col-span-4">Channel</span>
                  <span className="col-span-2">Score</span>
                  <span className="col-span-3">14-Day Activity</span>
                  <span className="col-span-3 text-right">Flags</span>
                </div>

                {groupedCategories.map((cat) => (
                  <section key={cat.id} id={cat.id} aria-labelledby={`${cat.id}-heading`}>
                    <div className="flex items-baseline justify-between gap-3 pb-2 border-b border-line">
                      <h2
                        id={`${cat.id}-heading`}
                        className="font-display text-base font-bold text-ink"
                      >
                        {cat.name}
                      </h2>
                      <span className="font-mono text-xs text-ink-muted tabular-nums">
                        Avg {cat.avgScore}/100 · {pluralize(cat.items.length, 'channel')}
                      </span>
                    </div>

                    <ul className="divide-y divide-line">
                      {cat.items.map((r) => {
                        const tags = issueTagsFor(r);
                        const isSelected = activeLocked?.channel_id === r.channel_id;
                        const msgPct = Math.min(100, Math.max(4, Math.round((r.message_count_14d / 100) * 100)));
                        return (
                          <li key={r.channel_id}>
                            <button
                              type="button"
                              aria-pressed={isSelected}
                              onClick={() =>
                                setLockedChannel((prev) =>
                                  prev?.channel_id === r.channel_id ? null : r
                                )
                              }
                              className={`w-full text-left py-3 px-2 -mx-2 rounded-lg grid grid-cols-1 sm:grid-cols-12 gap-2.5 sm:gap-3 items-center transition-colors ${
                                isSelected
                                  ? 'bg-accent-soft/80 ring-1 ring-accent-border'
                                  : 'hover:bg-hover/65'
                              }`}
                            >
                              {/* Channel Name */}
                              <div className="sm:col-span-4 min-w-0">
                                <span className="font-semibold text-sm text-ink block truncate">
                                  #{r.channel_name}
                                </span>
                              </div>

                              {/* Score Pill + Delta */}
                              <div className="sm:col-span-2 flex items-center gap-1.5 tabular-nums">
                                <span
                                  className={`px-2 py-0.5 rounded-md border font-mono text-xs font-bold ${scorePillClasses(
                                    r.health_score
                                  )}`}
                                >
                                  {r.health_score}
                                </span>
                                {r.score_delta !== null &&
                                  r.score_delta !== undefined &&
                                  r.score_delta !== 0 && (
                                    <span
                                      className={`font-mono text-xs font-semibold ${
                                        r.score_delta > 0 ? 'text-sage-ink' : 'text-clay-ink'
                                      }`}
                                    >
                                      {r.score_delta > 0 ? `+${r.score_delta}` : r.score_delta}
                                    </span>
                                  )}
                              </div>

                              {/* 14-Day Activity Bar */}
                              <div className="sm:col-span-3 flex items-center gap-2.5">
                                <div className="flex-1 h-1.5 rounded-full bg-inset overflow-hidden">
                                  <div
                                    className="h-full rounded-full"
                                    style={{
                                      width: `${msgPct}%`,
                                      backgroundColor: activityBarColor(r.health_score),
                                    }}
                                  />
                                </div>
                                <span className="font-mono text-xs text-ink-muted w-10 text-right shrink-0 tabular-nums">
                                  {r.message_count_14d >= 100
                                    ? '100+'
                                    : formatNumber(r.message_count_14d)}
                                </span>
                              </div>

                              {/* Issue Tags */}
                              <div className="sm:col-span-3 flex flex-wrap sm:justify-end gap-1">
                                {tags.length === 0 ? (
                                  <span className="text-xs font-medium text-sage-ink">Clean</span>
                                ) : (
                                  tags.map((tag) => (
                                    <span
                                      key={tag.label}
                                      className={`px-2 py-0.5 rounded-md text-xs font-semibold border ${
                                        tag.tone === 'danger'
                                          ? 'bg-clay-bg text-clay-ink border-clay-border'
                                          : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                                      }`}
                                    >
                                      {tag.label}
                                    </span>
                                  ))
                                )}
                              </div>
                            </button>
                          </li>
                        );
                      })}
                    </ul>
                  </section>
                ))}
              </div>
            )}
          </div>

          {/* ==============================================================
              RIGHT 40%: FULL-BLEED DEEP LAGOON STICKY OBSERVATORY STAGE
             ============================================================== */}
          <ObservatoryStage
            {...observatoryProps}
            className="order-first lg:order-last lg:col-span-5 xl:col-span-5"
          />
        </div>
      ) : null}
    </PageGuideLayout>
  );
}

export default SamReports;
