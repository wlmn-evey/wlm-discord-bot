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
import TimeDisplay from '../components/TimeDisplay';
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

  return (
    <PageGuideLayout
      pageKey="suggestions"
      title="Suggestion Box"
      subtitle="Review community ideas, track votes, update public status badges, and manage your Discord Suggestion Box."
      actions={
        <button
          type="button"
          disabled={refreshing}
          onClick={refreshAll}
          className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-50"
        >
          <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
          Refresh
        </button>
      }
    >
      <div className="space-y-6">
        {/* KPI Strip */}
        <div className="grid grid-cols-2 sm:grid-cols-5 gap-3">
          {[
            { label: 'Pending Review', value: counts?.pending ?? 0, accent: 'text-amber-300', filter: 'pending' },
            { label: 'Open', value: counts?.open ?? 0, accent: 'text-sky-300', filter: 'open' },
            { label: 'Under Review', value: counts?.under_review ?? 0, accent: 'text-yellow-300', filter: 'under_review' },
            { label: 'Planned', value: counts?.planned ?? 0, accent: 'text-indigo-300', filter: 'planned' },
            { label: 'Implemented', value: counts?.implemented ?? 0, accent: 'text-emerald-300', filter: 'implemented' },
          ].map((kpi) => (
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
              className="text-left rounded-xl bg-gray-800/70 hover:bg-gray-800 border border-gray-700/80 p-4 transition"
            >
              <p className="text-xs text-gray-400">{kpi.label}</p>
              <p className={`text-2xl font-bold mt-1 ${kpi.accent}`}>{kpi.value}</p>
            </button>
          ))}
        </div>

        {/* Tab Bar */}
        <div
          className="flex flex-wrap gap-2 border-b border-gray-800 pb-3"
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
                className={`px-4 py-2 rounded-lg text-sm font-medium transition inline-flex items-center gap-2 ${
                  selected
                    ? 'bg-indigo-600 text-white'
                    : 'bg-gray-800 text-gray-300 hover:bg-gray-700'
                }`}
              >
                {t.id === 'pending' && (
                  <>
                    Pending Review
                    {(counts?.pending ?? 0) > 0 && (
                      <span className="px-2 py-0.5 text-xs rounded-full bg-amber-500/25 text-amber-200 border border-amber-400/40">
                        {counts.pending}
                      </span>
                    )}
                  </>
                )}
                {t.id === 'all' && `All Suggestions (${counts?.total ?? 0})`}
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
            className="space-y-3"
          >
            {pendingItems.length === 0 ? (
              <div className="rounded-xl bg-gray-800/50 border border-gray-700/80 p-8 text-center">
                <p className="text-sm text-gray-300 font-medium">No suggestions awaiting approval!</p>
                <p className="text-xs text-gray-400 mt-1">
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
                    className="rounded-xl bg-gray-800/60 border border-amber-500/30 p-5 space-y-3"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-3">
                      <div className="space-y-1 min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-xs font-mono text-gray-400">#{item.id}</span>
                          <SuggestionStatusBadge status={item.status} />
                          <span className="text-xs px-2 py-0.5 rounded-full bg-gray-900 border border-gray-700 text-gray-300">
                            {categoryLabel(item.category)}
                          </span>
                          <span className="text-xs text-gray-400">
                            {item.show_author_name ? 'Public name shown' : 'Anonymous publicly'}
                          </span>
                        </div>
                        <h3 className="text-base font-semibold text-white">{item.title}</h3>
                        <p className="text-xs text-gray-400">
                          Submitted by{' '}
                          {canModerate ? (
                            <button
                              type="button"
                              onClick={() => openDossier(item.author_id, item.author_name)}
                              className="text-indigo-300 hover:underline font-medium"
                            >
                              {item.author_name}
                            </button>
                          ) : (
                            <span className="text-gray-200 font-medium">{item.author_name}</span>
                          )}{' '}
                          · <TimeDisplay value={item.created_at} />
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          onClick={() => openDetail(item.id)}
                          className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-100"
                        >
                          Inspect
                        </button>
                        {!isSelf && (
                          <>
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => handleModerate(item, true)}
                              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
                            >
                              <CheckCircleIcon className="h-4 w-4" /> Approve
                            </button>
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => setRejectTarget(item)}
                              className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-50"
                            >
                              <XCircleIcon className="h-4 w-4" /> Reject
                            </button>
                          </>
                        )}
                      </div>
                    </div>
                    <p className="text-sm text-gray-200 whitespace-pre-wrap line-clamp-4">
                      {item.body}
                    </p>
                  </div>
                );
              })
            )}
            {(pendingOffset > 0 || pendingTotal > PENDING_PAGE_SIZE) && (
              <div className="flex items-center justify-between pt-2">
                <span className="text-xs text-gray-400">
                  Page {Math.floor(pendingOffset / PENDING_PAGE_SIZE) + 1} of{' '}
                  {Math.max(1, Math.ceil(pendingTotal / PENDING_PAGE_SIZE))} ({pendingTotal} pending)
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={pendingOffset === 0}
                    onClick={() => setPendingOffset(Math.max(0, pendingOffset - PENDING_PAGE_SIZE))}
                    className="px-3 py-1.5 rounded-lg text-xs bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={pendingOffset + PENDING_PAGE_SIZE >= pendingTotal}
                    onClick={() => setPendingOffset(pendingOffset + PENDING_PAGE_SIZE)}
                    className="px-3 py-1.5 rounded-lg text-xs bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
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
            className="space-y-4"
          >
            {/* Filters */}
            <div className="flex flex-wrap items-center gap-3 bg-gray-800/50 border border-gray-700/80 rounded-xl p-4">
              <div className="relative flex-1 min-w-[200px]">
                <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2" aria-hidden="true" />
                <input
                  type="text"
                  aria-label="Search suggestions"
                  value={searchText}
                  onChange={(e) => {
                    setSearchText(e.target.value);
                    setOffset(0);
                  }}
                  placeholder="Search title, body, or #ID…"
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 pl-9 pr-3 py-2 text-sm text-white placeholder-gray-500 focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <select
                aria-label="Filter suggestions by status"
                value={statusFilter}
                onChange={(e) => {
                  setStatusFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
              >
                <option value="top">Top Voted</option>
                <option value="newest">Newest First</option>
                <option value="oldest">Oldest First</option>
              </select>
            </div>

            {/* Table / List */}
            {!listData ? (
              <p className="text-sm text-gray-400 py-6">Loading suggestions…</p>
            ) : (listData.suggestions || []).length === 0 ? (
              <div className="rounded-xl bg-gray-800/50 border border-gray-700/80 p-8 text-center">
                <p className="text-sm text-gray-300">No suggestions match your filters.</p>
              </div>
            ) : (
              <div className="space-y-3">
                {listData.suggestions.map((item) => (
                  <div
                    key={item.id}
                    className="rounded-xl bg-gray-800/60 hover:bg-gray-800 border border-gray-700/80 p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-4 transition"
                  >
                    <div className="min-w-0 space-y-1 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-xs font-mono text-gray-400">#{item.id}</span>
                        <SuggestionStatusBadge status={item.status} />
                        <span className="text-xs px-2 py-0.5 rounded-full bg-gray-900 border border-gray-700 text-gray-300">
                          {categoryLabel(item.category)}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => openDetail(item.id)}
                        className="text-left text-base font-semibold text-white hover:text-indigo-300 transition block truncate max-w-full"
                      >
                        {item.title}
                      </button>
                      <p className="text-xs text-gray-400 line-clamp-2">{item.body}</p>
                      <div className="flex flex-wrap items-center gap-3 text-xs text-gray-400 pt-1">
                        <span>
                          By{' '}
                          {canModerate ? (
                            <button
                              type="button"
                              onClick={() => openDossier(item.author_id, item.author_name)}
                              className="text-indigo-300 hover:underline font-medium"
                            >
                              {item.author_name}
                            </button>
                          ) : (
                            <span className="text-gray-200 font-medium">{item.author_name}</span>
                          )}
                          {!item.show_author_name && ' (anon publicly)'}
                        </span>
                        <span>·</span>
                        <TimeDisplay value={item.created_at} />
                      </div>
                    </div>

                    <div className="flex items-center gap-4 shrink-0">
                      <div className="flex items-center gap-3 text-xs bg-gray-900/70 border border-gray-700 rounded-lg px-3 py-2">
                        <span className="inline-flex items-center gap-1 text-emerald-300 font-semibold">
                          <HandThumbUpIcon className="h-3.5 w-3.5" /> {item.upvotes}
                        </span>
                        <span className="inline-flex items-center gap-1 text-rose-300 font-semibold">
                          <HandThumbDownIcon className="h-3.5 w-3.5" /> {item.downvotes}
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => openDetail(item.id)}
                        className="px-3 py-2 rounded-lg text-xs font-medium bg-indigo-600/20 hover:bg-indigo-600/35 text-indigo-200 border border-indigo-500/40"
                      >
                        {canModerate ? 'Manage' : 'View'}
                      </button>
                    </div>
                  </div>
                ))}

                {totalPages > 1 && (
                  <div className="flex items-center justify-between pt-2">
                    <span className="text-xs text-gray-400">
                      Page {currentPage} of {totalPages} ({totalItems} total)
                    </span>
                    <div className="flex gap-2">
                      <button
                        type="button"
                        disabled={offset === 0}
                        onClick={() => setOffset(Math.max(0, offset - PAGE_SIZE))}
                        className="px-3 py-1.5 rounded-lg text-xs bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
                      >
                        Previous
                      </button>
                      <button
                        type="button"
                        disabled={offset + PAGE_SIZE >= totalItems}
                        onClick={() => setOffset(offset + PAGE_SIZE)}
                        className="px-3 py-1.5 rounded-lg text-xs bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
                      >
                        Next
                      </button>
                    </div>
                  </div>
                )}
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
