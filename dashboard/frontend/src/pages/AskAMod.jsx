import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  ChatBubbleLeftEllipsisIcon,
  HandRaisedIcon,
  MagnifyingGlassIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import { safeHttpsUrl } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import { ASK_MOD_TOPICS, topicLabel } from '../components/askmod/constants';
import {
  AskModCloseModal,
  AskModDetailModal,
  AskModStatusBadge,
} from '../components/askmod/AskModModals';
import AskModSettingsTab from '../components/askmod/AskModSettingsTab';

const PAGE_SIZE = 25;

export default function AskAMod({ user }) {
  const toast = useToast();
  const { openDossier } = useDossier();
  const { textChannels, roles } = useGuildMetadata();

  const caps = user?.capabilities;
  const isAdmin = Boolean(caps && caps.is_admin);
  const currentUserId = user?.user_id || user?.id;

  const [tab, setTab] = useState('active');
  const [settings, setSettings] = useState(null);
  const [counts, setCounts] = useState(null);
  const [listData, setListData] = useState(null);

  const [activeSubfilter, setActiveSubfilter] = useState('active'); // active | awaiting_staff | open | claimed | mine
  const [topicFilter, setTopicFilter] = useState('');
  const [searchText, setSearchText] = useState('');
  const [offset, setOffset] = useState(0);

  const [detailData, setDetailData] = useState(null);
  const [closeTarget, setCloseTarget] = useState(null);
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const askModTabs = useMemo(
    () => [
      { id: 'active', label: 'Active Threads' },
      { id: 'archive', label: 'Archive' },
      ...(isAdmin ? [{ id: 'settings', label: 'Settings & Panel' }] : []),
    ],
    [isAdmin]
  );
  const settingsGuard = useAbortableRequest();
  const inquiriesGuard = useAbortableRequest();
  const detailGuard = useAbortableRequest();

  const loadSettings = useCallback(async () => {
    const { signal, isCurrent } = settingsGuard.begin();
    try {
      const cfg = await apiFetch('/api/ask-mod/settings', { signal });
      if (!isCurrent()) return;
      setSettings(cfg);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      throw err;
    }
  }, [settingsGuard]);

  const loadInquiries = useCallback(async () => {
    if (tab === 'settings') return;
    const { signal, isCurrent } = inquiriesGuard.begin();
    const params = new URLSearchParams({
      limit: String(PAGE_SIZE),
      offset: String(offset),
    });

    if (tab === 'archive') {
      params.set('status', 'closed_all');
    } else if (activeSubfilter === 'mine' && currentUserId && String(currentUserId) !== '0') {
      params.set('status', 'claimed');
      params.set('claimed_by', String(currentUserId));
    } else {
      params.set('status', activeSubfilter);
    }

    if (topicFilter) params.set('topic', topicFilter);
    if (searchText.trim()) params.set('q', searchText.trim());

    try {
      const res = await apiFetch(`/api/ask-mod/inquiries?${params.toString()}`, { signal });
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
  }, [tab, activeSubfilter, topicFilter, searchText, offset, currentUserId, inquiriesGuard]);

  const refreshAll = useCallback(async () => {
    setRefreshing(true);
    try {
      await Promise.all([loadSettings(), loadInquiries()]);
    } catch (err) {
      if (!isAbortError(err)) {
        toast.error(err.message || 'Failed to load Ask a Mod inquiries.');
      }
    } finally {
      setRefreshing(false);
    }
  }, [loadSettings, loadInquiries, toast]);

  useEffect(() => {
    loadSettings().catch((err) => {
      if (!isAbortError(err)) toast.error(err.message || 'Failed to load Ask a Mod settings.');
    });
  }, [loadSettings, toast]);

  useEffect(() => {
    const t = setTimeout(() => {
      loadInquiries().catch((err) => {
        if (!isAbortError(err)) toast.error(err.message || 'Failed to load Ask a Mod threads.');
      });
    }, 180);
    return () => {
      clearTimeout(t);
      inquiriesGuard.abort();
    };
  }, [loadInquiries, toast, inquiriesGuard]);

  const openDetail = async (id) => {
    const { signal, isCurrent } = detailGuard.begin();
    try {
      const res = await apiFetch(`/api/ask-mod/inquiries/${id}`, { signal });
      if (!isCurrent()) return;
      setDetailData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message || 'Failed to load inquiry thread.');
    }
  };

  const handleClaimToggle = async (id, claim) => {
    setBusy(true);
    try {
      await apiFetch(`/api/ask-mod/inquiries/${id}/claim`, {
        method: 'POST',
        body: JSON.stringify({ claim }),
      });
      toast.success(claim ? `Claimed Ask a Mod #${id}.` : `Unclaimed Ask a Mod #${id}.`);
      await loadInquiries();
      if (detailData?.inquiry?.id === id) {
        await openDetail(id);
      }
    } catch (err) {
      toast.error(err.message || 'Failed to update claim.');
    } finally {
      setBusy(false);
    }
  };

  const handleReply = async (id, content) => {
    setBusy(true);
    try {
      await apiFetch(`/api/ask-mod/inquiries/${id}/reply`, {
        method: 'POST',
        body: JSON.stringify({ content }),
      });
      toast.success('Reply posted into the private Discord thread.');
      await Promise.all([loadInquiries(), openDetail(id)]);
      return true;
    } catch (err) {
      toast.error(err.message || 'Failed to post reply.');
      return false;
    } finally {
      setBusy(false);
    }
  };

  const handleClose = async (id, resolved, summary) => {
    setBusy(true);
    try {
      await apiFetch(`/api/ask-mod/inquiries/${id}/close`, {
        method: 'POST',
        body: JSON.stringify({ resolved, summary }),
      });
      toast.success(
        resolved
          ? `Marked Ask a Mod #${id} resolved and archived the thread.`
          : `Closed Ask a Mod #${id} and archived the thread.`
      );
      setCloseTarget(null);
      await loadInquiries();
      if (detailData?.inquiry?.id === id) {
        await openDetail(id);
      }
    } catch (err) {
      toast.error(err.message || 'Failed to close inquiry.');
    } finally {
      setBusy(false);
    }
  };

  const handleReopen = async (id) => {
    setBusy(true);
    try {
      await apiFetch(`/api/ask-mod/inquiries/${id}/reopen`, { method: 'POST' });
      toast.success(`Reopened Ask a Mod #${id} in Discord.`);
      await loadInquiries();
      if (detailData?.inquiry?.id === id) {
        await openDetail(id);
      }
    } catch (err) {
      toast.error(err.message || 'Failed to reopen inquiry.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveInternalNote = async (id, internalNote) => {
    setBusy(true);
    try {
      await apiFetch(`/api/ask-mod/inquiries/${id}/note`, {
        method: 'PUT',
        body: JSON.stringify({ internal_note: internalNote }),
      });
      toast.success('Saved private staff note.');
      await openDetail(id);
    } catch (err) {
      toast.error(err.message || 'Failed to save staff note.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveSettings = async (payload) => {
    setBusy(true);
    try {
      const saved = await apiFetch('/api/ask-mod/settings', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setSettings(saved);
      toast.success('Ask a Mod settings saved.');
    } catch (err) {
      toast.error(err.message || 'Failed to save Ask a Mod settings.');
    } finally {
      setBusy(false);
    }
  };

  const handlePostHubPanel = async (channelId) => {
    setBusy(true);
    try {
      const res = await apiFetch('/api/actions/setup-ask-mod-panel', {
        method: 'POST',
        body: JSON.stringify({ channel_id: channelId }),
      });
      toast.success(res.message || 'Posted Ask a Mod panel.');
    } catch (err) {
      toast.error(err.message || 'Failed to post Ask a Mod panel.');
    } finally {
      setBusy(false);
    }
  };

  const totalItems = listData?.total || 0;
  const totalPages = Math.max(1, Math.ceil(totalItems / PAGE_SIZE));
  const currentPage = Math.floor(offset / PAGE_SIZE) + 1;

  return (
    <PageGuideLayout
      pageKey="ask-a-mod"
      title="Ask a Mod"
      subtitle="Track private member-to-moderator threads, reply from the dashboard, coordinate claims, and keep transcripts archived."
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
        {/* Missing Host Channel Setup Banner */}
        {settings && !settings.parent_channel_id && (
          <div className="rounded-xl bg-amber-950/40 border border-amber-500/50 p-4 flex flex-wrap items-center justify-between gap-3">
            <p className="text-sm text-amber-200">
              <strong>Setup needed:</strong> Choose a <strong>Private Thread Host Channel</strong> in{' '}
              <em>Settings &amp; Panel</em> before members can open Ask a Mod threads.
            </p>
            {isAdmin && (
              <button
                type="button"
                onClick={() => setTab('settings')}
                className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-amber-500/20 hover:bg-amber-500/30 text-amber-100 border border-amber-400/40"
              >
                Configure Now →
              </button>
            )}
          </div>
        )}

        {/* KPI Strip */}
        <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
          <button
            type="button"
            onClick={() => {
              setTab('active');
              setActiveSubfilter('active');
              setOffset(0);
            }}
            className="text-left rounded-xl bg-gray-800/70 hover:bg-gray-800 border border-gray-700/80 p-4 transition"
          >
            <p className="text-xs text-gray-400">Active Threads</p>
            <p className="text-2xl font-bold mt-1 text-sky-300">{counts?.active ?? 0}</p>
          </button>
          <button
            type="button"
            onClick={() => {
              setTab('active');
              setActiveSubfilter('awaiting_staff');
              setOffset(0);
            }}
            className="text-left rounded-xl bg-gray-800/70 hover:bg-gray-800 border border-gray-700/80 p-4 transition"
          >
            <p className="text-xs text-gray-400">Awaiting Staff Reply</p>
            <p className="text-2xl font-bold mt-1 text-amber-300">{counts?.awaiting_staff ?? 0}</p>
          </button>
          <button
            type="button"
            onClick={() => {
              setTab('active');
              setActiveSubfilter('open');
              setOffset(0);
            }}
            className="text-left rounded-xl bg-gray-800/70 hover:bg-gray-800 border border-gray-700/80 p-4 transition"
          >
            <p className="text-xs text-gray-400">Unclaimed (Open)</p>
            <p className="text-2xl font-bold mt-1 text-indigo-300">{counts?.open ?? 0}</p>
          </button>
          <button
            type="button"
            onClick={() => {
              setTab('archive');
              setOffset(0);
            }}
            className="text-left rounded-xl bg-gray-800/70 hover:bg-gray-800 border border-gray-700/80 p-4 transition"
          >
            <p className="text-xs text-gray-400">Resolved &amp; Closed</p>
            <p className="text-2xl font-bold mt-1 text-emerald-300">
              {(counts?.resolved ?? 0) + (counts?.closed ?? 0)}
            </p>
          </button>
        </div>

        {/* Tab Bar */}
        <div
          className="flex flex-wrap gap-2 border-b border-gray-800 pb-3"
          role="tablist"
          aria-label="Ask a Mod views"
        >
          {askModTabs.map((t, idx) => {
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
                    askModTabs,
                    idx,
                    (next) => {
                      setTab(next.id);
                      if (next.id !== 'settings') setOffset(0);
                    },
                    tabRefs
                  )
                }
                onClick={() => {
                  setTab(t.id);
                  if (t.id !== 'settings') setOffset(0);
                }}
                className={`px-4 py-2 rounded-lg text-sm font-medium transition inline-flex items-center gap-2 ${
                  selected
                    ? 'bg-indigo-600 text-white'
                    : 'bg-gray-800 text-gray-300 hover:bg-gray-700'
                }`}
              >
                {t.id === 'active' && (
                  <>
                    Active Threads
                    {(counts?.active ?? 0) > 0 && (
                      <span className="px-2 py-0.5 text-xs rounded-full bg-sky-500/25 text-sky-200 border border-sky-400/40">
                        {counts.active}
                      </span>
                    )}
                  </>
                )}
                {t.id === 'archive' &&
                  `Archive (${(counts?.resolved ?? 0) + (counts?.closed ?? 0)})`}
                {t.id === 'settings' && 'Settings & Panel'}
              </button>
            );
          })}
        </div>

        {/* Active / Archive List */}
        {tab !== 'settings' && (
          <div
            id={`${tabPrefix}-panel-${tab}`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-${tab}`}
            className="space-y-4"
          >
            <div className="flex flex-wrap items-center gap-3 bg-gray-800/50 border border-gray-700/80 rounded-xl p-4">
              {tab === 'active' && (
                <div className="flex flex-wrap gap-1.5">
                  {[
                    { key: 'active', label: 'All Active' },
                    { key: 'awaiting_staff', label: 'Awaiting Staff' },
                    { key: 'open', label: 'Unclaimed' },
                    { key: 'claimed', label: 'Claimed' },
                    ...(currentUserId && String(currentUserId) !== '0'
                      ? [{ key: 'mine', label: 'Claimed by Me' }]
                      : []),
                  ].map((chip) => (
                    <button
                      key={chip.key}
                      type="button"
                      onClick={() => {
                        setActiveSubfilter(chip.key);
                        setOffset(0);
                      }}
                      className={`px-3 py-1.5 rounded-lg text-xs font-medium transition ${
                        activeSubfilter === chip.key
                          ? 'bg-indigo-600 text-white'
                          : 'bg-gray-900 text-gray-300 hover:bg-gray-700 border border-gray-700'
                      }`}
                    >
                      {chip.label}
                    </button>
                  ))}
                </div>
              )}

              <div className="relative flex-1 min-w-[200px]">
                <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2" aria-hidden="true" />
                <input
                  type="text"
                  aria-label="Search Ask a Mod threads"
                  value={searchText}
                  onChange={(e) => {
                    setSearchText(e.target.value);
                    setOffset(0);
                  }}
                  placeholder="Search subject, question, or #ID…"
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 pl-9 pr-3 py-2 text-sm text-white placeholder-gray-500"
                />
              </div>

              <select
                aria-label="Filter by topic"
                value={topicFilter}
                onChange={(e) => {
                  setTopicFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
              >
                <option value="">All Topics</option>
                {ASK_MOD_TOPICS.map((t) => (
                  <option key={t.value} value={t.value}>
                    {t.label}
                  </option>
                ))}
              </select>
            </div>

            {!listData ? (
              <p className="text-sm text-gray-400 py-6">Loading Ask a Mod threads…</p>
            ) : (listData.inquiries || []).length === 0 ? (
              <div className="rounded-xl bg-gray-800/50 border border-gray-700/80 p-8 text-center">
                <p className="text-sm text-gray-300 font-medium">
                  {tab === 'active'
                    ? 'All caught up — no active Ask a Mod threads match this view!'
                    : 'No archived Ask a Mod threads match your filters.'}
                </p>
              </div>
            ) : (
              <div className="space-y-3">
                {listData.inquiries.map((item) => {
                  const isActive = item.status === 'open' || item.status === 'claimed';
                  const claimedByMe =
                    currentUserId &&
                    item.claimed_by &&
                    String(item.claimed_by) === String(currentUserId);
                  return (
                    <div
                      key={item.id}
                      className={`rounded-xl bg-gray-800/60 hover:bg-gray-800 border p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-4 transition ${
                        item.awaiting_staff
                          ? 'border-amber-500/45'
                          : 'border-gray-700/80'
                      }`}
                    >
                      <div className="min-w-0 space-y-1 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-xs font-mono text-gray-400">#{item.id}</span>
                          <AskModStatusBadge status={item.status} />
                          <span className="text-xs px-2 py-0.5 rounded-full bg-gray-900 border border-gray-700 text-gray-300">
                            {topicLabel(item.topic)}
                          </span>
                          {item.awaiting_staff && (
                            <span className="text-xs px-2 py-0.5 rounded-full bg-amber-500/20 text-amber-200 border border-amber-500/40 font-medium">
                              Needs Reply
                            </span>
                          )}
                        </div>

                        <button
                          type="button"
                          onClick={() => openDetail(item.id)}
                          className="text-left text-base font-semibold text-white hover:text-indigo-300 transition block truncate max-w-full"
                        >
                          {item.subject}
                        </button>
                        <p className="text-xs text-gray-400 line-clamp-2">{item.initial_message}</p>

                        <div className="flex flex-wrap items-center gap-3 text-xs text-gray-400 pt-1">
                          <span>
                            From{' '}
                            <button
                              type="button"
                              onClick={() => openDossier(item.author_id)}
                              className="text-indigo-300 hover:underline font-medium"
                            >
                              {item.author_name}
                            </button>
                          </span>
                          {item.claimed_by_name && (
                            <>
                              <span>·</span>
                              <span className="text-indigo-300">
                                Claimed by {item.claimed_by_name}
                              </span>
                            </>
                          )}
                          <span>·</span>
                          <span className="inline-flex items-center gap-1">
                            <ChatBubbleLeftEllipsisIcon className="h-3.5 w-3.5" />
                            {item.message_count} msg{item.message_count === 1 ? '' : 's'}
                          </span>
                          <span>·</span>
                          <span>
                            Updated <TimeDisplay value={item.last_message_at} />
                          </span>
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-2 shrink-0">
                        {safeHttpsUrl(item.thread_url) && (
                          <a
                            href={safeHttpsUrl(item.thread_url)}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-medium bg-gray-900 hover:bg-gray-700 text-sky-300 border border-gray-700"
                          >
                            Discord
                            <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" />
                          </a>
                        )}
                        {isActive && (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => handleClaimToggle(item.id, !claimedByMe)}
                            className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-100 disabled:opacity-50"
                          >
                            <HandRaisedIcon className="h-3.5 w-3.5" />
                            {claimedByMe ? 'Unclaim' : 'Claim'}
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => openDetail(item.id)}
                          className="px-3 py-2 rounded-lg text-xs font-medium bg-indigo-600/20 hover:bg-indigo-600/35 text-indigo-200 border border-indigo-500/40"
                        >
                          Open Thread
                        </button>
                      </div>
                    </div>
                  );
                })}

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
            <AskModSettingsTab
              settings={settings}
              textChannels={textChannels}
              roles={roles}
              busy={busy}
              onSaveSettings={handleSaveSettings}
              onPostHubPanel={handlePostHubPanel}
            />
          </div>
        )}
      </div>

      <AskModDetailModal
        detail={detailData}
        currentUserId={currentUserId}
        busy={busy}
        onClose={() => setDetailData(null)}
        onOpenDossier={(uid) => openDossier(uid)}
        onClaimToggle={handleClaimToggle}
        onReply={handleReply}
        onOpenCloseModal={(inq) => setCloseTarget(inq)}
        onReopen={handleReopen}
        onSaveInternalNote={handleSaveInternalNote}
      />

      <AskModCloseModal
        inquiry={closeTarget}
        busy={busy}
        onCancel={() => setCloseTarget(null)}
        onSubmit={(resolved, summary) => handleClose(closeTarget.id, resolved, summary)}
      />
    </PageGuideLayout>
  );
}
