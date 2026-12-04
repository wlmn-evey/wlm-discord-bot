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
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, pluralize } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import SamTrendChart from '../components/sam/SamTrendChart';
import SamChannelDrawer from '../components/sam/SamChannelDrawer';

function scoreBadgeClasses(score) {
  if (score >= 80) return 'bg-emerald-900/60 text-emerald-200 border border-emerald-700';
  if (score >= 50) return 'bg-amber-900/60 text-amber-200 border border-amber-700';
  return 'bg-red-900/60 text-red-200 border border-red-700';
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
  const [selectedReport, setSelectedReport] = useState(null);
  const reportsGuard = useAbortableRequest();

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
          apiFetch('/api/sam/history?limit=25', { signal }),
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

  // Poll automatically while a SAM health check is in progress so the button unlocks
  // and fresh results appear without requiring a manual page refresh.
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

  const issueTagsFor = (r) => {
    const tags = [];
    if (!r.permissions_ok) tags.push('Unlocked announcement');
    if (!r.has_topic) tags.push('No topic');
    if (!r.has_pinned_messages) tags.push('No pins');
    if (!r.naming_convention_ok) tags.push('Naming');
    if (r.is_underutilized) tags.push('Quiet');
    return tags;
  };

  return (
    <PageGuideLayout
      pageKey="sam-reports"
      title="Channel Health (SAM)"
      subtitle="See how every text channel scores on topics, pins, naming, permissions, and recent activity."
      actions={
        <div className="flex flex-wrap items-center gap-2">
          {isAdmin && (
            <>
              <Link
                to={guildPath(guildId, '/configuration?step=sam')}
                className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
              >
                <Cog6ToothIcon className="h-4 w-4" />
                Manage Skip List
              </Link>
              <button
                type="button"
                disabled={runningCheck || data?.appraisal_in_progress}
                onClick={handleRunHealthCheck}
                className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-teal-600 hover:bg-teal-500 text-white disabled:opacity-50"
              >
                <PlayIcon className="h-4 w-4" />
                {runningCheck || data?.appraisal_in_progress ? 'Checking Channels...' : 'Run Health Check'}
              </button>
            </>
          )}
          <button
            type="button"
            disabled={exporting || reports.length === 0}
            onClick={handleExportCsv}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-40"
          >
            <ArrowDownTrayIcon className="h-4 w-4" />
            Export CSV
          </button>
          <button
            type="button"
            disabled={refreshing}
            onClick={() => loadReports(true)}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
          >
            <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>
      }
    >
      {loading && !data ? (
        <div className="text-sm text-gray-400 py-8">Loading channel health scores...</div>
      ) : error && !data ? (
        <div className="rounded-xl bg-red-950/60 border border-red-700 p-5 text-sm text-red-200 flex flex-wrap items-center justify-between gap-3">
          <span>Couldn&apos;t load channel health reports: {error}</span>
          <button
            type="button"
            onClick={() => loadReports(false)}
            className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : data ? (
        <div className="space-y-5">
          {/* KPI Strip */}
          <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">Average Health</p>
              <p className="text-2xl font-bold text-white mt-1">
                {data?.avg_score !== null && data?.avg_score !== undefined ? `${data.avg_score}/100` : 'N/A'}
              </p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">Channels Tracked</p>
              <p className="text-2xl font-bold text-white mt-1">{formatNumber(reports.length)}</p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">Quiet Channels (&lt;10 msgs)</p>
              <p className="text-2xl font-bold text-amber-300 mt-1">
                {formatNumber(data?.underutilized_count || 0)}
              </p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">Last Check</p>
              <p className="text-sm font-semibold text-white mt-2">
                <TimeDisplay value={data?.last_appraised_at} fallback="Not run yet" />
              </p>
              <p className="text-[11px] text-gray-400 mt-0.5">
                {pluralize(data?.history_run_count || 0, 'saved check')}
              </p>
            </div>
          </div>

          <SamTrendChart runs={runs} />

          {/* Filter Bar */}
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="relative flex-1 min-w-[220px] max-w-sm">
              <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-2.5" />
              <input
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                aria-label="Filter channels by name or category"
                placeholder="Filter by channel or category..."
                className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-800 border border-gray-700 text-sm text-white placeholder-gray-500"
              />
            </div>
            <div className="flex flex-wrap gap-1.5">
              {[
                { id: 'all', label: `All (${reports.length})` },
                { id: 'attention', label: `Needs Attention (${reports.filter((r) => r.health_score < 70).length})` },
                { id: 'quiet', label: `Quiet (${reports.filter((r) => r.is_underutilized).length})` },
                { id: 'perms', label: `Permission Issues (${reports.filter((r) => !r.permissions_ok).length})` },
              ].map((chip) => (
                <button
                  key={chip.id}
                  type="button"
                  aria-pressed={filterChip === chip.id}
                  onClick={() => setFilterChip(chip.id)}
                  className={`px-3 py-1.5 rounded-lg text-xs font-medium border transition ${
                    filterChip === chip.id
                      ? 'bg-teal-600/25 border-teal-500 text-teal-200'
                      : 'bg-gray-800 border-gray-700 text-gray-300 hover:bg-gray-700'
                  }`}
                >
                  {chip.label}
                </button>
              ))}
            </div>
          </div>

          {/* Channel Table */}
          <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
            {reports.length === 0 ? (
              <div className="p-8 text-center text-sm text-gray-400 space-y-2">
                <p>No channel health checks have been saved yet.</p>
                <p className="text-xs text-gray-500">
                  {isAdmin
                    ? 'Click "Run Health Check" above to score all visible text channels.'
                    : 'Ask an admin to run a health check with /sam-update or from this page.'}
                </p>
              </div>
            ) : filtered.length === 0 ? (
              <div className="p-8 text-center text-sm text-gray-400">
                No channels match your current search or filter.
              </div>
            ) : (
              <table className="w-full text-left text-sm">
                <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
                  <tr>
                    <th className="py-3 px-4">Channel</th>
                    <th className="py-3 px-4">Score</th>
                    <th className="py-3 px-4">14d Messages</th>
                    <th className="py-3 px-4">Items to Tune Up</th>
                    <th className="py-3 px-4 text-right">Details</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-gray-700/70">
                  {filtered.map((r) => {
                    const tags = issueTagsFor(r);
                    return (
                      <tr
                        key={r.channel_id}
                        onClick={() => setSelectedReport(r)}
                        className="hover:bg-gray-700/40 cursor-pointer transition"
                      >
                        <td className="py-3 px-4">
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              setSelectedReport(r);
                            }}
                            className="text-left group"
                          >
                            <span className="block font-semibold text-white group-hover:text-teal-300 group-hover:underline">
                              #{r.channel_name}
                            </span>
                          </button>
                          <p className="text-xs text-gray-400">{r.category_name || 'Uncategorized'}</p>
                        </td>
                        <td className="py-3 px-4 whitespace-nowrap">
                          <span className={`px-2.5 py-0.5 rounded-full text-xs font-bold ${scoreBadgeClasses(r.health_score)}`}>
                            {r.health_score}/100
                          </span>
                          {r.score_delta !== null && r.score_delta !== undefined && r.score_delta !== 0 && (
                            <span
                              className={`ml-2 text-xs font-semibold ${
                                r.score_delta > 0 ? 'text-emerald-400' : 'text-red-400'
                              }`}
                            >
                              {r.score_delta > 0 ? `+${r.score_delta}` : r.score_delta}
                            </span>
                          )}
                        </td>
                        <td className="py-3 px-4 text-xs text-gray-300 whitespace-nowrap">
                          {r.message_count_14d >= 100 ? '100+' : formatNumber(r.message_count_14d)}
                        </td>
                        <td className="py-3 px-4">
                          {tags.length === 0 ? (
                            <span className="text-xs text-emerald-300 font-medium">All checks passed</span>
                          ) : (
                            <div className="flex flex-wrap gap-1">
                              {tags.map((tag) => (
                                <span
                                  key={tag}
                                  className="px-2 py-0.5 rounded bg-gray-900 border border-gray-700 text-[11px] text-amber-200"
                                >
                                  {tag}
                                </span>
                              ))}
                            </div>
                          )}
                        </td>
                        <td className="py-3 px-4 text-right">
                          <button
                            type="button"
                            aria-label={`Inspect channel #${r.channel_name}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              setSelectedReport(r);
                            }}
                            className="text-xs font-semibold text-teal-300 hover:text-teal-200"
                          >
                            Inspect →
                          </button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>
        </div>
      ) : null}

      <SamChannelDrawer report={selectedReport} onClose={() => setSelectedReport(null)} />
    </PageGuideLayout>
  );
}

export default SamReports;
