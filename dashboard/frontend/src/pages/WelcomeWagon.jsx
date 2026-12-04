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
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import ConfirmDialog from '../components/ConfirmDialog';
import { GraduateConfirmModal, QuickApproveModal } from '../components/welcome/WelcomeWagonModals';
import { GraduationHistoryTab, WaitingRoomTab } from '../components/welcome/WelcomeWagonTabs';
import WelcomeQueueTab from '../components/welcome/WelcomeQueueTab';
import CheckinsFallingOffTab from '../components/welcome/CheckinsFallingOffTab';
import OnboardingRolesCensusTab from '../components/welcome/OnboardingRolesCensusTab';

function WelcomeWagon({ user }) {
  const toast = useToast();
  const { openDossier, refreshTick } = useDossier();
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
          setNewMembersNotice(newRes.reason?.message || 'New In Town role is not configured yet.');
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
    [toast, loadGuard]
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
      toast.success(`Returned ${ungradTarget.target_user_name} to New In Town.`);
      setUngradTarget(null);
      await loadAll(true);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setUngradBusy(false);
    }
  };

  const selectedMemberObjs = (data?.members || []).filter((m) => selectedIds.includes(m.id));

  return (
    <PageGuideLayout
      pageKey="welcome-wagon"
      title="Welcome Wagon"
      subtitle="Track New In Town progress, welcome waiting-room arrivals, and graduate members smoothly."
      actions={
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={sendingReport}
            onClick={handleSendReport}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
          >
            <PaperAirplaneIcon className="h-4 w-4" />
            {sendingReport ? 'Posting...' : 'Post Suggestions Now'}
          </button>
          <button
            type="button"
            disabled={refreshing}
            onClick={() => loadAll(true)}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-50"
          >
            <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>
      }
    >
      {loading && !data && !queueData ? (
        <div className="text-sm text-gray-400 py-8">Loading Welcome Wagon roster...</div>
      ) : error && !data && !queueData ? (
        <div className="rounded-xl bg-red-950/60 border border-red-700 p-5 text-sm text-red-200 flex flex-wrap items-center justify-between gap-3">
          <span>Couldn&apos;t load Welcome Wagon: {error}</span>
          <button
            type="button"
            onClick={() => loadAll(false)}
            className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : (
        <div className="space-y-5">
          {/* KPI Strip */}
          <div className="grid grid-cols-2 lg:grid-cols-5 gap-3">
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">Needs Welcome</p>
              <p className="text-2xl font-bold text-amber-300 mt-1">
                {formatNumber(queueData?.counts?.pending || 0)}
              </p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">Quiet / Falling Off</p>
              <p className="text-2xl font-bold text-orange-300 mt-1">
                {formatNumber(queueData?.counts?.falling_off || 0)}
              </p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">In New In Town</p>
              <p className="text-2xl font-bold text-white mt-1">{formatNumber(data?.members?.length || 0)}</p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-emerald-700/50 p-4">
              <p className="text-xs text-emerald-300">Ready to Graduate ({threshold}+ msgs)</p>
              <p className="text-2xl font-bold text-emerald-300 mt-1">{formatNumber(data?.ready_count || 0)}</p>
            </div>
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
              <p className="text-xs text-gray-400">In Waiting Room</p>
              <p className="text-2xl font-bold text-indigo-300 mt-1">{formatNumber(waitingRoom?.count || 0)}</p>
            </div>
          </div>

          {/* Pending Queue Banner */}
          {(data?.pending_queue || []).length > 0 && (
            <div className="rounded-xl bg-amber-950/40 border border-amber-600/60 p-4 space-y-2">
              <p className="text-xs font-semibold text-amber-200">
                Pending Offline Graduations ({data.pending_queue.length})
              </p>
              <div className="flex flex-wrap gap-2">
                {data.pending_queue.map((q) => (
                  <span
                    key={q.user_id}
                    className="inline-flex items-center gap-2 px-2.5 py-1 rounded-lg bg-gray-900 border border-amber-700/60 text-xs text-amber-100"
                  >
                    {q.user_name}
                    <button
                      type="button"
                      disabled={cancellingQueueId !== null}
                      onClick={() => handleCancelQueued(q.user_id, q.user_name)}
                      className="text-amber-300 hover:text-red-300 disabled:opacity-50"
                      aria-label={`Cancel queued graduation for ${q.user_name}`}
                    >
                      <XMarkIcon className="h-3.5 w-3.5" />
                    </button>
                  </span>
                ))}
              </div>
            </div>
          )}

          {/* Tab Bar */}
          {(() => {
            const wwTabs = [
              { id: 'welcome-queue', label: `Welcome Queue (${queueData?.items?.length || 0})` },
              { id: 'new-members', label: `New In Town (${data?.members?.length || 0})` },
              { id: 'waiting-room', label: `Waiting Room (${waitingRoom?.count || 0})` },
              { id: 'history', label: `History (${history?.total_count || 0})` },
              { id: 'checkins', label: 'Check-Ins & Quiet' },
              { id: 'roles-census', label: 'Self-Roles & Census' },
            ];
            return (
              <div
                className="flex flex-wrap gap-2 border-b border-gray-700 pb-3"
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
                      className={`px-3.5 py-2 rounded-lg text-sm font-medium transition ${
                        selected
                          ? 'bg-indigo-600 text-white'
                          : 'bg-gray-800 text-gray-300 hover:bg-gray-700 border border-gray-700'
                      }`}
                    >
                      {t.label}
                    </button>
                  );
                })}
              </div>
            );
          })()}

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
            <div className="wlm-surface p-6 text-sm text-ink-secondary">
              {newMembersNotice} Configure the New In Town role in Setup &amp; Settings to track graduation progress.
            </div>
          )}

          {tab === 'new-members' && data && (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex flex-wrap items-center gap-2.5 flex-1 min-w-[240px]">
                  <div className="relative flex-1 max-w-xs">
                    <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-2.5" />
                    <input
                      type="text"
                      value={search}
                      onChange={(e) => {
                        setSearch(e.target.value);
                        setSelectedIds([]);
                      }}
                      aria-label="Filter New In Town members"
                      placeholder="Filter by member name..."
                      className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-800 border border-gray-700 text-sm text-white placeholder-gray-500"
                    />
                  </div>
                  <button
                    type="button"
                    aria-pressed={readyOnly}
                    onClick={() => {
                      setReadyOnly((v) => !v);
                      setSelectedIds([]);
                    }}
                    className={`px-3 py-2 rounded-lg text-xs font-semibold border transition ${
                      readyOnly
                        ? 'bg-emerald-600/25 border-emerald-500 text-emerald-200'
                        : 'bg-gray-800 border-gray-700 text-gray-300 hover:bg-gray-700'
                    }`}
                  >
                    Ready Only ({data?.ready_count || 0})
                  </button>
                  {filteredMembers.some((m) => m.ready_for_graduation) && (
                    <button
                      type="button"
                      onClick={selectAllReady}
                      className="text-xs font-medium text-indigo-300 hover:text-indigo-200"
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
                      className="text-xs text-gray-400 hover:text-white"
                    >
                      Clear ({selectedMemberObjs.length})
                    </button>
                    <button
                      type="button"
                      onClick={() => setGradModalMembers(selectedMemberObjs)}
                      className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white"
                    >
                      <AcademicCapIcon className="h-4 w-4" />
                      Graduate Selected ({selectedMemberObjs.length})
                    </button>
                  </div>
                )}
              </div>

              <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
                {filteredMembers.length === 0 ? (
                  <div className="p-8 text-center text-sm text-gray-400">
                    {search || readyOnly
                      ? 'No New In Town members match that filter right now.'
                      : 'Everyone has graduated! No members currently hold New In Town.'}
                  </div>
                ) : (
                  <table className="w-full text-left text-sm">
                    <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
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
                    <tbody className="divide-y divide-gray-700/70">
                      {filteredMembers.map((m) => {
                        const pct = Math.min(100, Math.round((m.message_count / threshold) * 100));
                        const checked = selectedIds.includes(m.id);
                        return (
                          <tr key={m.id} className="hover:bg-gray-700/40">
                            <td className="py-3 pl-4 pr-2">
                              <input
                                type="checkbox"
                                checked={checked}
                                onChange={() => toggleSelect(m.id)}
                                aria-label={`Select ${m.display_name}`}
                                className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
                              />
                            </td>
                            <td className="py-3 px-3">
                              <div className="flex items-center gap-2.5 min-w-0">
                                <img
                                  src={m.avatar_url}
                                  alt={m.display_name}
                                  className="h-8 w-8 rounded-full border border-gray-600 shrink-0"
                                />
                                <div className="min-w-0">
                                  {canModerate ? (
                                    <button
                                      type="button"
                                      onClick={() => openDossier(m.id, m.display_name)}
                                      className="font-medium text-indigo-300 hover:underline truncate block max-w-[200px]"
                                    >
                                      {m.display_name}
                                    </button>
                                  ) : (
                                    <span className="font-medium text-white truncate block max-w-[200px]">
                                      {m.display_name}
                                    </span>
                                  )}
                                  <span className="text-xs text-gray-500">@{m.name}</span>
                                </div>
                              </div>
                            </td>
                            <td className="py-3 px-3 min-w-[160px]">
                              <div className="flex items-center justify-between text-xs mb-1">
                                <span className={m.ready_for_graduation ? 'text-emerald-300 font-semibold' : 'text-gray-300'}>
                                  {formatNumber(m.message_count)} / {formatNumber(threshold)} msgs
                                </span>
                                <span className="text-gray-500">{pct}%</span>
                              </div>
                              <div className="h-2 rounded-full bg-gray-900 overflow-hidden">
                                <div
                                  className={`h-full rounded-full ${
                                    m.ready_for_graduation ? 'bg-emerald-500' : 'bg-indigo-500'
                                  }`}
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                            </td>
                            <td className="py-3 px-3 text-xs text-gray-400 hidden sm:table-cell">
                              <TimeDisplay value={m.joined_at} />
                            </td>
                            <td className="py-3 px-4 text-right">
                              {m.graduation_queued ? (
                                <button
                                  type="button"
                                  disabled={cancellingQueueId !== null}
                                  onClick={() => handleCancelQueued(m.id, m.display_name)}
                                  className="px-3 py-1.5 rounded-lg text-xs font-medium bg-amber-900/50 hover:bg-amber-800/70 text-amber-200 border border-amber-700 disabled:opacity-50"
                                >
                                  {cancellingQueueId === m.id ? 'Cancelling...' : 'Cancel Queue'}
                                </button>
                              ) : (
                                <button
                                  type="button"
                                  onClick={() => setGradModalMembers([m])}
                                  className={`px-3 py-1.5 rounded-lg text-xs font-semibold transition ${
                                    m.ready_for_graduation
                                      ? 'bg-emerald-600 hover:bg-emerald-500 text-white'
                                      : 'bg-gray-700 hover:bg-gray-600 text-gray-200'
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
        title={`Return ${ungradTarget?.target_user_name} to New In Town?`}
        description="This re-adds the New In Town role so Welcome Wagon can keep supporting them."
        confirmLabel="Return to New In Town"
        busy={ungradBusy}
        onConfirm={handleConfirmUngraduate}
        onCancel={() => setUngradTarget(null)}
      />
    </PageGuideLayout>
  );
}

export default WelcomeWagon;
