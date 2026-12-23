import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  AcademicCapIcon,
  ArrowPathIcon,
  MagnifyingGlassIcon,
  PaperAirplaneIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { useSearchParams } from 'react-router-dom';
import { isSandboxGuildId } from '../sandbox/constants';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, resolveServerLabels } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import ConfirmDialog from '../components/ConfirmDialog';
import { GraduateConfirmModal, QuickApproveModal } from '../components/welcome/WelcomeWagonModals';
import { GraduationHistoryTab, WaitingRoomTab } from '../components/welcome/WelcomeWagonTabs';
import WelcomeQueueTab from '../components/welcome/WelcomeQueueTab';
import CheckinsFallingOffTab from '../components/welcome/CheckinsFallingOffTab';
import OnboardingRolesCensusTab from '../components/welcome/OnboardingRolesCensusTab';

/** What moderators can use here without being on the welcome team. */
const MODERATOR_TABS = ['welcome-queue', 'waiting-room'];

function WelcomeWagon({ user }) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const { openDossier, refreshTick } = useDossier();
  const labels = useMemo(() => resolveServerLabels({ guildMeta }), [guildMeta]);
  const canModerate = Boolean(
    user?.capabilities && (user.capabilities.is_admin || user.capabilities.is_moderator)
  );
  const isAdmin = Boolean(user?.capabilities && user.capabilities.is_admin);
  // Moderators come here to let people in and to answer the welcome team's calls for help. The rest
  // of the page is the welcome team's own work.
  const canWelcome = Boolean(isAdmin || user?.capabilities?.is_welcome_wagon);
  const canOpen = useCallback((panel) => canWelcome || MODERATOR_TABS.includes(panel), [canWelcome]);

  const liveActionsPaused = guildMeta.rehearsalMode && !isSandboxGuildId(guildMeta.guildId);
  const [query, setQuery] = useSearchParams();
  const requestedTab = query.get('tab');
  const readyOnly = requestedTab === 'ready' && canOpen('new-members');
  const tab = readyOnly
    ? 'new-members'
    : ['new-members', 'waiting-room', 'history', 'checkins', 'roles-census'].includes(requestedTab)
      && canOpen(requestedTab)
      ? requestedTab
      : 'welcome-queue';
  const [data, setData] = useState(null);
  const loadedRef = useRef(false);
  const [queueData, setQueueData] = useState(null);
  const [waitingRoom, setWaitingRoom] = useState(null);
  const [history, setHistory] = useState(null);
  const [panelErrors, setPanelErrors] = useState({});
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);

  const [search, setSearch] = useState('');
  const [selectedIds, setSelectedIds] = useState([]);

  const setTab = (id, show) => {
    const next = new URLSearchParams(query);
    if (id === 'welcome-queue') next.delete('tab');
    else next.set('tab', id);
    if (show) next.set('show', show);
    setQuery(next, { replace: true });
    if (tab !== 'new-members' || !['new-members', 'ready'].includes(id)) setSearch('');
    setSelectedIds([]);
  };

  const [gradModalMembers, setGradModalMembers] = useState([]);
  const [gradBusy, setGradBusy] = useState(false);
  const [approveTarget, setApproveTarget] = useState(null);
  const [approveBusy, setApproveBusy] = useState(false);
  const [ungradTarget, setUngradTarget] = useState(null);
  const [ungradBusy, setUngradBusy] = useState(false);
  const [sendingReport, setSendingReport] = useState(false);
  const [cancellingQueueId, setCancellingQueueId] = useState(null);
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const loadGuard = useAbortableRequest();
  const pageGuard = useAbortableRequest();
  const [loadingMore, setLoadingMore] = useState(false);

  const loadAll = useCallback(
    async (isRefresh = false) => {
      pageGuard.abort();
      setLoadingMore(false);
      const { signal, isCurrent } = loadGuard.begin();
      const hasData = loadedRef.current;
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const panels = [
          ['welcome-queue', '/api/welcome-wagon/queue', setQueueData],
          ['new-members', '/api/welcome-wagon/new-members', setData],
          ['waiting-room', '/api/welcome-wagon/waiting-room', setWaitingRoom],
          ['history', '/api/welcome-wagon/history?limit=50', setHistory],
        ].filter(([panel]) => canOpen(panel));
        const results = await Promise.allSettled(panels.map(([, path]) => apiFetch(path, { signal })));
        if (!isCurrent()) return;
        const failures = {};
        panels.forEach(([panel, , assign], index) => {
          const result = results[index];
          assign(result.status === 'fulfilled' ? result.value : null);
          if (result.status === 'rejected') {
            failures[panel] = result.reason?.message || 'This section could not be loaded.';
          }
        });
        setPanelErrors(failures);
        if (Object.keys(failures).length === panels.length) {
          throw results[0].reason;
        }
        loadedRef.current = true;
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        setError(err.message);
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [canOpen, loadGuard, pageGuard]
  );

  useEffect(() => {
    loadAll(loadedRef.current);
  }, [refreshTick, loadAll]);

  const threshold = data?.graduation_threshold || 50;

  const filteredMembers = useMemo(() => {
    const list = data?.members || [];
    const needle = search.trim().replace(/^@/, '').toLowerCase();
    return list.filter((m) => {
      if (readyOnly && !m.ready_for_graduation) return false;
      if (!needle) return true;
      return (
        m.display_name?.toLowerCase().includes(needle) ||
        m.name?.toLowerCase().includes(needle) ||
        m.id.includes(needle)
      );
    });
  }, [data, search, readyOnly]);

  const toggleSelect = (id) => {
    setSelectedIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const readyIds = filteredMembers.filter((m) => m.ready_for_graduation).map((m) => m.id);

  const handleConfirmGraduate = async ({ announce, channelId }) => {
    if (!gradModalMembers.length) return;
    try {
      setGradBusy(true);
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
      setGradModalMembers([]);
      await loadAll(true);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setGradBusy(false);
    }
  };

  const handleCancelQueued = async (userId, name) => {
    if (cancellingQueueId !== null) return;
    try {
      setCancellingQueueId(userId);
      await apiFetch(`/api/welcome-wagon/queue/${encodeURIComponent(userId)}`, {
        method: 'DELETE',
      });
      toast.success(`Cancelled queued graduation for ${name}.`);
      await loadAll(true);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setCancellingQueueId(null);
    }
  };

  const handleSendReport = async () => {
    try {
      setSendingReport(true);
      const res = await apiFetch('/api/welcome-wagon/send-report', { method: 'POST' });
      toast.success(
        `Posted graduation suggestions to Discord (${res.suggested_count} ready ${
          res.suggested_count === 1 ? 'member' : 'members'
        }).`
      );
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSendingReport(false);
    }
  };

  const handleConfirmApprove = async (payload) => {
    if (!approveTarget) return;
    try {
      setApproveBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(approveTarget.id)}/approve`, {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      if (res.status === 'already_approved') {
        toast.info(`${res.display_name} is already approved.`);
      } else if (res.pronoun_warning) {
        toast.warning(res.pronoun_warning, 9000);
      } else {
        toast.success(`Approved ${res.display_name}!`);
      }
      setApproveTarget(null);
      await loadAll(true);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setApproveBusy(false);
    }
  };

  const handleConfirmUngraduate = async () => {
    if (!ungradTarget) return;
    try {
      setUngradBusy(true);
      await apiFetch(`/api/welcome-wagon/ungraduate/${encodeURIComponent(ungradTarget.target_user_id)}`, {
        method: 'POST',
      });
      toast.success(`Returned ${ungradTarget.target_user_name} to ${labels.newcomerRole}.`);
      setUngradTarget(null);
      await loadAll(true);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setUngradBusy(false);
    }
  };

  const selectedMemberObjs = filteredMembers.filter(
    (m) => !m.graduation_queued && selectedIds.includes(m.id)
  );
  // What there is to do in the queue: moderators are only needed there when a host asks for help.
  const queueJob = useMemo(() => {
    const counts = queueData?.counts;
    if (!canWelcome) {
      const count = counts?.escalated ?? null;
      return {
        label: 'Needs Help', show: 'escalated', count, hint: count > 0 ? 'Asked for a moderator' : 'Nobody needs help',
      };
    }
    const count = counts ? counts.pending + counts.claimed : null;
    return {
      label: 'To Welcome', show: 'to_welcome', count,
      hint: count > 0 ? `${formatNumber(counts.pending)} unclaimed` : 'All greeted',
    };
  }, [canWelcome, queueData]);
  const fallingOffCount = queueData ? queueData.counts?.falling_off ?? 0 : null;
  const welcomeQueueCount = queueData?.total ?? queueData?.items?.length ?? null;
  const newInTownCount = data?.bot_connected === false ? null : data?.total ?? data?.members?.length ?? null;
  const readyCount = data && data.bot_connected !== false ? data.ready_count ?? 0 : null;
  const waitingRoomCount = waitingRoom?.bot_connected === false ? null : waitingRoom?.total ?? waitingRoom?.count ?? null;
  const offline = (tab === 'new-members' && data?.bot_connected === false)
    || (tab === 'waiting-room' && waitingRoom?.bot_connected === false);

  const currentPage = {
    'welcome-queue': { path: 'queue', data: queueData, assign: setQueueData, field: 'items' },
    'new-members': { path: 'new-members', data, assign: setData, field: 'members' },
    'waiting-room': { path: 'waiting-room', data: waitingRoom, assign: setWaitingRoom, field: 'members' },
    history: { path: 'history', data: history, assign: setHistory, field: 'logs' },
  }[tab];
  const rows = currentPage?.data?.[currentPage.field] ?? [];
  const totalRows = currentPage?.data?.total ?? currentPage?.data?.total_count ?? rows.length;
  const moreRows = !offline && rows.length < totalRows && (
    !readyOnly || rows.filter((member) => member.ready_for_graduation).length < readyCount
  );

  const loadMore = async () => {
    if (!moreRows || loadingMore || refreshing) return;
    const { path, field, assign } = currentPage;
    const { signal, isCurrent } = pageGuard.begin();
    setLoadingMore(true);
    try {
      const page = await apiFetch(`/api/welcome-wagon/${path}?limit=100&offset=${rows.length}`, { signal });
      if (!isCurrent()) return;
      if (page.bot_connected === false && field === 'members') {
        assign(page);
        return;
      }
      const key = (row) => field === 'items' ? row.user_id : row.id;
      const combined = new Map(rows.map((row) => [key(row), row]));
      for (const row of page[field]) combined.set(key(row), row);
      if (combined.size === rows.length) {
        toast.info('This list has changed. Refresh to see the latest entries.');
        return;
      }
      assign({ ...page, offset: 0, [field]: [...combined.values()] });
    } catch (err) {
      if (isCurrent() && !isAbortError(err)) toast.error(err.message || 'Could not load more entries.');
    } finally {
      if (isCurrent()) setLoadingMore(false);
    }
  };

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'welcome',
        label: queueJob.label,
        value: queueJob.count === null ? '—' : formatNumber(queueJob.count),
        tone: queueJob.count > 0 ? 'warning' : 'success',
      },
      ...(canWelcome ? [{
        id: 'quiet',
        label: 'Quiet',
        value: fallingOffCount === null ? '—' : formatNumber(fallingOffCount),
        tone: fallingOffCount > 0 ? 'warning' : 'neutral',
      },
      {
        id: 'ready',
        label: 'Ready',
        value: readyCount === null ? '—' : formatNumber(readyCount),
        tone: readyCount > 0 ? 'success' : 'neutral',
      }] : []),
      {
        id: 'waiting',
        label: labels.waitingRoomRole,
        value: waitingRoomCount === null ? '—' : formatNumber(waitingRoomCount),
        tone: waitingRoomCount > 0 ? 'accent' : 'neutral',
      },
    ],
    [canWelcome, queueJob, fallingOffCount, readyCount, waitingRoomCount, labels.waitingRoomRole]
  );

  const wwTabs = useMemo(
    () => [
      {
        id: 'welcome-queue',
        label: 'Welcome Queue',
        count: canWelcome ? welcomeQueueCount : queueJob.count,
        urgent: queueJob.count > 0,
      },
      {
        id: 'new-members',
        label: labels.newcomerRole,
        count: newInTownCount,
        urgent: readyCount > 0,
      },
      {
        id: 'waiting-room',
        label: labels.waitingRoomRole,
        count: waitingRoomCount,
        urgent: waitingRoomCount > 0,
      },
      {
        id: 'history',
        label: 'History',
        count: history?.total_count ?? null,
        urgent: false,
      },
      {
        id: 'checkins',
        label: 'Check-Ins & Quiet',
        count: fallingOffCount > 0 ? fallingOffCount : null,
        urgent: fallingOffCount > 0,
      },
      {
        id: 'roles-census',
        label: 'Self-Roles & Census',
        count: null,
        urgent: false,
      },
    ].filter((item) => canOpen(item.id)),
    [
      canOpen,
      canWelcome,
      welcomeQueueCount,
      queueJob,
      newInTownCount,
      readyCount,
      waitingRoomCount,
      history?.total_count,
      fallingOffCount,
      labels.newcomerRole,
      labels.waitingRoomRole,
    ]
  );

  return (
    <PageGuideLayout
      pageKey="welcome-wagon"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title={labels.welcomeTeamRole}
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {canWelcome && (
                <button
                  type="button"
                  disabled={sendingReport}
                  onClick={handleSendReport}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  <PaperAirplaneIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  {sendingReport ? 'Posting...' : 'Post Suggestions Now'}
                </button>
              )}
              <button
                type="button"
                disabled={refreshing}
                onClick={() => loadAll(true)}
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
      {loading && !data && !queueData ? (
        <div className="text-sm text-ink-muted py-8">Loading {labels.welcomeTeamRole} roster...</div>
      ) : error && !data && !queueData ? (
        <div className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
          <span>Couldn&apos;t load {labels.welcomeTeamRole}: {error}</span>
          <button
            type="button"
            onClick={() => loadAll(false)}
            className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : (
        <div className="space-y-5">
          {/* Dispatch Summary Ledger */}
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <section
              aria-label="Welcome Wagon summary"
              className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card"
            >
              <div className="xl:col-span-4 p-5 sm:p-6 flex flex-col justify-between gap-2">
                <div>
                  <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                    {labels.welcomeTeamRole}
                  </h1>
                  <p className="text-sm text-ink-secondary mt-1 leading-relaxed">
                    {canWelcome
                      ? 'Guide waiting-room arrivals, claim newcomer welcomes, monitor quiet check-ins, and graduate active members.'
                      : 'Let waiting-room arrivals in, and step in when the welcome team asks for help.'}
                  </p>
                </div>
              </div>

              <div className={`xl:col-span-8 grid grid-cols-2 ${canWelcome ? 'sm:grid-cols-5' : ''} divide-y sm:divide-y-0 divide-x divide-line bg-inset/25`}>
                {[
                  {
                    key: 'pending',
                    label: queueJob.label,
                    value: queueJob.count === null ? '—' : formatNumber(queueJob.count),
                    hint: queueJob.count === null ? 'Unavailable' : queueJob.hint,
                    toneClass: queueJob.count > 0 ? 'text-ochre-ink' : 'text-sage-ink',
                    active: tab === 'welcome-queue',
                    tab: 'welcome-queue',
                    show: queueJob.show,
                  },
                  {
                    key: 'falling_off',
                    label: 'Quiet / Falling Off',
                    value: fallingOffCount === null ? '—' : formatNumber(fallingOffCount),
                    hint: fallingOffCount === null ? 'Unavailable' : fallingOffCount > 0 ? 'Check-in due' : 'Steady activity',
                    toneClass: fallingOffCount > 0 ? 'text-ochre-ink' : 'text-ink-muted',
                    active: tab === 'checkins',
                    tab: 'checkins',
                  },
                  {
                    key: 'new_in_town',
                    label: labels.newcomerRole,
                    value: newInTownCount === null ? '—' : formatNumber(newInTownCount),
                    hint: newInTownCount === null ? 'Unavailable' : `${formatNumber(threshold)}+ msgs goal`,
                    toneClass: 'text-ink-muted',
                    active: tab === 'new-members' && !readyOnly,
                    tab: 'new-members',
                  },
                  {
                    key: 'ready',
                    label: 'Ready to Graduate',
                    value: readyCount === null ? '—' : formatNumber(readyCount),
                    hint: readyCount === null ? 'Unavailable' : `${formatNumber(threshold)}+ msgs met`,
                    toneClass: readyCount > 0 ? 'text-sage-ink' : 'text-ink-muted',
                    active: tab === 'new-members' && readyOnly,
                    tab: 'ready',
                  },
                  {
                    key: 'waiting',
                    label: labels.waitingRoomRole,
                    value: waitingRoomCount === null ? '—' : formatNumber(waitingRoomCount),
                    hint: waitingRoomCount === null ? 'Unavailable' : waitingRoomCount > 0 ? 'Awaiting approval' : 'Room empty',
                    toneClass: waitingRoomCount > 0 ? 'text-accent-ink' : 'text-ink-muted',
                    active: tab === 'waiting-room',
                    tab: 'waiting-room',
                  },
                ].filter((cell) => canOpen(cell.tab)).map((cell) => (
                  <button
                    key={cell.key}
                    type="button"
                    onClick={() => setTab(cell.tab, cell.show)}
                    className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                      cell.active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                    }`}
                  >
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      {cell.label}
                    </span>
                    <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                      {cell.value}
                    </span>
                    <span className={`text-xs font-medium ${cell.toneClass}`}>{cell.hint}</span>
                  </button>
                ))}
              </div>
            </section>

            {/* Pending Offline Graduations Banner */}
            {(data?.pending_queue || []).length > 0 && (
              <div className="bg-ochre-bg px-5 py-3.5 space-y-2">
                <p className="font-mono text-[11px] font-bold uppercase tracking-[0.08em] text-ochre-ink">
                  Pending Offline Graduations ({data.pending_queue.length})
                </p>
                <div className="flex flex-wrap gap-2">
                  {data.pending_queue.map((q) => (
                    <span
                      key={q.user_id}
                      className="inline-flex items-center gap-2 px-2.5 py-1 rounded-lg bg-card border border-ochre-border text-xs font-medium text-ink"
                    >
                      {q.user_name}
                      <button
                        type="button"
                        disabled={cancellingQueueId !== null}
                        onClick={() => handleCancelQueued(q.user_id, q.user_name)}
                        className="text-ink-muted hover:text-clay-ink disabled:opacity-50"
                        aria-label={`Cancel queued graduation for ${q.user_name}`}
                      >
                        <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    </span>
                  ))}
                </div>
              </div>
            )}
          </div>

          {/* Architectural Hairline Tab Strip */}
          <div
            className="flex flex-wrap items-center gap-1 border-b border-line"
            role="tablist"
            aria-label="Welcome Wagon sections"
          >
            {wwTabs.map((t, idx) => {
              const selected = tab === t.id;
              return (
                <button
                  key={t.id}
                  id={`${tabPrefix}-tab-${t.id}`}
                  ref={(el) => {
                    tabRefs.current[idx] = el;
                  }}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  aria-controls={`${tabPrefix}-panel-${t.id}`}
                  tabIndex={selected ? 0 : -1}
                  onKeyDown={(e) =>
                    handleRovingKeyDown(
                      e,
                      wwTabs,
                      idx,
                      (next) => setTab(next.id),
                      tabRefs
                    )
                  }
                  onClick={() => { if (!selected) setTab(t.id); }}
                  className={`inline-flex items-center gap-2 px-3.5 py-2.5 min-h-11 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                    selected
                      ? 'border-accent text-accent-ink'
                      : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                  }`}
                >
                  <span>{t.label}</span>
                  {t.count !== null && (
                    <span
                      className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                        t.urgent
                          ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                          : selected
                            ? 'bg-accent-soft text-accent-ink'
                            : 'bg-inset text-ink-muted'
                      }`}
                    >
                      {formatNumber(t.count)}
                    </span>
                  )}
                </button>
              );
            })}
          </div>

          <div
            id={`${tabPrefix}-panel-${tab}`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-${tab}`}
            className="space-y-4"
          >
            {moreRows && (
              <div className="flex flex-wrap items-center justify-between gap-2 text-sm text-ink-secondary">
                <p role="status">
                  Loaded {formatNumber(rows.length)} of {formatNumber(totalRows)} entries.
                  {(tab === 'welcome-queue' || tab === 'new-members') && ' Filters apply to loaded entries.'}
                </p>
                <button type="button" disabled={loadingMore || refreshing} onClick={loadMore}
                  className="wlm-pressable min-h-11 rounded-lg border border-line bg-card px-3 font-semibold hover:bg-hover disabled:opacity-50">
                  {loadingMore ? 'Loading…' : 'Load more'}
                </button>
              </div>
            )}
            {offline && (
              <div role="status" className="wlm-inset p-4 text-sm">
                The bot is disconnected. Refresh after it reconnects to see the current roster.
              </div>
            )}
            {liveActionsPaused && ['new-members', 'waiting-room', 'history'].includes(tab) && (
              <div role="status" className="wlm-inset p-4 text-sm">
                Approvals and graduation changes are paused during rehearsal.
              </div>
            )}
            {panelErrors[tab] && (
              <div role="alert" className="wlm-inset p-4 text-sm">
                <p>{panelErrors[tab]}</p>
                <button type="button" onClick={() => loadAll(true)} className="mt-2 underline">Retry this section</button>
              </div>
            )}
            {tab === 'welcome-queue' && !panelErrors[tab] && (
              <WelcomeQueueTab
                queueData={queueData}
                user={user}
                canModerate={canModerate}
                canWelcome={canWelcome}
                isAdmin={isAdmin}
                onOpenDossier={openDossier}
                onRefresh={() => loadAll(true)}
              />
            )}

            {tab === 'checkins' && (
              <CheckinsFallingOffTab
                isAdmin={isAdmin}
                onRefreshQueue={() => loadAll(true)}
              />
            )}

            {tab === 'roles-census' && <OnboardingRolesCensusTab isAdmin={isAdmin} />}

            {tab === 'new-members' && data && !offline && (
              <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                <div className="bg-inset/40 px-4 sm:px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
                  <div className="flex flex-wrap items-center gap-2.5 flex-1 min-w-0">
                    <div className="relative basis-full sm:flex-1 sm:min-w-56 max-w-xs">
                      <MagnifyingGlassIcon
                        className="h-4 w-4 text-ink-muted absolute left-3 top-2.5"
                        aria-hidden="true"
                      />
                      <input
                        type="text"
                        value={search}
                        onChange={(e) => {
                          setSearch(e.target.value);
                          setSelectedIds([]);
                        }}
                        aria-label={`Filter ${labels.newcomerRole} members`}
                        placeholder="Name, @username or ID"
                        className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted"
                      />
                    </div>
                    <button
                      type="button"
                      aria-pressed={readyOnly}
                      onClick={() => setTab(readyOnly ? 'new-members' : 'ready')}
                      className={`px-3 py-2 rounded-lg text-xs font-semibold border transition-colors ${
                        readyOnly
                          ? 'bg-sage-bg border-sage-border text-sage-ink'
                          : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      Ready Only ({formatNumber(readyCount)})
                    </button>
                    {!liveActionsPaused && readyIds.length > 0 && (
                      <button
                        type="button"
                        onClick={() => setSelectedIds(readyIds.slice(0, 50))}
                        className="text-xs font-semibold text-accent-ink hover:underline"
                      >
                        {readyIds.length > 50 ? 'Select first 50 ready' : moreRows ? 'Select loaded ready members' : 'Select all ready'}
                      </button>
                    )}
                  </div>

                  {selectedMemberObjs.length > 0 && (
                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        type="button"
                        onClick={() => setSelectedIds([])}
                        className="text-xs font-medium text-ink-muted hover:text-ink"
                      >
                        Clear ({selectedMemberObjs.length})
                      </button>
                      <button
                        type="button"
                        disabled={liveActionsPaused}
                        onClick={() => setGradModalMembers(selectedMemberObjs)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
                      >
                        <AcademicCapIcon className="h-4 w-4" aria-hidden="true" />
                        Graduate Selected ({selectedMemberObjs.length})
                      </button>
                    </div>
                  )}
                </div>

                <div className="bg-card overflow-x-auto">
                  {filteredMembers.length === 0 ? (
                    <div className="p-8 text-center text-sm text-ink-muted">
                      {search || readyOnly
                        ? moreRows
                          ? 'No loaded members match. Load more entries or change your filter.'
                          : `No ${labels.newcomerRole} members match that filter right now.`
                        : `No members currently hold ${labels.newcomerRole}.`}
                    </div>
                  ) : (
                    <table className="w-full text-left text-sm max-md:block">
                      <thead className="max-md:sr-only bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                        <tr>
                          <th className="py-3 pl-4 pr-2 w-8">
                            <span className="sr-only">Select</span>
                          </th>
                          <th className="py-3 px-3">Member</th>
                          <th className="py-3 px-3">Progress</th>
                          <th className="py-3 px-3 hidden md:table-cell">Joined</th>
                          <th className="py-3 px-4 text-right">Action</th>
                        </tr>
                      </thead>
                      <tbody className="max-md:block divide-y divide-line">
                        {filteredMembers.map((m) => {
                          const pct = Math.min(100, Math.round((m.message_count / threshold) * 100));
                          const reachedGoal = m.message_count >= threshold;
                          const checked = selectedIds.includes(m.id);
                          return (
                            <tr key={m.id} className="max-md:grid max-md:grid-cols-[auto_minmax(0,1fr)] hover:bg-hover/60 transition-colors">
                              <td className="py-3 pl-4 pr-2">
                                <input
                                  type="checkbox"
                                  disabled={liveActionsPaused || m.graduation_queued}
                                  checked={checked && !m.graduation_queued}
                                  onChange={() => toggleSelect(m.id)}
                                  aria-label={`Select ${m.display_name}`}
                                  className="rounded border-line bg-card accent-accent"
                                />
                              </td>
                              <td className="py-3 px-3">
                                <div className="flex items-center gap-2.5 min-w-0">
                                  <img
                                    src={m.avatar_url || undefined}
                                    alt=""
                                    className="h-8 w-8 rounded-full border border-line shrink-0"
                                  />
                                  <div className="min-w-0">
                                    {canModerate ? (
                                      <button
                                        type="button"
                                        onClick={() => openDossier(m.id, m.display_name)}
                                        className="font-semibold text-accent-ink hover:underline truncate block max-w-[200px]"
                                      >
                                        {m.display_name}
                                      </button>
                                    ) : (
                                      <span className="font-semibold text-ink truncate block max-w-[200px]">
                                        {m.display_name}
                                      </span>
                                    )}
                                    <span className="block truncate text-xs text-ink-muted">@{m.name}</span>
                                  </div>
                                </div>
                              </td>
                              <td className="max-md:col-span-full max-md:py-1 max-md:px-4 py-3 px-3 min-w-[160px]">
                                <div className="flex items-center justify-between text-xs mb-1 font-mono tabular-nums">
                                  <span
                                    className={reachedGoal ? 'text-sage-ink font-semibold' : 'text-ink-secondary'}
                                  >
                                    {formatNumber(m.message_count)} / {formatNumber(threshold)} msgs
                                  </span>
                                  <span className="text-ink-muted">{pct}%</span>
                                </div>
                                <div className="h-2 rounded-full bg-inset overflow-hidden">
                                  <div
                                    className={`h-full rounded-full ${reachedGoal ? 'bg-sage-fill' : 'bg-accent'}`}
                                    style={{ width: `${pct}%` }}
                                  />
                                </div>
                              </td>
                              <td className="py-3 px-3 text-xs text-ink-muted hidden md:table-cell">
                                <TimeDisplay value={m.joined_at} />
                              </td>
                              <td className="max-md:col-span-full py-3 px-4 text-right">
                                {m.graduation_queued ? (
                                  <button
                                    type="button"
                                    disabled={cancellingQueueId !== null}
                                    onClick={() => handleCancelQueued(m.id, m.display_name)}
                                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border disabled:opacity-50"
                                  >
                                    {cancellingQueueId === m.id ? 'Cancelling...' : 'Cancel Queue'}
                                  </button>
                                ) : (
                                  <button
                                    type="button"
                                    disabled={liveActionsPaused}
                                    aria-label={`Graduate ${m.display_name}`}
                                    onClick={() => setGradModalMembers([m])}
                                    className={`wlm-pressable min-h-11 px-3 py-1.5 rounded-lg text-xs font-semibold transition-colors disabled:opacity-50 ${
                                      m.ready_for_graduation
                                        ? 'bg-sage-fill text-on-accent'
                                        : 'bg-canvas hover:bg-hover text-ink border border-line'
                                    }`}
                                  >
                                    Graduate
                                  </button>
                                )}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  )}
                </div>
              </div>
            )}

            {tab === 'waiting-room' && !offline && !panelErrors[tab] && (
              <WaitingRoomTab
                members={waitingRoom?.members}
                canModerate={canModerate}
                onOpenDossier={openDossier}
                liveActionsPaused={liveActionsPaused}
                onQuickApprove={setApproveTarget}
              />
            )}

            {tab === 'history' && !panelErrors[tab] && (
              <GraduationHistoryTab
                logs={history?.logs}
                canModerate={canModerate}
                onOpenDossier={openDossier}
                liveActionsPaused={liveActionsPaused}
                onUngraduate={setUngradTarget}
                newcomerRoleLabel={labels.newcomerRole}
              />
            )}
          </div>
        </div>
      )}

      <GraduateConfirmModal
        labels={labels}
        open={gradModalMembers.length > 0}
        members={gradModalMembers}
        threshold={threshold}
        busy={gradBusy}
        onConfirm={handleConfirmGraduate}
        onCancel={() => setGradModalMembers([])}
      />

      <QuickApproveModal
        labels={labels}
        open={Boolean(approveTarget)}
        member={approveTarget}
        busy={approveBusy}
        onConfirm={handleConfirmApprove}
        onCancel={() => setApproveTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(ungradTarget)}
        variant="warning"
        title={`Return ${ungradTarget?.target_user_name} to ${labels.newcomerRole}?`}
        description={`This re-adds ${labels.newcomerRole} so ${labels.welcomeTeamRole} can keep supporting them.`}
        confirmLabel={`Return to ${labels.newcomerRole}`}
        busy={ungradBusy}
        onConfirm={handleConfirmUngraduate}
        onCancel={() => setUngradTarget(null)}
      />
    </PageGuideLayout>
  );
}

export default WelcomeWagon;
