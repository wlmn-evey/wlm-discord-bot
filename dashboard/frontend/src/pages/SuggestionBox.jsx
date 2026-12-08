import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  CheckCircleIcon,
  HandThumbDownIcon,
  HandThumbUpIcon,
  MagnifyingGlassIcon,
  XCircleIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import { formatNumber } from '../utils/format';
import { SUGGESTION_CATEGORIES, categoryLabel } from '../components/suggestions/constants';
import { handleRovingKeyDown } from '../utils/a11y';
import {
  SuggestionDetailModal,
  SuggestionRejectModal,
  SuggestionStatusBadge,
} from '../components/suggestions/SuggestionModals';
import SuggestionSettingsTab from '../components/suggestions/SuggestionSettingsTab';

const PAGE_SIZE = 25;
const PENDING_PAGE_SIZE = 50;

const STATUS_FILTER_OPTIONS = [
  { value: '', label: 'All Statuses' },
  { value: 'pending', label: 'Pending Approval' },
  { value: 'open', label: 'Open' },
  { value: 'under_review', label: 'Under Review' },
  { value: 'planned', label: 'Planned' },
  { value: 'implemented', label: 'Implemented' },
  { value: 'declined', label: 'Declined' },
  { value: 'rejected', label: 'Rejected' },
];

export default function SuggestionBox({ user }) {
  const toast = useToast();
  const { openDossier } = useDossier();
  const { textChannels, forumChannels } = useGuildMetadata();

  const caps = user?.capabilities;
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const isAdmin = Boolean(caps && caps.is_admin);
  const currentUserId = user?.user_id || user?.id;

  const [tab, setTab] = useState(canModerate ? 'pending' : 'all');
  const [settings, setSettings] = useState(null);
  const [counts, setCounts] = useState(null);

  const [pendingItems, setPendingItems] = useState([]);
  const [pendingTotal, setPendingTotal] = useState(0);
  const [pendingOffset, setPendingOffset] = useState(0);
  const [listData, setListData] = useState(null);
  const [statusFilter, setStatusFilter] = useState('');
  const [categoryFilter, setCategoryFilter] = useState('');
  const [sortBy, setSortBy] = useState('top');
  const [searchText, setSearchText] = useState('');
  const [offset, setOffset] = useState(0);

  const [detailItem, setDetailItem] = useState(null);
  const [rejectTarget, setRejectTarget] = useState(null);
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const suggestionTabs = useMemo(
    () => [
      ...(canModerate ? [{ id: 'pending', label: 'Pending Review' }] : []),
      { id: 'all', label: 'All Suggestions' },
      ...(isAdmin ? [{ id: 'settings', label: 'Settings & Panel' }] : []),
    ],
    [canModerate, isAdmin]
  );
  const settingsGuard = useAbortableRequest();
  const pendingGuard = useAbortableRequest();
  const listGuard = useAbortableRequest();
  const detailGuard = useAbortableRequest();

  const loadSettings = useCallback(async () => {
    const { signal, isCurrent } = settingsGuard.begin();
    try {
      const cfg = await apiFetch('/api/suggestions/settings', { signal });
      if (!isCurrent()) return;
      setSettings(cfg);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      throw err;
    }
  }, [settingsGuard]);

  const loadPending = useCallback(async () => {
    if (!canModerate) return;
    const { signal, isCurrent } = pendingGuard.begin();
    try {
      const res = await apiFetch(
        `/api/suggestions?status=pending&sort=oldest&limit=${PENDING_PAGE_SIZE}&offset=${pendingOffset}`,
        { signal }
      );
      if (!isCurrent()) return;
      const total = res.total ?? (res.suggestions || []).length;
      if (pendingOffset > 0 && (total === 0 || pendingOffset >= total)) {
        setPendingOffset(
          total === 0 ? 0 : Math.floor((total - 1) / PENDING_PAGE_SIZE) * PENDING_PAGE_SIZE
        );
        return;
      }
      setPendingItems(res.suggestions || []);
      setPendingTotal(total);
      if (res.counts) setCounts(res.counts);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      throw err;
    }
  }, [canModerate, pendingOffset, pendingGuard]);

  const loadList = useCallback(async () => {
    const { signal, isCurrent } = listGuard.begin();
    const params = new URLSearchParams({
      limit: String(PAGE_SIZE),
      offset: String(offset),
      sort: sortBy,
    });
    if (statusFilter) params.set('status', statusFilter);
    if (categoryFilter) params.set('category', categoryFilter);
    if (searchText.trim()) params.set('q', searchText.trim());
    try {
      const res = await apiFetch(`/api/suggestions?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const total = res.total ?? 0;
      if (offset > 0 && (total === 0 || offset >= total)) {
        setOffset(total === 0 ? 0 : Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE);
        return;
      }
      setListData(res);
      if (res.counts) setCounts(res.counts);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      throw err;
    }
  }, [statusFilter, categoryFilter, sortBy, searchText, offset, listGuard]);

  const refreshAll = useCallback(async () => {
    setRefreshing(true);
    try {
      await Promise.all([loadSettings(), loadPending(), loadList()]);
    } catch (err) {
      if (!isAbortError(err)) {
        toast.error(err.message || 'Failed to load Suggestion Box.');
      }
    } finally {
      setRefreshing(false);
    }
  }, [loadSettings, loadPending, loadList, toast]);

  useEffect(() => {
    loadSettings().catch((err) => {
      if (!isAbortError(err)) toast.error(err.message || 'Failed to load settings.');
    });
  }, [loadSettings, toast]);

  useEffect(() => {
    loadPending().catch((err) => {
      if (!isAbortError(err)) toast.error(err.message || 'Failed to load pending queue.');
    });
  }, [loadPending, toast]);

  useEffect(() => {
    const t = setTimeout(() => {
      loadList().catch((err) => {
        if (!isAbortError(err)) toast.error(err.message || 'Failed to load suggestions.');
      });
    }, 180);
    return () => {
      clearTimeout(t);
      listGuard.abort();
    };
  }, [loadList, toast, listGuard]);

  const openDetail = async (id) => {
    const { signal, isCurrent } = detailGuard.begin();
    try {
      const fresh = await apiFetch(`/api/suggestions/${id}`, { signal });
      if (!isCurrent()) return;
      setDetailItem(fresh);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message || 'Failed to load suggestion details.');
    }
  };

  const handleModerate = async (item, approve, reason = null) => {
    setBusy(true);
    try {
      const updated = await apiFetch(`/api/suggestions/${item.id}/moderate`, {
        method: 'POST',
        body: JSON.stringify({ approve, reason }),
      });
      if (approve && updated?.board_synced === false) {
        toast.warning(
          `Approved Suggestion #${item.id}, but syncing to the Discord board failed. Check the bot connection and board channel.`
        );
      } else {
        toast.success(
          approve
            ? `Approved Suggestion #${item.id} and published to the board.`
            : `Rejected Suggestion #${item.id} and notified author.`
        );
      }
      setRejectTarget(null);
      if (detailItem?.id === item.id) setDetailItem(updated);
      await Promise.all([loadPending(), loadList()]);
    } catch (err) {
      toast.error(err.message || 'Failed to review suggestion.');
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateStatus = async (id, payload) => {
    setBusy(true);
    try {
      const updated = await apiFetch(`/api/suggestions/${id}/status`, {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      if (updated?.board_synced === false) {
        toast.warning(
          `Updated Suggestion #${id}, but syncing to the Discord board failed. Check the bot connection and board channel.`
        );
      } else {
        toast.success(`Updated Suggestion #${id} and synced to Discord.`);
      }
      setDetailItem(updated);
      await Promise.all([loadPending(), loadList()]);
    } catch (err) {
      toast.error(err.message || 'Failed to update suggestion status.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveInternalNote = async (id, internalNote) => {
    setBusy(true);
    try {
      const updated = await apiFetch(`/api/suggestions/${id}/note`, {
        method: 'PUT',
        body: JSON.stringify({ internal_note: internalNote }),
      });
      toast.success('Saved private staff note.');
      setDetailItem(updated);
    } catch (err) {
      toast.error(err.message || 'Failed to save internal note.');
    } finally {
      setBusy(false);
    }
  };

  const handleDelete = async (id) => {
    setBusy(true);
    try {
      await apiFetch(`/api/suggestions/${id}`, { method: 'DELETE' });
      toast.success(`Deleted Suggestion #${id}.`);
      setDetailItem(null);
      await Promise.all([loadPending(), loadList()]);
    } catch (err) {
      toast.error(err.message || 'Failed to delete suggestion.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveSettings = async (payload) => {
    setBusy(true);
    try {
      const saved = await apiFetch('/api/suggestions/settings', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setSettings(saved);
      toast.success('Suggestion Box settings saved.');
    } catch (err) {
      toast.error(err.message || 'Failed to save Suggestion Box settings.');
    } finally {
      setBusy(false);
    }
  };

  const handlePostHubPanel = async (channelId) => {
    setBusy(true);
    try {
      const res = await apiFetch('/api/actions/setup-suggestion-panel', {
        method: 'POST',
        body: JSON.stringify({ channel_id: channelId }),
      });
      toast.success(res.message || 'Posted Suggestion Box panel.');
    } catch (err) {
      toast.error(err.message || 'Failed to post Suggestion Box panel.');
    } finally {
      setBusy(false);
    }
  };

  const totalItems = listData?.total || 0;
  const totalPages = Math.max(1, Math.ceil(totalItems / PAGE_SIZE));
  const currentPage = Math.floor(offset / PAGE_SIZE) + 1;

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'pending',
        label: 'Pending',
        value: formatNumber(counts?.pending ?? 0),
        tone: (counts?.pending ?? 0) > 0 ? 'warning' : 'success',
      },
      {
        id: 'open',
        label: 'Open',
        value: formatNumber(counts?.open ?? 0),
        tone: 'accent',
      },
      {
        id: 'planned',
        label: 'Planned',
        value: formatNumber(counts?.planned ?? 0),
        tone: 'neutral',
      },
      {
        id: 'implemented',
        label: 'Shipped',
        value: formatNumber(counts?.implemented ?? 0),
        tone: 'success',
      },
    ],
    [counts?.pending, counts?.open, counts?.planned, counts?.implemented]
  );

  return (
    <PageGuideLayout
      pageKey="suggestions"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Suggestion Box"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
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
      <div className="space-y-5">
        {/* Dispatch Header + 5-Zone Hairline Telemetry */}
        <div className="wlm-ledger rounded-xl overflow-hidden">
          <section className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card">
            <div className="xl:col-span-4 p-5 sm:p-6 space-y-1.5">
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                Suggestion Box
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Review community ideas, track votes, update public status badges, and manage your Discord Suggestion Box.
              </p>
            </div>

            <div className="xl:col-span-8 grid grid-cols-2 sm:grid-cols-5 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              {[
                { label: 'Pending Review', value: counts?.pending ?? 0, accent: 'text-ochre-ink', filter: 'pending' },
                { label: 'Open', value: counts?.open ?? 0, accent: 'text-sky-ink', filter: 'open' },
                { label: 'Under Review', value: counts?.under_review ?? 0, accent: 'text-ochre-ink', filter: 'under_review' },
                { label: 'Planned', value: counts?.planned ?? 0, accent: 'text-accent-ink', filter: 'planned' },
                { label: 'Implemented', value: counts?.implemented ?? 0, accent: 'text-sage-ink', filter: 'implemented' },
              ].map((kpi) => {
                const active =
                  (kpi.filter === 'pending' && tab === 'pending') ||
                  (tab === 'all' && statusFilter === kpi.filter);
                return (
                  <button
                    key={kpi.label}
                    type="button"
                    onClick={() => {
                      if (kpi.filter === 'pending' && canModerate) {
                        setTab('pending');
                      } else {
                        setTab('all');
                        setStatusFilter(kpi.filter);
                        setOffset(0);
                      }
                    }}
                    className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                      active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                    }`}
                  >
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      {kpi.label}
                    </span>
                    <span className={`font-mono text-2xl font-bold tabular-nums ${kpi.accent}`}>
                      {formatNumber(kpi.value)}
                    </span>
                  </button>
                );
              })}
            </div>
          </section>

          {settings && (!settings.enabled || !settings.board_channel_id) && (
            <div className="bg-ochre-bg px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-xs text-ochre-ink">
              <p>
                {!settings.enabled ? (
                  <>
                    <strong>Suggestion Box is paused:</strong> Enable it and pick a public board
                    channel in <em>Settings &amp; Panel</em> when you are ready for member
                    submissions.
                  </>
                ) : (
                  <>
                    <strong>Board channel not set:</strong> Pick a public Text or Forum board
                    channel (or let the bot create one) in <em>Settings &amp; Panel</em> so
                    approved ideas appear in Discord with voting buttons.
                  </>
                )}
              </p>
              {isAdmin && (
                <button
                  type="button"
                  onClick={() => setTab('settings')}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-ochre-border"
                >
                  Configure Now →
                </button>
              )}
            </div>
          )}
        </div>

        {/* Hairline Tab Bar */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Suggestion Box views"
        >
          {suggestionTabs.map((t, idx) => {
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
                    suggestionTabs,
                    idx,
                    (next) => setTab(next.id),
                    tabRefs
                  )
                }
                onClick={() => setTab(t.id)}
                className={`px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors inline-flex items-center gap-2 ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                {t.id === 'pending' && (
                  <>
                    <span>Pending Review</span>
                    {(counts?.pending ?? 0) > 0 && (
                      <span className="font-mono px-1.5 py-0.5 text-[11px] rounded bg-ochre-bg text-ochre-ink border border-ochre-border tabular-nums">
                        {formatNumber(counts.pending)}
                      </span>
                    )}
                  </>
                )}
                {t.id === 'all' && (
                  <>
                    <span>All Suggestions</span>
                    <span className="font-mono px-1.5 py-0.5 text-[11px] rounded bg-inset text-ink-muted tabular-nums">
                      {formatNumber(counts?.total ?? 0)}
                    </span>
                  </>
                )}
                {t.id === 'settings' && 'Settings & Panel'}
              </button>
            );
          })}
        </div>

        {/* Pending Queue Tab */}
        {tab === 'pending' && canModerate && (
          <div
            id={`${tabPrefix}-panel-pending`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-pending`}
            className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
          >
            {pendingItems.length === 0 ? (
              <div className="bg-card p-8 text-center">
                <p className="text-sm text-ink font-semibold">No suggestions awaiting approval!</p>
                <p className="text-xs text-ink-muted mt-1">
                  New member submissions will appear here (and in your configured staff alert channel).
                </p>
              </div>
            ) : (
              pendingItems.map((item) => {
                const isSelf =
                  currentUserId &&
                  String(currentUserId) !== '0' &&
                  String(item.author_id) === String(currentUserId);
                return (
                  <div
                    key={item.id}
                    className="bg-card px-5 py-4 space-y-3 hover:bg-hover/50 transition-colors"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-3">
                      <div className="space-y-1 min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-xs font-mono text-ink-muted tabular-nums">
                            #{item.id}
                          </span>
                          <SuggestionStatusBadge status={item.status} />
                          <span className="text-xs px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary">
                            {categoryLabel(item.category)}
                          </span>
                          <span className="text-xs text-ink-muted">
                            {item.show_author_name ? 'Public name shown' : 'Anonymous publicly'}
                          </span>
                        </div>
                        <h3 className="text-base font-semibold text-ink">{item.title}</h3>
                        <p className="text-xs text-ink-muted">
                          Submitted by{' '}
                          {canModerate ? (
                            <button
                              type="button"
                              onClick={() => openDossier(item.author_id, item.author_name)}
                              className="text-accent-ink hover:underline font-semibold"
                            >
                              {item.author_name}
                            </button>
                          ) : (
                            <span className="text-ink font-medium">{item.author_name}</span>
                          )}{' '}
                          · <TimeDisplay value={item.created_at} />
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          onClick={() => openDetail(item.id)}
                          className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                        >
                          Inspect
                        </button>
                        {!isSelf && (
                          <>
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => handleModerate(item, true)}
                              className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent disabled:opacity-50"
                            >
                              <CheckCircleIcon className="h-4 w-4" aria-hidden="true" /> Approve
                            </button>
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => setRejectTarget(item)}
                              className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent disabled:opacity-50"
                            >
                              <XCircleIcon className="h-4 w-4" aria-hidden="true" /> Reject
                            </button>
                          </>
                        )}
                      </div>
                    </div>
                    <p className="text-sm text-ink-secondary whitespace-pre-wrap line-clamp-4">
                      {item.body}
                    </p>
                  </div>
                );
              })
            )}
            {(pendingOffset > 0 || pendingTotal > PENDING_PAGE_SIZE) && (
              <div className="bg-inset/35 px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
                <span className="font-mono tabular-nums">
                  Page {Math.floor(pendingOffset / PENDING_PAGE_SIZE) + 1} of{' '}
                  {Math.max(1, Math.ceil(pendingTotal / PENDING_PAGE_SIZE))} ({formatNumber(pendingTotal)} pending)
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={pendingOffset === 0}
                    onClick={() => setPendingOffset(Math.max(0, pendingOffset - PENDING_PAGE_SIZE))}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={pendingOffset + PENDING_PAGE_SIZE >= pendingTotal}
                    onClick={() => setPendingOffset(pendingOffset + PENDING_PAGE_SIZE)}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* All Suggestions Tab */}
        {tab === 'all' && (
          <div
            id={`${tabPrefix}-panel-all`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-all`}
            className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
          >
            {/* Filters */}
            <div className="flex flex-wrap items-center gap-3 bg-inset/40 px-4 sm:px-5 py-3.5">
              <div className="relative flex-1 min-w-[200px]">
                <MagnifyingGlassIcon
                  className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2"
                  aria-hidden="true"
                />
                <input
                  type="text"
                  aria-label="Search suggestions"
                  value={searchText}
                  onChange={(e) => {
                    setSearchText(e.target.value);
                    setOffset(0);
                  }}
                  placeholder="Search title, body, or #ID..."
                  className="w-full rounded-lg bg-card border border-line pl-9 pr-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <select
                aria-label="Filter suggestions by status"
                value={statusFilter}
                onChange={(e) => {
                  setStatusFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
              >
                {STATUS_FILTER_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>

              <select
                aria-label="Filter suggestions by category"
                value={categoryFilter}
                onChange={(e) => {
                  setCategoryFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
              >
                <option value="">All Categories</option>
                {SUGGESTION_CATEGORIES.map((c) => (
                  <option key={c.value} value={c.value}>
                    {c.label}
                  </option>
                ))}
              </select>

              <select
                aria-label="Sort suggestions"
                value={sortBy}
                onChange={(e) => {
                  setSortBy(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
              >
                <option value="top">Top Voted</option>
                <option value="newest">Newest First</option>
                <option value="oldest">Oldest First</option>
              </select>
            </div>

            {/* Table / List */}
            {!listData ? (
              <p className="bg-card text-sm text-ink-muted p-6">Loading suggestions...</p>
            ) : (listData.suggestions || []).length === 0 ? (
              <div className="bg-card p-8 text-center">
                <p className="text-sm text-ink-muted">No suggestions match your filters.</p>
              </div>
            ) : (
              <div className="divide-y divide-line bg-card">
                {listData.suggestions.map((item) => (
                  <div
                    key={item.id}
                    className="px-4 sm:px-5 py-4 hover:bg-hover/60 flex flex-col sm:flex-row sm:items-center justify-between gap-4 transition-colors"
                  >
                    <div className="min-w-0 space-y-1 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-xs font-mono text-ink-muted tabular-nums">
                          #{item.id}
                        </span>
                        <SuggestionStatusBadge status={item.status} />
                        <span className="text-xs px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary">
                          {categoryLabel(item.category)}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => openDetail(item.id)}
                        className="text-left text-base font-semibold text-ink hover:text-accent-ink transition-colors block truncate max-w-full"
                      >
                        {item.title}
                      </button>
                      <p className="text-xs text-ink-secondary line-clamp-2">{item.body}</p>
                      <div className="flex flex-wrap items-center gap-3 text-xs text-ink-muted pt-1">
                        <span>
                          By{' '}
                          {canModerate ? (
                            <button
                              type="button"
                              onClick={() => openDossier(item.author_id, item.author_name)}
                              className="text-accent-ink hover:underline font-semibold"
                            >
                              {item.author_name}
                            </button>
                          ) : (
                            <span className="text-ink font-medium">{item.author_name}</span>
                          )}
                          {!item.show_author_name && ' (anon publicly)'}
                        </span>
                        <span>·</span>
                        <TimeDisplay value={item.created_at} />
                      </div>
                    </div>

                    <div className="flex items-center gap-3 shrink-0">
                      <div className="flex items-center gap-3 font-mono text-xs bg-inset border border-line rounded-lg px-3 py-1.5 tabular-nums">
                        <span className="inline-flex items-center gap-1 text-sage-ink font-semibold">
                          <HandThumbUpIcon className="h-3.5 w-3.5" aria-hidden="true" />{' '}
                          {item.upvotes}
                        </span>
                        <span className="inline-flex items-center gap-1 text-clay-ink font-semibold">
                          <HandThumbDownIcon className="h-3.5 w-3.5" aria-hidden="true" />{' '}
                          {item.downvotes}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => openDetail(item.id)}
                        className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                      >
                        {canModerate ? 'Manage' : 'View'}
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}

            {totalPages > 1 && (
              <div className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
                <span className="font-mono tabular-nums">
                  Page {currentPage} of {totalPages} ({formatNumber(totalItems)} total)
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={offset === 0}
                    onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={offset + PAGE_SIZE >= totalItems}
                    onClick={() => setOffset(offset + PAGE_SIZE)}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* Settings Tab */}
        {tab === 'settings' && isAdmin && (
          <div
            id={`${tabPrefix}-panel-settings`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-settings`}
          >
            <SuggestionSettingsTab
              settings={settings}
              textChannels={textChannels}
              forumChannels={forumChannels}
              busy={busy}
              onSaveSettings={handleSaveSettings}
              onPostHubPanel={handlePostHubPanel}
            />
          </div>
        )}
      </div>

      <SuggestionDetailModal
        suggestion={detailItem}
        canModerate={canModerate}
        currentUserId={currentUserId}
        busy={busy}
        onClose={() => setDetailItem(null)}
        onOpenDossier={(uid) => openDossier(uid)}
        onApprove={(item) => handleModerate(item, true)}
        onOpenReject={(item) => setRejectTarget(item)}
        onUpdateStatus={handleUpdateStatus}
        onSaveInternalNote={handleSaveInternalNote}
        onDelete={handleDelete}
      />

      <SuggestionRejectModal
        suggestion={rejectTarget}
        busy={busy}
        onCancel={() => setRejectTarget(null)}
        onSubmit={(reason) => handleModerate(rejectTarget, false, reason)}
      />
    </PageGuideLayout>
  );
}
