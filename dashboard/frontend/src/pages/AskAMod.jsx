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
import { useLinkedFilter } from '../hooks/useLinkedFilter';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import { formatNumber, safeHttpsUrl } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import { ASK_MOD_TOPICS, topicLabel } from '../components/askmod/constants';
import {
  AskModCloseModal,
  AskModDetailModal,
  AskModSlaBadge,
  AskModStatusBadge,
} from '../components/askmod/AskModModals';
import AskModSettingsTab from '../components/askmod/AskModSettingsTab';

const PAGE_SIZE = 25;

export default function AskAMod({ user, onDirtyChange }) {
  const toast = useToast();
  const { openDossier } = useDossier();
  const { rehearsalMode, isSandbox } = useGuildMetadata();

  const caps = user?.capabilities;
  const isAdmin = Boolean(caps && caps.is_admin);
  const currentUserId = user?.user_id || user?.id;

  const [tab, setTab] = useState('active');
  const [settings, setSettings] = useState(null);
  const [settingsError, setSettingsError] = useState(null);
  const [settingEdits, setSettingEdits] = useState({});
  const hasSettingEdits = Object.keys(settingEdits).length > 0;
  useEffect(() => {
    onDirtyChange?.(hasSettingEdits);
    return () => onDirtyChange?.(false);
  }, [hasSettingEdits, onDirtyChange]);
  const [counts, setCounts] = useState(null);
  const [listResult, setListResult] = useState(null);

  // The local sign-in has no Discord account, so it can't have claimed anything.
  const canClaim = Boolean(currentUserId && String(currentUserId) !== '0');
  const [activeSubfilter, setActiveSubfilter] = useLinkedFilter(
    'show',
    ['awaiting_staff', 'open', 'claimed', ...(canClaim ? ['mine'] : [])],
    'active'
  );
  const [topicFilter, setTopicFilter] = useState('');
  const [searchText, setSearchText] = useState('');
  const [offset, setOffset] = useState(0);
  // Never show a previous thread list under a different filter during the search delay.
  const viewKey = JSON.stringify([tab, activeSubfilter, currentUserId, topicFilter, searchText.trim(), offset]);
  const listData = listResult?.key === viewKey ? listResult.data : null;
  const listError = listResult?.key === viewKey ? listResult.error : null;
  const hasFilters = Boolean(searchText.trim() || topicFilter || (tab === 'active' && activeSubfilter !== 'active'));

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
    setSettingsError(null);
    try {
      const cfg = await apiFetch('/api/ask-mod/settings', { signal });
      if (!isCurrent()) return;
      setSettings(cfg);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setSettingsError(err.message || 'Please try again.');
    }
  }, [settingsGuard]);

  const loadInquiries = useCallback(async () => {
    if (tab === 'settings') return;
    const { signal, isCurrent } = inquiriesGuard.begin();
    setListResult((previous) => previous?.error ? null : previous);
    const params = new URLSearchParams({
      limit: String(PAGE_SIZE),
      offset: String(offset),
    });

    if (tab === 'archive') {
      params.set('status', 'closed_all');
    } else if (activeSubfilter === 'mine') {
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
      setListResult({ key: viewKey, data: res });
      setCounts(res.counts ?? null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setListResult({ key: viewKey, error: err.message || 'Please try again.' });
      setCounts(null);
    }
  }, [tab, activeSubfilter, topicFilter, searchText, offset, currentUserId, inquiriesGuard, viewKey]);

  const refreshAll = useCallback(async () => {
    setRefreshing(true);
    try {
      await Promise.all([loadSettings(), loadInquiries()]);
    } finally {
      setRefreshing(false);
    }
  }, [loadSettings, loadInquiries]);

  useEffect(() => {
    loadSettings();
  }, [loadSettings]);

  useEffect(() => {
    const timer = setTimeout(loadInquiries, 180);
    return () => {
      clearTimeout(timer);
      inquiriesGuard.abort();
      detailGuard.abort();
    };
  }, [loadInquiries, inquiriesGuard, detailGuard]);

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

  const handleClaimToggle = async (id, claim, expectedOwner) => {
    setBusy(true);
    try {
      await apiFetch(`/api/ask-mod/inquiries/${id}/claim`, {
        method: 'POST',
        body: JSON.stringify({ claim, expected_owner: expectedOwner ?? null }),
      });
      toast.success(claim ? `Claimed Ask a Mod #${id}.` : `Unclaimed Ask a Mod #${id}.`);
    } catch (err) {
      toast.error(err.message || 'Failed to update claim.');
      if (err.status !== 409) {
        setBusy(false);
        return;
      }
    }
    try {
      await Promise.all([
        loadInquiries(),
        detailData?.inquiry?.id === id ? openDetail(id) : undefined,
      ]);
    } catch (err) {
      if (!isAbortError(err)) toast.error(err.message || 'Failed to refresh inquiries.');
    } finally {
      setBusy(false);
    }
  };

  const handleReply = async (id, content, requestId) => {
    setBusy(true);
    try {
      const result = await apiFetch(`/api/ask-mod/inquiries/${id}/reply`, {
        method: 'POST',
        body: JSON.stringify({ content, request_id: requestId }),
      });
      if (result?.transcript_pending) {
        toast.warning('Posted to Discord. The transcript could not be confirmed. Do not resend.');
      } else {
        toast.success('Reply posted into the private Discord thread.');
      }
      try {
        await Promise.all([loadInquiries(), openDetail(id)]);
      } catch (err) {
        if (!isAbortError(err)) toast.warning('Reply sent. Refresh to see the latest thread list.');
      }
      return true;
    } catch (err) {
      toast.error(err.status ? err.message : 'Delivery is unconfirmed. Check the Discord thread before trying again.');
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
    settingsGuard.abort();
    setBusy(true);
    try {
      const saved = await apiFetch('/api/ask-mod/settings', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setSettings(saved);
      setSettingsError(null);
      setSettingEdits({});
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
  const archivedCount = (counts?.resolved ?? 0) + (counts?.closed ?? 0);

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'active',
        label: 'Active',
        value: counts ? formatNumber(counts.active ?? 0) : '…',
        tone: (counts?.active ?? 0) > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'awaiting',
        label: 'Awaiting Staff',
        value: counts ? formatNumber(counts.awaiting_staff ?? 0) : '…',
        tone: (counts?.awaiting_staff ?? 0) > 0 ? 'warning' : 'success',
      },
      {
        id: 'open',
        label: 'Unclaimed',
        value: counts ? formatNumber(counts.open ?? 0) : '…',
        tone: (counts?.open ?? 0) > 0 ? 'warning' : 'neutral',
      },
      {
        id: 'archived',
        label: 'Archived',
        value: counts ? formatNumber(archivedCount) : '…',
        tone: 'success',
      },
    ],
    [counts, archivedCount]
  );

  return (
    <PageGuideLayout
      pageKey="ask-a-mod"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Ask a Mod"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={refreshing || busy}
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
        {/* Dispatch Summary Ledger */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card">
            <div className="xl:col-span-5 p-5 sm:p-6 space-y-1.5">
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                Ask a Mod
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Track private member-to-moderator threads, reply from the dashboard, coordinate claims, and keep transcripts archived.
              </p>
            </div>

            <div className="xl:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              {[
                {
                  key: 'active',
                  label: 'Active Threads',
                  value: counts ? formatNumber(counts.active ?? 0) : '…',
                  cls: 'text-sky-ink',
                  active: tab === 'active' && activeSubfilter === 'active',
                  onClick: () => {
                    setTab('active');
                    setActiveSubfilter('active');
                    setOffset(0);
                  },
                },
                {
                  key: 'awaiting',
                  label: 'Awaiting Staff',
                  value: counts ? formatNumber(counts.awaiting_staff ?? 0) : '…',
                  cls: (counts?.awaiting_staff ?? 0) > 0 ? 'text-ochre-ink' : 'text-sage-ink',
                  active: tab === 'active' && activeSubfilter === 'awaiting_staff',
                  onClick: () => {
                    setTab('active');
                    setActiveSubfilter('awaiting_staff');
                    setOffset(0);
                  },
                },
                {
                  key: 'open',
                  label: 'Unclaimed',
                  value: counts ? formatNumber(counts.open ?? 0) : '…',
                  cls: 'text-accent-ink',
                  active: tab === 'active' && activeSubfilter === 'open',
                  onClick: () => {
                    setTab('active');
                    setActiveSubfilter('open');
                    setOffset(0);
                  },
                },
                {
                  key: 'archive',
                  label: 'Resolved & Closed',
                  value: counts ? formatNumber(archivedCount) : '…',
                  cls: 'text-sage-ink',
                  active: tab === 'archive',
                  onClick: () => {
                    setTab('archive');
                    setOffset(0);
                  },
                },
              ].map((cell) => (
                <button
                  key={cell.key}
                  type="button"
                  aria-pressed={cell.active}
                  onClick={cell.onClick}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                    cell.active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    {cell.label}
                  </span>
                  <span className={`font-mono text-2xl font-bold tabular-nums ${cell.cls}`}>
                    {cell.value}
                  </span>
                </button>
              ))}
            </div>
          </section>

          {rehearsalMode && !isSandbox && (
            <p className="bg-ochre-bg px-5 py-3.5 text-sm text-ochre-ink">
              Rehearsal Mode is on. Staff replies, thread changes and panel posts still reach Discord.
            </p>
          )}
          {settingsError && (
            <div role="alert" className="flex flex-wrap gap-3 items-center bg-clay-bg px-5 py-3.5 text-sm text-clay-ink">
              <p>Could not load Ask a Mod settings. {settingsError}</p>
              <button type="button" disabled={busy} className="font-semibold underline" onClick={loadSettings}>
                Retry settings
              </button>
            </div>
          )}
          {settings && !settings.parent_channel_id && (
            <div className="bg-ochre-bg px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-xs text-ochre-ink">
              <p>
                {isAdmin ? 'Choose a' : 'Ask a server admin to choose a'}{' '}
                <strong>Private Thread Host Channel</strong> in <em>Settings &amp; Panel</em> before
                members can open Ask a Mod threads.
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

        {/* Architectural Hairline Tab Bar */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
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
                className={`px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors inline-flex items-center gap-2 ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                {t.id === 'active' && (
                  <>
                    <span>Active Threads</span>
                    {(counts?.active ?? 0) > 0 && (
                      <span className="font-mono px-1.5 py-0.5 text-[11px] rounded bg-sky-bg text-sky-ink border border-sky-border tabular-nums">
                        {formatNumber(counts.active)}
                      </span>
                    )}
                  </>
                )}
                {t.id === 'archive' && (
                  <>
                    <span>Archive</span>
                    {counts && (
                      <span className="font-mono px-1.5 py-0.5 text-[11px] rounded bg-inset text-ink-muted tabular-nums">
                        {formatNumber(archivedCount)}
                      </span>
                    )}
                  </>
                )}
                {t.id === 'settings' && (hasSettingEdits ? 'Settings & Panel (unsaved)' : 'Settings & Panel')}
              </button>
            );
          })}
        </div>

        {/* Active / Archive Ledger */}
        {tab !== 'settings' && (
          <div
            id={`${tabPrefix}-panel-${tab}`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-${tab}`}
            className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
          >
            <div className="flex flex-wrap items-center gap-3 bg-inset/40 px-4 sm:px-5 py-3.5">
              {tab === 'active' && (
                <div className="flex flex-wrap gap-1.5">
                  {[
                    { key: 'active', label: 'All Active' },
                    { key: 'awaiting_staff', label: 'Awaiting Staff' },
                    { key: 'open', label: 'Unclaimed' },
                    { key: 'claimed', label: 'Claimed' },
                    ...(canClaim ? [{ key: 'mine', label: 'Claimed by Me' }] : []),
                  ].map((chip) => (
                    <button
                      key={chip.key}
                      aria-pressed={activeSubfilter === chip.key}
                      type="button"
                      onClick={() => {
                        setActiveSubfilter(chip.key);
                        setOffset(0);
                      }}
                      className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                        activeSubfilter === chip.key
                          ? 'bg-accent-soft border-accent text-accent-ink'
                          : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      {chip.label}
                    </button>
                  ))}
                </div>
              )}

              <div className="relative flex-1 min-w-[200px]">
                <MagnifyingGlassIcon
                  className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2"
                  aria-hidden="true"
                />
                <input
                  type="text"
                  aria-label="Search Ask a Mod threads"
                  value={searchText}
                  onChange={(e) => {
                    setSearchText(e.target.value);
                    setOffset(0);
                  }}
                  placeholder="Search subject, question, or #ID..."
                  className="w-full rounded-lg bg-card border border-line pl-9 pr-3 py-2 text-sm text-ink placeholder:text-ink-muted"
                />
              </div>

              <select
                aria-label="Filter by topic"
                value={topicFilter}
                onChange={(e) => {
                  setTopicFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
              >
                <option value="">All Topics</option>
                {ASK_MOD_TOPICS.map((t) => (
                  <option key={t.value} value={t.value}>
                    {t.label}
                  </option>
                ))}
              </select>
            </div>

            {listError ? (
              <div role="alert" className="bg-card p-6 space-y-3 text-sm">
                <p className="text-clay-ink">Could not load Ask a Mod threads. {listError}</p>
                <button type="button" onClick={loadInquiries} className="font-semibold text-accent-ink underline">
                  Try again
                </button>
              </div>
            ) : !listData ? (
              <p role="status" className="bg-card text-sm text-ink-muted p-6">Loading Ask a Mod threads...</p>
            ) : (listData.inquiries || []).length === 0 ? (
              <div className="bg-card p-8 text-center space-y-3">
                <p role="status" className="text-sm text-ink-muted font-medium">
                  {hasFilters
                    ? 'No threads match these filters.'
                    : tab === 'active'
                      ? 'All caught up. No active Ask a Mod threads.'
                      : 'No archived Ask a Mod threads yet.'}
                </p>
                {hasFilters && (
                  <button
                    type="button"
                    className="text-sm font-semibold text-accent-ink underline"
                    onClick={() => {
                      setSearchText('');
                      setTopicFilter('');
                      setActiveSubfilter('active');
                      setOffset(0);
                    }}
                  >
                    Clear filters
                  </button>
                )}
              </div>
            ) : (
              <div className="divide-y divide-line bg-card">
                {listData.inquiries.map((item) => {
                  const erased = String(item.author_id) === '0';
                  const isActive = !erased && (item.status === 'open' || item.status === 'claimed');
                  const claimedByMe =
                    currentUserId &&
                    item.claimed_by &&
                    String(item.claimed_by) === String(currentUserId);
                  return (
                    <div
                      key={item.id}
                      className={`px-4 sm:px-5 py-4 flex flex-col sm:flex-row sm:items-center justify-between gap-4 transition-colors ${
                        item.awaiting_staff
                          ? 'bg-ochre-bg/25 hover:bg-ochre-bg/40'
                          : 'hover:bg-hover/60'
                      }`}
                    >
                      <div className="min-w-0 space-y-1 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-xs font-mono text-ink-muted tabular-nums">
                            #{item.id}
                          </span>
                          <AskModStatusBadge status={item.status} />
                          <span className="text-xs px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary">
                            {topicLabel(item.topic)}
                          </span>
                          {item.awaiting_staff && (
                            <span className="text-xs px-2 py-0.5 rounded-md bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                              Needs Reply
                            </span>
                          )}
                          {item.sla_breached && (
                            <AskModSlaBadge remindedAt={item.sla_reminded_at} />
                          )}
                        </div>

                        <button
                          type="button"
                          onClick={() => openDetail(item.id)}
                          className="text-left text-base font-semibold text-ink hover:text-accent-ink transition-colors block truncate max-w-full"
                        >
                          {erased ? 'Erased thread' : item.subject}
                        </button>
                        {!erased && (
                          <p className="text-xs text-ink-secondary line-clamp-2 [overflow-wrap:anywhere]">
                            {item.initial_message}
                          </p>
                        )}

                        <div className="flex flex-wrap items-center gap-3 text-xs text-ink-muted pt-1">
                          <span>
                            From{' '}
                            <button
                              type="button"
                              disabled={erased}
                              onClick={() => openDossier(item.author_id)}
                              className="text-accent-ink enabled:hover:underline disabled:text-ink-muted font-semibold"
                            >
                              {erased ? 'Deleted member' : item.author_name}
                            </button>
                          </span>
                          {item.claimed_by_name && (
                            <>
                              <span>·</span>
                              <span className="text-accent-ink font-medium">
                                Claimed by {item.claimed_by_name}
                              </span>
                            </>
                          )}
                          <span>·</span>
                          <span className="inline-flex items-center gap-1 font-mono tabular-nums">
                            <ChatBubbleLeftEllipsisIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            {item.message_count} msg{item.message_count === 1 ? '' : 's'}
                          </span>
                          <span>·</span>
                          <span>
                            Updated <TimeDisplay value={item.last_message_at} />
                          </span>
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-2 shrink-0">
                        {!erased && safeHttpsUrl(item.thread_url) && (
                          <a
                            href={safeHttpsUrl(item.thread_url)}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-sky-ink border border-line"
                          >
                            Discord
                            <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          </a>
                        )}
                        {isActive && (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => handleClaimToggle(item.id, !claimedByMe, item.claimed_by)}
                            className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
                          >
                            <HandRaisedIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            {claimedByMe ? 'Unclaim' : item.claimed_by ? 'Take Over' : 'Claim'}
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => openDetail(item.id)}
                          className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                        >
                          Open Thread
                        </button>
                      </div>
                    </div>
                  );
                })}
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
        {tab === 'settings' && isAdmin && (settings || !settingsError) && (
          <div
            id={`${tabPrefix}-panel-settings`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-settings`}
          >
            <AskModSettingsTab
              settings={settings}
              edits={settingEdits}
              onEdit={setSettingEdits}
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
