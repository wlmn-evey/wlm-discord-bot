import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  AcademicCapIcon,
  ArrowPathIcon,
  MagnifyingGlassIcon,
  PaperAirplaneIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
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

function WelcomeWagon({ user }) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const { openDossier, refreshTick } = useDossier();
  const labels = useMemo(() => resolveServerLabels({ guildMeta }), [guildMeta]);
  const canModerate = Boolean(
    user?.capabilities && (user.capabilities.is_admin || user.capabilities.is_moderator)
  );
  const isAdmin = Boolean(user?.capabilities && user.capabilities.is_admin);

  const [tab, setTab] = useState('welcome-queue');
  const [data, setData] = useState(null);
  const dataRef = useRef(null);
  const [newMembersNotice, setNewMembersNotice] = useState(null);
  const [queueData, setQueueData] = useState(null);
  const [waitingRoom, setWaitingRoom] = useState(null);
  const [history, setHistory] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);

  const [search, setSearch] = useState('');
  const [readyOnly, setReadyOnly] = useState(false);
  const [selectedIds, setSelectedIds] = useState([]);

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

  const loadAll = useCallback(
    async (isRefresh = false) => {
      const { signal, isCurrent } = loadGuard.begin();
      const hasData = Boolean(dataRef.current);
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const [newRes, queueRes, waitRes, histRes] = await Promise.allSettled([
          apiFetch('/api/welcome-wagon/new-members', { signal }),
          apiFetch('/api/welcome-wagon/queue', { signal }),
          apiFetch('/api/welcome-wagon/waiting-room', { signal }),
          apiFetch('/api/welcome-wagon/history?limit=50', { signal }),
        ]);
        if (!isCurrent()) return;
        if (newRes.status === 'fulfilled') {
          dataRef.current = newRes.value;
          setData(newRes.value);
          setNewMembersNotice(null);
        } else if (!isAbortError(newRes.reason)) {
          setNewMembersNotice(
            newRes.reason?.message || `${labels.newcomerRole} is not configured yet.`
          );
        }
        if (queueRes.status === 'fulfilled') {
          setQueueData(queueRes.value);
        }
        if (waitRes.status === 'fulfilled') {
          setWaitingRoom(waitRes.value);
        }
        if (histRes.status === 'fulfilled') {
          setHistory(histRes.value);
        }
        if (
          newRes.status === 'rejected' &&
          queueRes.status === 'rejected' &&
          waitRes.status === 'rejected'
        ) {
          throw queueRes.reason || newRes.reason;
        }
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (isRefresh && hasData) toast.error(err.message);
        else setError(err.message);
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [toast, loadGuard, labels.newcomerRole]
  );

  useEffect(() => {
    loadAll(Boolean(dataRef.current));
  }, [refreshTick, loadAll]);

  const threshold = data?.graduation_threshold || 50;

  const filteredMembers = useMemo(() => {
    const list = data?.members || [];
    const needle = search.trim().toLowerCase();
    return list.filter((m) => {
      if (readyOnly && !m.ready_for_graduation) return false;
      if (!needle) return true;
      return (
        m.display_name.toLowerCase().includes(needle) ||
        m.name.toLowerCase().includes(needle)
      );
    });
  }, [data, search, readyOnly]);

  const toggleSelect = (id) => {
    setSelectedIds((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const selectAllReady = () => {
    const readyIds = filteredMembers.filter((m) => m.ready_for_graduation).map((m) => m.id);
    setSelectedIds(readyIds);
  };

  const handleConfirmGraduate = async ({ announce, channelId }) => {
    if (!gradModalMembers.length) return;
    try {
      setGradBusy(true);
      const graduatedIds = gradModalMembers.map((m) => m.id);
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
      if (res.pronoun_warning) {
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

  const selectedMemberObjs = (data?.members || []).filter((m) => selectedIds.includes(m.id));
  const pendingWelcomeCount = queueData?.counts?.pending || 0;
  const fallingOffCount = queueData?.counts?.falling_off || 0;
  const welcomeQueueCount = queueData?.total ?? queueData?.items?.length ?? 0;
  const newInTownCount = data?.total ?? data?.members?.length ?? 0;
  const readyCount = data?.ready_count || 0;
  const waitingRoomCount = waitingRoom?.count || 0;

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'welcome',
        label: 'Needs Welcome',
        value: formatNumber(pendingWelcomeCount),
        tone: pendingWelcomeCount > 0 ? 'warning' : 'success',
      },
      {
        id: 'quiet',
        label: 'Quiet',
        value: formatNumber(fallingOffCount),
        tone: fallingOffCount > 0 ? 'warning' : 'neutral',
      },
      {
        id: 'ready',
        label: 'Ready',
        value: formatNumber(readyCount),
        tone: readyCount > 0 ? 'success' : 'neutral',
      },
      {
        id: 'waiting',
        label: labels.waitingRoomRole,
        value: formatNumber(waitingRoomCount),
        tone: waitingRoomCount > 0 ? 'accent' : 'neutral',
      },
    ],
    [pendingWelcomeCount, fallingOffCount, readyCount, waitingRoomCount, labels.waitingRoomRole]
  );

  const wwTabs = useMemo(
    () => [
      {
        id: 'welcome-queue',
        label: 'Welcome Queue',
        count: welcomeQueueCount,
        urgent: pendingWelcomeCount > 0,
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
        count: history?.total_count || 0,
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
    ],
    [
      welcomeQueueCount,
      pendingWelcomeCount,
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
              <button
                type="button"
                disabled={sendingReport}
                onClick={handleSendReport}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                <PaperAirplaneIcon className="h-3.5 w-3.5" aria-hidden="true" />
                {sendingReport ? 'Posting...' : 'Post Suggestions Now'}
              </button>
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
                    Guide waiting-room arrivals, claim newcomer welcomes, monitor quiet check-ins, and graduate active members.
                  </p>
                </div>
              </div>

              <div className="xl:col-span-8 grid grid-cols-2 sm:grid-cols-5 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                {[
                  {
                    key: 'pending',
                    label: 'Needs Welcome',
                    value: formatNumber(pendingWelcomeCount),
                    hint: pendingWelcomeCount > 0 ? 'Unclaimed' : 'All greeted',
                    toneClass: pendingWelcomeCount > 0 ? 'text-ochre-ink' : 'text-sage-ink',
                    active: tab === 'welcome-queue',
                    onClick: () => setTab('welcome-queue'),
                  },
                  {
                    key: 'falling_off',
                    label: 'Quiet / Falling Off',
                    value: formatNumber(fallingOffCount),
                    hint: fallingOffCount > 0 ? 'Check-in due' : 'Steady activity',
                    toneClass: fallingOffCount > 0 ? 'text-ochre-ink' : 'text-ink-muted',
                    active: tab === 'checkins',
                    onClick: () => setTab('checkins'),
                  },
                  {
                    key: 'new_in_town',
                    label: labels.newcomerRole,
                    value: formatNumber(newInTownCount),
                    hint: `${formatNumber(threshold)}+ msgs goal`,
                    toneClass: 'text-ink-muted',
                    active: tab === 'new-members' && !readyOnly,
                    onClick: () => {
                      setReadyOnly(false);
                      setTab('new-members');
                    },
                  },
                  {
                    key: 'ready',
                    label: 'Ready to Graduate',
                    value: formatNumber(readyCount),
                    hint: `${formatNumber(threshold)}+ msgs met`,
                    toneClass: readyCount > 0 ? 'text-sage-ink' : 'text-ink-muted',
                    active: tab === 'new-members' && readyOnly,
                    onClick: () => {
                      setReadyOnly(true);
                      setTab('new-members');
                    },
                  },
                  {
                    key: 'waiting',
                    label: labels.waitingRoomRole,
                    value: formatNumber(waitingRoomCount),
                    hint: waitingRoomCount > 0 ? 'Awaiting approval' : 'Room empty',
                    toneClass: waitingRoomCount > 0 ? 'text-accent-ink' : 'text-ink-muted',
                    active: tab === 'waiting-room',
                    onClick: () => setTab('waiting-room'),
                  },
                ].map((cell) => (
                  <button
                    key={cell.key}
                    type="button"
                    onClick={cell.onClick}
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
            className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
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
                  onClick={() => setTab(t.id)}
                  className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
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
            {tab === 'welcome-queue' && (
              <WelcomeQueueTab
                queueData={queueData}
                user={user}
                canModerate={canModerate}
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

            {tab === 'new-members' && newMembersNotice && !data && (
              <div className="wlm-ledger rounded-xl p-6 text-sm text-ink-secondary">
                {newMembersNotice} Configure your Newcomer Role in Setup &amp; Settings to track
                graduation progress.
              </div>
            )}

            {tab === 'new-members' && data && (
              <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                <div className="bg-inset/40 px-4 sm:px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
                  <div className="flex flex-wrap items-center gap-2.5 flex-1 min-w-[240px]">
                    <div className="relative flex-1 max-w-xs">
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
                        placeholder="Filter by member name..."
                        className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted"
                      />
                    </div>
                    <button
                      type="button"
                      aria-pressed={readyOnly}
                      onClick={() => {
                        setReadyOnly((v) => !v);
                        setSelectedIds([]);
                      }}
                      className={`px-3 py-2 rounded-lg text-xs font-semibold border transition-colors ${
                        readyOnly
                          ? 'bg-sage-bg border-sage-border text-sage-ink'
                          : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      Ready Only ({formatNumber(readyCount)})
                    </button>
                    {filteredMembers.some((m) => m.ready_for_graduation) && (
                      <button
                        type="button"
                        onClick={selectAllReady}
                        className="text-xs font-semibold text-accent-ink hover:underline"
                      >
                        Select all ready
                      </button>
                    )}
                  </div>

                  {selectedMemberObjs.length > 0 && (
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => setSelectedIds([])}
                        className="text-xs font-medium text-ink-muted hover:text-ink"
                      >
                        Clear ({selectedMemberObjs.length})
                      </button>
                      <button
                        type="button"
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
                        ? `No ${labels.newcomerRole} members match that filter right now.`
                        : `Everyone has graduated! No members currently hold ${labels.newcomerRole}.`}
                    </div>
                  ) : (
                    <table className="w-full text-left text-sm">
                      <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                        <tr>
                          <th className="py-3 pl-4 pr-2 w-8">
                            <span className="sr-only">Select</span>
                          </th>
                          <th className="py-3 px-3">Member</th>
                          <th className="py-3 px-3">Progress</th>
                          <th className="py-3 px-3 hidden sm:table-cell">Joined</th>
                          <th className="py-3 px-4 text-right">Action</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-line">
                        {filteredMembers.map((m) => {
                          const pct = Math.min(100, Math.round((m.message_count / threshold) * 100));
                          const checked = selectedIds.includes(m.id);
                          return (
                            <tr key={m.id} className="hover:bg-hover/60 transition-colors">
                              <td className="py-3 pl-4 pr-2">
                                <input
                                  type="checkbox"
                                  checked={checked}
                                  onChange={() => toggleSelect(m.id)}
                                  aria-label={`Select ${m.display_name}`}
                                  className="rounded border-line bg-card accent-accent"
                                />
                              </td>
                              <td className="py-3 px-3">
                                <div className="flex items-center gap-2.5 min-w-0">
                                  <img
                                    src={m.avatar_url}
                                    alt={m.display_name}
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
                                    <span className="text-xs text-ink-muted">@{m.name}</span>
                                  </div>
                                </div>
                              </td>
                              <td className="py-3 px-3 min-w-[160px]">
                                <div className="flex items-center justify-between text-xs mb-1 font-mono tabular-nums">
                                  <span
                                    className={
                                      m.ready_for_graduation
                                        ? 'text-sage-ink font-semibold'
                                        : 'text-ink-secondary'
                                    }
                                  >
                                    {formatNumber(m.message_count)} / {formatNumber(threshold)} msgs
                                  </span>
                                  <span className="text-ink-muted">{pct}%</span>
                                </div>
                                <div className="h-2 rounded-full bg-inset overflow-hidden">
                                  <div
                                    className={`h-full rounded-full ${
                                      m.ready_for_graduation ? 'bg-sage-fill' : 'bg-accent'
                                    }`}
                                    style={{ width: `${pct}%` }}
                                  />
                                </div>
                              </td>
                              <td className="py-3 px-3 text-xs text-ink-muted hidden sm:table-cell">
                                <TimeDisplay value={m.joined_at} />
                              </td>
                              <td className="py-3 px-4 text-right">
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
                                    onClick={() => setGradModalMembers([m])}
                                    className={`wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold transition-colors ${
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

            {tab === 'waiting-room' && (
              <WaitingRoomTab
                members={waitingRoom?.members}
                canModerate={canModerate}
                onOpenDossier={openDossier}
                onQuickApprove={setApproveTarget}
              />
            )}

            {tab === 'history' && (
              <GraduationHistoryTab
                logs={history?.logs}
                canModerate={canModerate}
                onOpenDossier={openDossier}
                onUngraduate={setUngradTarget}
                newcomerRoleLabel={labels.newcomerRole}
              />
            )}
          </div>
        </div>
      )}

      <GraduateConfirmModal
        open={gradModalMembers.length > 0}
        members={gradModalMembers}
        threshold={threshold}
        busy={gradBusy}
        onConfirm={handleConfirmGraduate}
        onCancel={() => setGradModalMembers([])}
      />

      <QuickApproveModal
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
