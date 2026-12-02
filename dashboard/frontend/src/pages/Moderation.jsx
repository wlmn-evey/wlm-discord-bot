import React, { useCallback, useEffect, useState } from 'react';
import {
  ArrowPathIcon,
  CheckIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../api';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import ConfirmDialog from '../components/ConfirmDialog';
import {
  IssueWarningModal,
  ResolveFlagModal,
  UnlockChannelModal,
} from '../components/moderation/ModerationModals';
import {
  BannedUsersTab,
  ChannelLocksTab,
  MemberLookupTab,
  ModerationLogsTab,
} from '../components/moderation/ModerationTabs';
import {
  AppealsQueueTab,
  TempBansTab,
  TemplatesTab,
} from '../components/moderation/ModerationExtendedTabs';
import CaseDetailModal from '../components/moderation/CaseDetailModal';

const PAGE_SIZE = 25;
const APPEALS_PAGE_SIZE = 50;

function Moderation({ user }) {
  const toast = useToast();
  const { openDossier, refreshTick } = useDossier();
  const { textChannels, roles } = useGuildMetadata();
  const currentUserId = user?.user_id || user?.id;

  const [tab, setTab] = useState('flags');

  // Flags & Warnings state
  const [flagData, setFlagData] = useState(null);
  const [flagStatus, setFlagStatus] = useState('active');
  const [flagSeverity, setFlagSeverity] = useState('');
  const [flagScope, setFlagScope] = useState('');
  const [flagChannel, setFlagChannel] = useState('');
  const [flagSearch, setFlagSearch] = useState('');
  const [flagOffset, setFlagOffset] = useState(0);

  // Member lookup state
  const [memberSearch, setMemberSearch] = useState('');
  const [memberRole, setMemberRole] = useState('');
  const [memberList, setMemberList] = useState([]);

  // Mod logs state
  const [logData, setLogData] = useState(null);
  const [logAction, setLogAction] = useState('');
  const [logSearch, setLogSearch] = useState('');
  const [logFrom, setLogFrom] = useState('');
  const [logTo, setLogTo] = useState('');
  const [logDisciplinary, setLogDisciplinary] = useState(false);
  const [logOffset, setLogOffset] = useState(0);

  // Channel locks state
  const [locksData, setLocksData] = useState(null);

  // Bans state
  const [bansData, setBansData] = useState(null);
  const [banSearch, setBanSearch] = useState('');
  const [unbanTarget, setUnbanTarget] = useState(null);

  // Appeals, Temp Bans, Templates & Case Detail state
  const [appealsData, setAppealsData] = useState(null);
  const [appealStatusFilter, setAppealStatusFilter] = useState('pending');
  const [appealOffset, setAppealOffset] = useState(0);
  const [pendingAppealsTotal, setPendingAppealsTotal] = useState(0);
  const [tempBans, setTempBans] = useState([]);
  const [templates, setTemplates] = useState([]);
  const [inspectCaseId, setInspectCaseId] = useState(null);

  const [refreshing, setRefreshing] = useState(false);
  const [reopeningId, setReopeningId] = useState(null);
  const [issueOpen, setIssueOpen] = useState(false);
  const [resolveTarget, setResolveTarget] = useState(null);
  const [deleteTarget, setDeleteTarget] = useState(null);
  const [unlockTarget, setUnlockTarget] = useState(null);
  const [modalBusy, setModalBusy] = useState(false);

  const loadFlags = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({
      status: flagStatus,
      limit: String(PAGE_SIZE),
      offset: String(flagOffset),
    });
    if (flagSeverity) params.set('severity', flagSeverity);
    if (flagScope) params.set('scope', flagScope);
    if (flagChannel) params.set('channel_id', flagChannel);
    if (flagSearch.trim()) params.set('q', flagSearch.trim());
    const res = await apiFetch(`/api/flags?${params.toString()}`);
    if (isCancelled()) return;
    const total = res.total_count ?? 0;
    if (flagOffset > 0 && (total === 0 || flagOffset >= total)) {
      setFlagOffset(total === 0 ? 0 : Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE);
      return;
    }
    setFlagData(res);
  }, [flagStatus, flagSeverity, flagScope, flagChannel, flagSearch, flagOffset]);

  const loadMembers = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({ limit: '50' });
    if (memberSearch.trim()) params.set('q', memberSearch.trim());
    if (memberRole) params.set('role_id', memberRole);
    const res = await apiFetch(`/api/members?${params.toString()}`);
    if (!isCancelled()) setMemberList(res.members || []);
  }, [memberSearch, memberRole]);

  const loadLogs = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({
      limit: String(PAGE_SIZE),
      offset: String(logOffset),
    });
    if (logAction) params.set('action', logAction);
    if (logSearch.trim()) params.set('q', logSearch.trim());
    if (logFrom) params.set('from', logFrom);
    if (logTo) params.set('to', logTo);
    if (logDisciplinary) params.set('disciplinary_only', 'true');
    const res = await apiFetch(`/api/moderation/logs?${params.toString()}`);
    if (isCancelled()) return;
    const total = res.total_count ?? 0;
    if (logOffset > 0 && (total === 0 || logOffset >= total)) {
      setLogOffset(total === 0 ? 0 : Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE);
      return;
    }
    setLogData(res);
  }, [logAction, logSearch, logFrom, logTo, logDisciplinary, logOffset]);

  const loadLocks = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/locks');
    if (!isCancelled()) setLocksData(res);
  }, []);

  const loadBans = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams();
    if (banSearch.trim()) params.set('q', banSearch.trim());
    const qs = params.toString();
    const res = await apiFetch(`/api/moderation/bans${qs ? `?${qs}` : ''}`);
    if (!isCancelled()) setBansData(res);
  }, [banSearch]);

  const loadPendingAppealsCount = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/appeals?status=pending&limit=1&offset=0');
    if (!isCancelled()) setPendingAppealsTotal(res.total ?? 0);
  }, []);

  const loadAppeals = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({
      limit: String(APPEALS_PAGE_SIZE),
      offset: String(appealOffset),
    });
    if (appealStatusFilter) params.set('status', appealStatusFilter);
    const res = await apiFetch(`/api/moderation/appeals?${params.toString()}`);
    if (isCancelled()) return;
    const total = res.total ?? 0;
    if (appealOffset > 0 && (total === 0 || appealOffset >= total)) {
      setAppealOffset(total === 0 ? 0 : Math.floor((total - 1) / APPEALS_PAGE_SIZE) * APPEALS_PAGE_SIZE);
      return;
    }
    setAppealsData(res);
    if (appealStatusFilter === 'pending') {
      setPendingAppealsTotal(total);
    }
  }, [appealStatusFilter, appealOffset]);

  const loadTempBans = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/temp-bans');
    if (!isCancelled()) setTempBans(res.temp_bans || []);
  }, []);

  const loadTemplates = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/templates');
    if (!isCancelled()) setTemplates(res.templates || []);
  }, []);

  const safeRefresh = useCallback(
    (promises) =>
      Promise.all(promises).catch((err) => {
        toast.error(err?.message || 'Could not refresh moderation data.');
      }),
    [toast]
  );

  const handleCloseCase = useCallback(() => setInspectCaseId(null), []);

  const refreshActiveTab = useCallback(async () => {
    try {
      setRefreshing(true);
      await Promise.all([
        loadFlags(),
        loadLocks(),
        loadAppeals(),
        appealStatusFilter !== 'pending' ? loadPendingAppealsCount() : Promise.resolve(),
        loadTempBans(),
        tab === 'logs' ? loadLogs() : Promise.resolve(),
        tab === 'members' ? loadMembers() : Promise.resolve(),
        tab === 'bans' ? loadBans() : Promise.resolve(),
        tab === 'templates' ? loadTemplates() : Promise.resolve(),
      ]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRefreshing(false);
    }
  }, [
    appealStatusFilter,
    loadAppeals,
    loadBans,
    loadFlags,
    loadLocks,
    loadLogs,
    loadMembers,
    loadPendingAppealsCount,
    loadTempBans,
    loadTemplates,
    tab,
    toast,
  ]);

  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadFlags(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, flagSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [loadFlags, flagSearch, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadLocks(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load channel locks: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [loadLocks, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'logs') return undefined;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadLogs(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, logSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, loadLogs, logSearch, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'members') return undefined;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadMembers(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, memberSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, loadMembers, memberSearch, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'bans') return undefined;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadBans(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, banSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, loadBans, banSearch, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadAppeals(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load appeals: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [loadAppeals, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadTempBans(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load temporary bans: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [loadTempBans, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'templates') return undefined;
    let cancelled = false;
    loadTemplates(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load reason templates: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [tab, loadTemplates, refreshTick, toast]);

  const handleIssueWarning = async (payload) => {
    try {
      setModalBusy(true);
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
      setIssueOpen(false);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleResolveFlag = async (id, resolutionNote) => {
    try {
      setModalBusy(true);
      await apiFetch(`/api/flags/${id}/resolve`, {
        method: 'POST',
        body: JSON.stringify({ resolution_note: resolutionNote }),
      });
      toast.success(`Resolved #${id}.`);
      setResolveTarget(null);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleReopenFlag = async (id) => {
    if (reopeningId !== null) return;
    try {
      setReopeningId(id);
      await apiFetch(`/api/flags/${id}/reopen`, { method: 'POST' });
      toast.info(`Reopened #${id}.`);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setReopeningId(null);
    }
  };

  const handleDeleteFlag = async () => {
    if (!deleteTarget) return;
    try {
      setModalBusy(true);
      await apiFetch(`/api/flags/${deleteTarget.id}`, { method: 'DELETE' });
      toast.success(`Deleted #${deleteTarget.id} and recorded it in the moderation log.`);
      setDeleteTarget(null);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleUnlockChannel = async (channelId, body) => {
    try {
      setModalBusy(true);
      const res = await apiFetch(`/api/moderation/locks/${encodeURIComponent(channelId)}/unlock`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      toast.success(`Unlocked ${res.channel_name} and restored its original permissions.`);
      setUnlockTarget(null);
      await Promise.all([loadLocks(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleUnbanUser = async () => {
    if (!unbanTarget) return;
    try {
      setModalBusy(true);
      await apiFetch(`/api/members/${encodeURIComponent(unbanTarget.user_id)}/ban`, {
        method: 'DELETE',
        body: JSON.stringify({}),
      });
      toast.success(`Unbanned ${unbanTarget.display_name}.`);
      setUnbanTarget(null);
      await Promise.all([
        loadBans(),
        loadTempBans(),
        tab === 'logs' ? loadLogs() : Promise.resolve(),
      ]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const activeLocksCount = locksData?.locks?.length || 0;
  const pendingAppealsCount = pendingAppealsTotal;

  return (
    <PageGuideLayout
      pageKey="moderation"
      title="Flags & Moderation"
      subtitle="Review flags, member appeals, temporary bans, case history, channel locks, and reason templates."
      actions={
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => setIssueOpen(true)}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-amber-600 hover:bg-amber-500 text-white"
          >
            <PlusIcon className="h-4 w-4" />
            Issue Warning
          </button>
          <button
            type="button"
            disabled={refreshing}
            onClick={refreshActiveTab}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
          >
            <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>
      }
    >
      <div className="space-y-5">
        {/* Tab Bar */}
        <div className="flex flex-wrap gap-2 border-b border-gray-700 pb-3" role="tablist" aria-label="Moderation sections">
          {[
            { id: 'flags', label: `Flags & Warnings (${flagData?.active_count ?? 0} open)` },
            { id: 'appeals', label: `Appeals (${pendingAppealsCount} pending)` },
            { id: 'tempbans', label: `Temp Bans (${tempBans.length})` },
            { id: 'members', label: 'Member Lookup' },
            { id: 'bans', label: 'Bans' },
            { id: 'logs', label: 'Moderation Log' },
            { id: 'locks', label: `Channel Locks (${activeLocksCount})` },
            { id: 'templates', label: 'Templates' },
          ].map((t) => (
            <button
              key={t.id}
              type="button"
              role="tab"
              aria-selected={tab === t.id}
              onClick={() => setTab(t.id)}
              className={`px-3.5 py-2 rounded-lg text-sm font-medium transition ${
                tab === t.id
                  ? 'bg-indigo-600 text-white'
                  : 'bg-gray-800 text-gray-300 hover:bg-gray-700 border border-gray-700'
              }`}
            >
              {t.label}
            </button>
          ))}
        </div>

        {/* Tab 1: Flags & Warnings */}
        {tab === 'flags' && (
          <div className="space-y-4">
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2.5 bg-gray-800 border border-gray-700 rounded-xl p-3.5">
              <select
                value={flagStatus}
                onChange={(e) => { setFlagStatus(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by status"
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
              >
                <option value="active">Open Only</option>
                <option value="resolved">Resolved Only</option>
                <option value="all">All Statuses</option>
              </select>
              <select
                value={flagSeverity}
                onChange={(e) => { setFlagSeverity(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by severity"
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
              >
                <option value="">All Severities</option>
                <option value="yellow">Yellow Only</option>
                <option value="red">Red Only</option>
              </select>
              <select
                value={flagScope}
                onChange={(e) => { setFlagScope(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by scope"
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
              >
                <option value="">Members &amp; Channels</option>
                <option value="user">Member Warnings Only</option>
                <option value="channel">Channel Flags Only</option>
              </select>
              <select
                value={flagChannel}
                onChange={(e) => { setFlagChannel(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by channel"
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
              >
                <option value="">All Channels</option>
                {textChannels.map((ch) => (
                  <option key={ch.id} value={ch.id}>#{ch.name}</option>
                ))}
              </select>
              <div className="relative">
                <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-2.5 top-2.5" />
                <input
                  type="text"
                  value={flagSearch}
                  onChange={(e) => { setFlagSearch(e.target.value); setFlagOffset(0); }}
                  aria-label="Search flag reasons"
                  placeholder="Search reasons..."
                  className="w-full pl-8 pr-3 py-2 rounded-lg bg-gray-900 border border-gray-700 text-xs text-white placeholder-gray-500"
                />
              </div>
            </div>

            <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-hidden">
              {!flagData ? (
                <p className="p-6 text-sm text-gray-400">Loading flags...</p>
              ) : flagData.warnings.length === 0 ? (
                <p className="p-8 text-center text-sm text-gray-400">
                  No flags or warnings match these filters.
                </p>
              ) : (
                <div className="divide-y divide-gray-700/70">
                  {flagData.warnings.map((w) => (
                    <div key={w.id} className="p-4 flex flex-wrap items-start justify-between gap-4 hover:bg-gray-700/40">
                      <div className="min-w-0 flex-1 space-y-1.5">
                        <div className="flex flex-wrap items-center gap-2 text-xs">
                          <span
                            className={`px-2 py-0.5 rounded-full font-semibold ${
                              w.warning_type === 'red'
                                ? 'bg-red-900/70 text-red-200 border border-red-700'
                                : 'bg-amber-900/70 text-amber-200 border border-amber-700'
                            }`}
                          >
                            {w.warning_type === 'red' ? 'Red' : 'Yellow'} #{w.id}
                          </span>
                          {w.user_id ? (
                            <button
                              type="button"
                              onClick={() => openDossier(w.user_id, w.user_name)}
                              className="font-semibold text-indigo-300 hover:underline"
                            >
                              {w.user_name || 'Member'}
                            </button>
                          ) : (
                            <span className="font-semibold text-white">
                              {w.channel_name || 'Channel'}
                            </span>
                          )}
                          {w.user_id && w.channel_name && (
                            <span className="text-gray-400">in {w.channel_name}</span>
                          )}
                          <span className={w.is_active ? 'text-amber-300' : 'text-emerald-300'}>
                            · {w.is_active ? 'Open' : 'Resolved'}
                          </span>
                        </div>
                        <p className="text-sm text-gray-200 break-words">{w.reason}</p>
                        <p className="text-xs text-gray-400">
                          By {w.moderator_name} · <TimeDisplay value={w.created_at} />
                          {!w.is_active && w.resolved_by_name && (
                            <> · Resolved by {w.resolved_by_name}</>
                          )}
                          {w.resolution_note && (
                            <span className="text-emerald-300/90"> · Note: {w.resolution_note}</span>
                          )}
                        </p>
                      </div>
                      <div className="flex items-center gap-2 shrink-0">
                        {w.is_active ? (
                          <button
                            type="button"
                            onClick={() => setResolveTarget(w)}
                            className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white"
                          >
                            <CheckIcon className="h-3.5 w-3.5" />
                            Resolve
                          </button>
                        ) : (
                          <button
                            type="button"
                            disabled={reopeningId !== null}
                            onClick={() => handleReopenFlag(w.id)}
                            className="px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 disabled:opacity-50"
                          >
                            {reopeningId === w.id ? 'Reopening...' : 'Reopen'}
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => setDeleteTarget(w)}
                          className="p-1.5 rounded-lg text-gray-400 hover:text-red-300 hover:bg-red-950/50"
                          aria-label={`Delete flag #${w.id}`}
                        >
                          <TrashIcon className="h-4 w-4" />
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>

            {flagData && (flagOffset > 0 || flagData.total_count > PAGE_SIZE) && (
              <div className="flex items-center justify-between text-xs text-gray-400">
                <span>
                  {flagData.total_count === 0
                    ? 'No matching items'
                    : `Showing ${Math.min(flagOffset + 1, flagData.total_count)} to ${Math.min(
                        flagOffset + PAGE_SIZE,
                        flagData.total_count
                      )} of ${formatNumber(flagData.total_count)}`}
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={flagOffset === 0}
                    onClick={() => setFlagOffset((o) => Math.max(0, o - PAGE_SIZE))}
                    className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={flagOffset + PAGE_SIZE >= flagData.total_count}
                    onClick={() => setFlagOffset((o) => o + PAGE_SIZE)}
                    className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {tab === 'appeals' && (
          <AppealsQueueTab
            appealsData={appealsData}
            statusFilter={appealStatusFilter}
            onStatusFilterChange={(st) => {
              setAppealStatusFilter(st);
              setAppealOffset(0);
            }}
            offset={appealOffset}
            setOffset={setAppealOffset}
            pageSize={APPEALS_PAGE_SIZE}
            currentUserId={currentUserId}
            onOpenDossier={openDossier}
            onInspectCase={setInspectCaseId}
            onResolved={() =>
              safeRefresh([loadAppeals(), loadPendingAppealsCount(), loadLogs(), loadTempBans()])
            }
          />
        )}

        {tab === 'tempbans' && (
          <TempBansTab
            tempBans={tempBans}
            onOpenDossier={openDossier}
            onInspectCase={setInspectCaseId}
            onLifted={() =>
              safeRefresh([
                loadTempBans(),
                tab === 'bans' ? loadBans() : Promise.resolve(),
                loadLogs(),
              ])
            }
          />
        )}

        {tab === 'templates' && (
          <TemplatesTab templates={templates} onChanged={() => safeRefresh([loadTemplates()])} />
        )}

        {tab === 'members' && (
          <MemberLookupTab
            memberSearch={memberSearch}
            onMemberSearchChange={setMemberSearch}
            memberRole={memberRole}
            onMemberRoleChange={setMemberRole}
            roles={roles}
            members={memberList}
            onOpenDossier={openDossier}
          />
        )}

        {tab === 'logs' && (
          <ModerationLogsTab
            logData={logData}
            logAction={logAction}
            setLogAction={setLogAction}
            logSearch={logSearch}
            setLogSearch={setLogSearch}
            logFrom={logFrom}
            setLogFrom={setLogFrom}
            logTo={logTo}
            setLogTo={setLogTo}
            logDisciplinary={logDisciplinary}
            setLogDisciplinary={setLogDisciplinary}
            logOffset={logOffset}
            setLogOffset={setLogOffset}
            pageSize={PAGE_SIZE}
            onOpenDossier={openDossier}
            onInspectCase={setInspectCaseId}
          />
        )}

        {tab === 'locks' && (
          <ChannelLocksTab locks={locksData?.locks} onUnlock={setUnlockTarget} />
        )}

        {tab === 'bans' && (
          <BannedUsersTab
            bansData={bansData}
            banSearch={banSearch}
            onBanSearchChange={setBanSearch}
            onOpenDossier={openDossier}
            onUnban={setUnbanTarget}
          />
        )}
      </div>

      <IssueWarningModal
        open={issueOpen}
        busy={modalBusy}
        onSubmit={handleIssueWarning}
        onCancel={() => setIssueOpen(false)}
      />

      <ResolveFlagModal
        flag={resolveTarget}
        busy={modalBusy}
        onSubmit={handleResolveFlag}
        onCancel={() => setResolveTarget(null)}
      />

      <UnlockChannelModal
        lock={unlockTarget}
        busy={modalBusy}
        onSubmit={handleUnlockChannel}
        onCancel={() => setUnlockTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        variant="danger"
        title={`Delete flag #${deleteTarget?.id}?`}
        description="Permanently removes this flag or warning from active records and logs the deletion in your moderation log."
        confirmLabel="Delete Permanently"
        busy={modalBusy}
        onConfirm={handleDeleteFlag}
        onCancel={() => setDeleteTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(unbanTarget)}
        variant="warning"
        title={`Unban ${unbanTarget?.display_name}?`}
        description="Removes their server ban so they can rejoin with a valid invite. This is recorded in your moderation log."
        confirmLabel="Unban User"
        busy={modalBusy}
        onConfirm={handleUnbanUser}
        onCancel={() => setUnbanTarget(null)}
      />
      <CaseDetailModal
        caseId={inspectCaseId}
        onClose={handleCloseCase}
        onUpdated={() =>
          safeRefresh([loadLogs(), loadAppeals(), loadPendingAppealsCount(), loadTempBans()])
        }
      />
    </PageGuideLayout>
  );
}

export default Moderation;
