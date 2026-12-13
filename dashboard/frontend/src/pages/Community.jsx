import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  ClipboardDocumentListIcon,
  Cog6ToothIcon,
  GlobeAltIcon,
  SparklesIcon,
  TrophyIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, isAbortError, withGuildQuery } from '../api';
import { isSandboxGuildId } from '../sandbox/constants';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuilds } from '../context/GuildContext';
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import XpLedgerTab from '../components/community/XpLedgerTab';
import XpSettingsTab from '../components/community/XpSettingsTab';

const XP_PAGE_SIZE = 20;

const XP_WINDOWS = [
  { id: 'all_time', label: 'All Time' },
  { id: '7d', label: 'Last 7 Days' },
  { id: '30d', label: 'Last 30 Days' },
];

const TOMATO_CATEGORIES = [
  { id: 'thrown', label: 'Most Thrown', metric: (r) => `${formatNumber(r.thrown)} thrown` },
  { id: 'landed', label: 'Most Landed', metric: (r) => `${formatNumber(r.landed)} landed` },
  { id: 'dodged', label: 'Most Dodged', metric: (r) => `${formatNumber(r.dodged)} dodged` },
  { id: 'coins', label: 'Richest Coins', metric: (r) => `${formatNumber(r.coins)} coins` },
  { id: 'perfect_catches', label: 'Perfect Catches', metric: (r) => `${formatNumber(r.perfect_catches)} catches` },
  { id: 'best_hit_streak', label: 'Best Hit Streak', metric: (r) => `${formatNumber(r.best_hit_streak)} streak` },
  { id: 'duels_won', label: 'Duel Wins', metric: (r) => `${formatNumber(r.duels_won)}W / ${formatNumber(r.duels_lost)}L` },
  {
    id: 'fastest_reflex',
    label: 'Fastest Reflex',
    metric: (r) => (r.fastest_dodge_ms ? `${formatNumber(r.fastest_dodge_ms)} ms` : 'Not recorded'),
  },
  { id: 'basil_given', label: 'Most Basil Gifted', metric: (r) => `${formatNumber(r.basil_given)} basil` },
  { id: 'caprese_plated', label: 'Most Caprese Plated', metric: (r) => `${formatNumber(r.caprese_plated)} plated` },
  { id: 'times_hit', label: 'Most Splat Hits', metric: (r) => `${formatNumber(r.times_hit)} hits` },
];

function validateXpChange(action, amount) {
  if (action === 'reset') return '';
  const value = Number(amount);
  if (amount === '' || !Number.isInteger(value)) return 'Enter a whole number.';
  if (action === 'add' && (!value || Math.abs(value) > 1_000_000)) {
    return 'Add or remove between 1 and 1,000,000 XP.';
  }
  if (action === 'set' && (value < 0 || value > 100_000_000)) {
    return 'Enter a total between 0 and 100,000,000 XP.';
  }
  return '';
}

function verifySharingSettings(settings, guildId) {
  if (settings?.guild_id !== guildId
    || ['enabled', 'show_xp', 'show_tomato'].some((key) => typeof settings?.[key] !== 'boolean')) {
    throw new Error('Could not verify the sharing settings for this server.');
  }
  return settings;
}

function Community({ user, onDirtyChange }) {
  const toast = useToast();
  const { openDossier, refreshTick } = useDossier();
  const { selectedGuildId } = useGuilds();
  const guildId = user?.guild_id || selectedGuildId;
  const isSandbox = isSandboxGuildId(guildId);
  const canModerate = Boolean(
    user?.capabilities && (user.capabilities.is_admin || user.capabilities.is_moderator)
  );
  const isAdmin = Boolean(user?.capabilities && user.capabilities.is_admin);

  const [activeTab, setActiveTab] = useState('leaderboards');
  const [subTabRefreshKey, setSubTabRefreshKey] = useState(0);
  const [settingsDirty, setSettingsDirty] = useState(false);
  const [pendingTab, setPendingTab] = useState(null);
  useEffect(() => {
    onDirtyChange?.(settingsDirty);
  }, [onDirtyChange, settingsDirty]);
  useEffect(() => () => onDirtyChange?.(false), [onDirtyChange]);

  const selectTab = (id) => {
    if (activeTab === id) return;
    if (settingsDirty) setPendingTab(id);
    else setActiveTab(id);
  };

  // Admin Public Web Leaderboard opt-in settings
  const [publicLbSettings, setPublicLbSettings] = useState(null);
  const [publicLbSaving, setPublicLbSaving] = useState(false);
  const [publicLbError, setPublicLbError] = useState(null);
  const [confirmPublish, setConfirmPublish] = useState(false);
  const publishingRef = useRef(false);

  const [data, setData] = useState(null);
  const dataRef = useRef(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [xpOffset, setXpOffset] = useState(0);
  const [xpWindow, setXpWindow] = useState('all_time');
  const [exportingCsv, setExportingCsv] = useState(false);
  const [tomatoCategory, setTomatoCategory] = useState('thrown');

  // Admin XP adjust modal
  const [xpTarget, setXpTarget] = useState(null);
  const [xpAction, setXpAction] = useState('add');
  const [xpAmount, setXpAmount] = useState('100');
  const [xpReason, setXpReason] = useState('');
  const [xpBusy, setXpBusy] = useState(false);
  const xpValidation = validateXpChange(xpAction, xpAmount);
  const statsGuard = useAbortableRequest();
  const publicLbGuard = useAbortableRequest();
  const tabPrefix = useId();
  const tabRefs = useRef([]);

  const loadStats = useCallback(
    async (isRefresh = false) => {
      const { signal, isCurrent } = statsGuard.begin();
      const hasData = Boolean(dataRef.current);
      try {
        setError(null);
        if (isRefresh && hasData) setRefreshing(true);
        else setLoading(true);
        const params = new URLSearchParams({
          xp_limit: String(XP_PAGE_SIZE),
          xp_offset: String(xpOffset),
          xp_window: xpWindow,
          tomato_limit: '15',
          tomato_category: tomatoCategory,
        });
        const res = await apiFetch(`/api/community/stats?${params.toString()}`, { signal });
        if (!isCurrent()) return;
        if (!Array.isArray(res?.xp_leaderboard) || !Number.isInteger(res.total_ranked_users)
          || !res.tomato_economy || !Array.isArray(res.selected_tomato_board)
          || res.xp_leaderboard.some((row) => !row?.user_id)
          || res.selected_tomato_board.some((row) => !row?.user_id)
          || res.selected_xp_window !== xpWindow || res.selected_tomato_category !== tomatoCategory) {
          throw new Error('The server returned incomplete rankings. Please retry.');
        }
        const totalRanked = res.total_ranked_users;
        if (xpOffset > 0 && (totalRanked === 0 || xpOffset >= totalRanked)) {
          const clampedOffset =
            totalRanked === 0 ? 0 : Math.floor((totalRanked - 1) / XP_PAGE_SIZE) * XP_PAGE_SIZE;
          setXpOffset(clampedOffset);
          return;
        }
        dataRef.current = { ...res, xpOffset };
        setData(dataRef.current);
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        setError(err.message || 'The rankings could not be loaded.');
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [xpOffset, xpWindow, tomatoCategory, statsGuard]
  );

  useEffect(() => {
    loadStats(Boolean(dataRef.current));
  }, [refreshTick, loadStats]);

  const loadPublicLbSettings = useCallback(async () => {
    if (!isAdmin || publishingRef.current) return;
    const { signal, isCurrent } = publicLbGuard.begin();
    try {
      const res = await apiFetch('/api/community/public-leaderboard/settings', { signal, guildId });
      if (!isCurrent()) return;
      setPublicLbSettings(verifySharingSettings(res, guildId));
      setPublicLbError(null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setPublicLbError(err.message || 'Try again.');
      setPublicLbSettings(null);
    }
  }, [isAdmin, publicLbGuard, guildId]);

  useEffect(() => {
    loadPublicLbSettings();
  }, [loadPublicLbSettings, refreshTick]);

  const handleUpdatePublicLb = async (patch) => {
    if (!publicLbSettings || publicLbSaving) return;
    const next = {
      enabled: Boolean(patch.enabled ?? publicLbSettings.enabled),
      show_xp: Boolean(patch.show_xp ?? publicLbSettings.show_xp),
      show_tomato: Boolean(patch.show_tomato ?? publicLbSettings.show_tomato),
    };
    if (next.enabled && !next.show_xp && !next.show_tomato) {
      toast.error('Choose a leaderboard to show or turn off public leaderboards.');
      return;
    }
    publicLbGuard.abort();
    publishingRef.current = true;
    try {
      setPublicLbSaving(true);
      const saved = await apiFetch('/api/community/public-leaderboard/settings', {
        guildId,
        method: 'PUT',
        body: JSON.stringify(next),
      });
      setPublicLbSettings(verifySharingSettings(saved, guildId));
      setConfirmPublish(false);
      toast.success(
        isSandbox ? 'Practice settings saved. Nothing was published.'
          : saved.enabled ? 'Public leaderboards updated.'
          : 'Leaderboard settings saved. Rankings are private.'
      );
    } catch (err) {
      setConfirmPublish(false);
      setPublicLbSettings(null);
      setPublicLbError(err.message || 'Could not confirm public leaderboard settings.');
    } finally {
      publishingRef.current = false;
      setPublicLbSaving(false);
    }
  };

  const handleRefreshActive = () => {
    if (activeTab === 'leaderboards') {
      loadStats(true);
      loadPublicLbSettings();
    } else {
      setSubTabRefreshKey((k) => k + 1);
    }
  };

  const handleExportCsv = async () => {
    try {
      setExportingCsv(true);
      const { filename, truncated } = await apiDownload(`/api/xp/export.csv?window=${encodeURIComponent(xpWindow)}`, {
        filenameFallback: `wlm-xp-leaderboard-${xpWindow}.csv`,
        returnMeta: true,
      });
      if (truncated) toast.warning(`Downloaded ${filename}. Only the first 500 ranked members are included.`);
      else toast.success(`Downloaded ${filename}.`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setExportingCsv(false);
    }
  };

  const handleSaveXp = async () => {
    if (!xpTarget || xpBusy || xpValidation) return;
    try {
      setXpBusy(true);
      const body = {
        action: xpAction,
        reason: xpReason.trim() || undefined,
      };
      if (xpAction !== 'reset') body.amount = Number(xpAmount);
      const res = await apiFetch(`/api/community/xp/${encodeURIComponent(xpTarget.user_id)}`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      toast.success(
        `Updated ${xpTarget.display_name}: ${formatNumber(res.old_xp)} XP (Lv ${res.old_level}) to ${formatNumber(
          res.new_xp
        )} XP (Lv ${res.new_level}).`
      );
      setXpTarget(null);
      setXpReason('');
      await loadStats(true);
      setSubTabRefreshKey((k) => k + 1);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setXpBusy(false);
    }
  };

  const activeCategoryMeta =
    TOMATO_CATEGORIES.find((c) => c.id === tomatoCategory) || TOMATO_CATEGORIES[0];
  const economy = data?.tomato_economy;
  const tomatoBoard = data?.selected_tomato_board || [];
  const xpReady = data?.selected_xp_window === xpWindow && data?.xpOffset === xpOffset;
  const tomatoReady = data?.selected_tomato_category === tomatoCategory;
  const isPeriodWindow = xpWindow !== 'all_time';

  const tabs = [
    { id: 'leaderboards', label: 'Leaderboards', icon: TrophyIcon },
    { id: 'ledger', label: 'XP Audit Ledger', icon: ClipboardDocumentListIcon },
    ...(isAdmin ? [{ id: 'settings', label: 'XP Engine & Multipliers', icon: Cog6ToothIcon }] : []),
  ];

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'ranked',
        label: 'Ranked XP',
        value: xpReady ? formatNumber(data.total_ranked_users) : '--',
        tone: 'accent',
      },
      {
        id: 'players',
        label: 'Tomato Players',
        value: economy ? formatNumber(economy.total_players) : '--',
        tone: 'neutral',
      },
      {
        id: 'thrown',
        label: 'Thrown',
        value: economy ? formatNumber(economy.total_thrown) : '--',
        tone: 'warning',
      },
      {
        id: 'duels',
        label: 'Duels',
        value: economy ? formatNumber(economy.total_duels) : '--',
        tone: 'success',
      },
    ],
    [data, economy, xpReady]
  );

  return (
    <PageGuideLayout
      pageKey="community"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Community & Games"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={refreshing}
                onClick={handleRefreshActive}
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
        {/* Dispatch Header + Hairline Sub-Navigation */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card">
            <div className="xl:col-span-5 p-5 sm:p-6 space-y-1.5">
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                Community &amp; Games
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Explore server XP rankings across time windows, review the XP history ledger, tune multipliers and caps, and browse Tomato Game standings.
              </p>
            </div>

            {economy ? (
              <div className="xl:col-span-7 grid grid-cols-2 sm:grid-cols-3 divide-y divide-x divide-line bg-inset/25">
                {[
                  { label: 'Tomato Players', value: formatNumber(economy.total_players), cls: 'text-ink' },
                  { label: 'Coins Circulating', value: formatNumber(economy.total_coins), cls: 'text-ochre-ink' },
                  { label: 'Tomatoes Thrown', value: formatNumber(economy.total_thrown), cls: 'text-clay-ink' },
                  { label: 'Perfect Catches', value: formatNumber(economy.total_perfect_catches), cls: 'text-sage-ink' },
                  { label: 'Ranked Duels', value: formatNumber(economy.total_duels), cls: 'text-accent-ink' },
                  { label: 'Opted Out', value: formatNumber(economy.opted_out_count), cls: 'text-ink-muted' },
                ].map((cell) => (
                  <div key={cell.label} className="px-4 py-3.5 flex flex-col justify-between gap-1">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      {cell.label}
                    </span>
                    <span className={`font-mono text-xl font-bold tabular-nums ${cell.cls}`}>
                      {cell.value}
                    </span>
                  </div>
                ))}
              </div>
            ) : (
              <div className="xl:col-span-7 px-5 py-6 flex items-center text-xs text-ink-muted bg-inset/20">
                {error ? 'Tomato Game stats unavailable.' : 'Loading Tomato Game stats...'}
              </div>
            )}
          </section>

          {data?.tomato_scope_shared && (
            <div className="bg-accent-soft/65 px-5 py-2.5 text-xs text-ink flex flex-wrap items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 font-semibold text-accent-ink">
                <GlobeAltIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                Shared across {data.tomato_network_name || 'Community Network'}
              </span>
              <span className="text-ink-secondary">
                Tomato coins, inventories, and rankings are shared across linked servers (Server XP remains per-server).
              </span>
            </div>
          )}

          {/* Hairline Tab Strip */}
          <div
            className="bg-card px-4 sm:px-5 flex items-center gap-1 overflow-x-auto wlm-no-scrollbar"
            role="tablist"
            aria-label="Community and games sections"
          >
            {tabs.map((tab, idx) => {
              const Icon = tab.icon;
              const active = activeTab === tab.id;
              return (
                <button
                  key={tab.id}
                  id={`${tabPrefix}-tab-${tab.id}`}
                  ref={(el) => {
                    tabRefs.current[idx] = el;
                  }}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  aria-controls={`${tabPrefix}-panel-${tab.id}`}
                  tabIndex={active ? 0 : -1}
                  onKeyDown={(e) =>
                    handleRovingKeyDown(
                      e,
                      tabs,
                      idx,
                      (next) => selectTab(next.id),
                      tabRefs
                    )
                  }
                  onClick={() => selectTab(tab.id)}
                  className={`inline-flex items-center gap-1.5 px-3.5 py-3 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                    active
                      ? 'border-accent text-accent-ink'
                      : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                  }`}
                >
                  <Icon className="h-4 w-4" aria-hidden="true" />
                  {tab.label}
                </button>
              );
            })}
          </div>
        </div>

        <div
          id={`${tabPrefix}-panel-${activeTab}`}
          role="tabpanel"
          className="space-y-6"
          aria-labelledby={`${tabPrefix}-tab-${activeTab}`}
        >
          {activeTab === 'leaderboards' && (
            <>
              {/* Admin Public Web Leaderboards Opt-In Control */}
              {isAdmin && publicLbError && (
                <div role="alert" className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-clay-border bg-clay-bg p-4 text-sm text-clay-ink">
                  <span>Couldn&apos;t check whether leaderboards are public. {publicLbError}</span>
                  <button type="button" className="wlm-pressable font-semibold underline" onClick={loadPublicLbSettings}>Retry sharing settings</button>
                </div>
              )}
              {isAdmin && publicLbSettings && (
                <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                  <div className="bg-card p-5 flex flex-wrap items-start justify-between gap-3">
                    <div className="space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <GlobeAltIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
                        <h2 className="font-display text-sm font-bold text-ink">
                          Public Web Leaderboards
                        </h2>
                        <span
                          className={`px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${
                            publicLbSettings.enabled
                              ? 'bg-sage-bg border-sage-border text-sage-ink'
                              : 'bg-inset border-line text-ink-muted'
                          }`}
                        >
                          {isSandbox ? 'PRACTICE' : publicLbSettings.enabled ? 'PUBLIC' : 'PRIVATE'}
                        </span>
                      </div>
                      <p className="text-xs text-ink-muted max-w-2xl">
                        {isSandbox
                          ? 'Nothing is published in practice. Configuration exports include these choices.'
                          : 'Anyone can see member names and scores on public boards. Members who opt out are excluded from the corresponding board.'}
                        {' '}Choose which boards to show before enabling public access.
                      </p>
                    </div>
                    {!isSandbox && publicLbSettings.enabled && <Link
                      to={withGuildQuery('/leaderboard', guildId)}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-accent-ink border border-line shrink-0"
                    >
                      Open Public Leaderboard
                      <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    </Link>}
                  </div>

                  <div className="bg-inset/35 px-5 py-2 flex flex-wrap items-center gap-x-5 gap-y-1 text-xs">
                    <label className="inline-flex min-h-11 items-center gap-2 text-ink cursor-pointer select-none">
                      <input
                        type="checkbox"
                        disabled={publicLbSaving || (!publicLbSettings.enabled && !publicLbSettings.show_xp && !publicLbSettings.show_tomato)}
                        checked={Boolean(publicLbSettings.enabled)}
                        onChange={(e) => e.target.checked ? setConfirmPublish(true) : handleUpdatePublicLb({ enabled: false })}
                        className="h-4 w-4 rounded border-line bg-card accent-accent"
                      />
                      <span className="font-semibold">Enable Public Leaderboard</span>
                    </label>

                    <label className="inline-flex min-h-11 items-center gap-2 text-ink-secondary cursor-pointer select-none">
                      <input
                        type="checkbox"
                        disabled={publicLbSaving}
                        checked={Boolean(publicLbSettings.show_xp)}
                        onChange={(e) => handleUpdatePublicLb({ show_xp: e.target.checked })}
                        className="h-4 w-4 rounded border-line bg-card accent-accent disabled:opacity-40"
                      />
                      <span>Show Server XP &amp; Levels</span>
                    </label>

                    <label className="inline-flex min-h-11 items-center gap-2 text-ink-secondary cursor-pointer select-none">
                      <input
                        type="checkbox"
                        disabled={publicLbSaving}
                        checked={Boolean(publicLbSettings.show_tomato)}
                        onChange={(e) => handleUpdatePublicLb({ show_tomato: e.target.checked })}
                        className="h-4 w-4 rounded border-line bg-card accent-accent disabled:opacity-40"
                      />
                      <span>Show Tomato Game 2.0</span>
                    </label>
                    {!publicLbSettings.show_xp && !publicLbSettings.show_tomato && (
                      <span role="status" className="text-ink-secondary">Select at least one board to enable public access.</span>
                    )}
                  </div>
                </section>
              )}

              {loading && !data && (
                <div role="status" className="text-sm text-ink-muted py-8">Loading community leaderboards...</div>
              )}
              {error && (
                <div role="alert" className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-clay-border bg-clay-bg p-4 text-sm text-clay-ink">
                  <span>{data ? 'Couldn’t refresh the rankings.' : 'Couldn’t load community stats.'} {error}</span>
                  <button type="button" className="wlm-pressable min-h-11 font-semibold underline" onClick={() => loadStats(Boolean(data))}>
                    {data ? 'Retry rankings' : 'Try Again'}
                  </button>
                </div>
              )}
            </>
          )}
        {activeTab === 'ledger' ? (
          <XpLedgerTab canModerate={canModerate} refreshKey={subTabRefreshKey + refreshTick} />
        ) : activeTab === 'settings' && isAdmin ? (
          <XpSettingsTab
            refreshKey={subTabRefreshKey + refreshTick}
            onDirtyChange={setSettingsDirty}
            onGuildResetDone={() => {
              loadStats(true);
              setSubTabRefreshKey((k) => k + 1);
            }}
          />
        ) : data && (
          <div className="space-y-6">
            {/* Server XP Leaderboard */}
            <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-card px-5 py-4 space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <SparklesIcon className="h-5 w-5 text-accent-ink" aria-hidden="true" />
                    <div>
                      <h2 className="font-display text-base font-bold text-ink">
                        Server XP Leaderboard
                      </h2>
                      <p className="text-xs text-ink-muted">
                        {xpReady ? formatNumber(data.total_ranked_users) : '--'} ranked community members (
                        {XP_WINDOWS.find((w) => w.id === xpWindow)?.label || 'All Time'})
                      </p>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <button
                      type="button"
                      disabled={exportingCsv || !xpReady}
                      onClick={handleExportCsv}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
                    >
                      <ArrowDownTrayIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      {exportingCsv ? 'Exporting...' : 'Export CSV'}
                    </button>
                    {(xpOffset > 0 || data.total_ranked_users > XP_PAGE_SIZE) && (
                      <div className="flex items-center gap-2 text-xs">
                        <button
                          type="button"
                          disabled={!xpReady || xpOffset === 0}
                          onClick={() => setXpOffset((o) => Math.max(0, o - XP_PAGE_SIZE))}
                          className="wlm-pressable px-2.5 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                        >
                          Previous
                        </button>
                        <span className="font-mono text-ink-muted tabular-nums">
                          {!xpReady ? '--' : data.total_ranked_users === 0
                            ? '0 ranked'
                            : `${Math.min(xpOffset + 1, data.total_ranked_users)}-${Math.min(
                                xpOffset + XP_PAGE_SIZE,
                                data.total_ranked_users
                              )} of ${formatNumber(data.total_ranked_users)}`}
                        </span>
                        <button
                          type="button"
                          disabled={!xpReady || xpOffset + XP_PAGE_SIZE >= data.total_ranked_users}
                          onClick={() => setXpOffset((o) => o + XP_PAGE_SIZE)}
                          className="wlm-pressable px-2.5 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                        >
                          Next
                        </button>
                      </div>
                    )}
                  </div>
                </div>

                {/* Time Window Selector */}
                <div className="flex flex-wrap items-center gap-1.5">
                  {XP_WINDOWS.map((win) => (
                    <button
                      key={win.id}
                      type="button"
                      aria-pressed={xpWindow === win.id}
                      onClick={() => {
                        setXpWindow(win.id);
                        setXpOffset(0);
                      }}
                      className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                        xpWindow === win.id
                          ? 'bg-accent-soft border-accent text-accent-ink'
                          : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      {win.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="bg-card overflow-x-auto">
                {!xpReady ? (
                  <p className="p-8 text-center text-sm text-ink-muted" role="status">
                    {error ? 'Rankings unavailable for this time window.' : 'Loading XP rankings...'}
                  </p>
                ) : data.xp_leaderboard.length === 0 ? (
                  <p className="p-8 text-center text-sm text-ink-muted">
                    {isPeriodWindow
                      ? 'No members have earned XP in this time window yet.'
                      : 'No members have earned XP yet. Chat, voice, or reactions will populate this leaderboard.'}
                  </p>
                ) : (
                  <table className="w-full text-left text-sm">
                    <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                      <tr>
                        <th className="py-3 px-4 w-14">Rank</th>
                        <th className="py-3 px-4">Member</th>
                        <th className="py-3 px-4">Level Progress</th>
                        {isPeriodWindow && <th className="py-3 px-4 text-right">Window XP</th>}
                        <th className="py-3 px-4 text-right">Total XP</th>
                        {isAdmin && <th className="py-3 px-4 text-right">Admin</th>}
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-line">
                      {data.xp_leaderboard.map((row) => {
                        const pct =
                          row.xp_for_next_level > 0
                            ? Math.min(100, Math.round((row.xp_into_level / row.xp_for_next_level) * 100))
                            : 0;
                        return (
                          <tr key={row.user_id} className="hover:bg-hover/60 transition-colors">
                            <td className="py-3 px-4 font-mono font-bold text-ink-muted tabular-nums">
                              #{String(row.rank).padStart(2, '0')}
                            </td>
                            <td className="py-3 px-4">
                              <div className="flex items-center gap-2.5">
                                {row.avatar_url && (
                                  <img
                                    src={row.avatar_url}
                                    alt=""
                                    className="h-8 w-8 rounded-full border border-line shrink-0"
                                  />
                                )}
                                {canModerate ? (
                                  <button
                                    type="button"
                                    onClick={() => openDossier(row.user_id, row.display_name)}
                                    className="font-semibold text-accent-ink hover:underline truncate max-w-[200px]"
                                  >
                                    {row.display_name}
                                  </button>
                                ) : (
                                  <span className="font-semibold text-ink truncate max-w-[200px]">
                                    {row.display_name}
                                  </span>
                                )}
                              </div>
                            </td>
                            <td className="py-3 px-4 min-w-[180px]">
                              <div className="flex items-center justify-between text-xs mb-1 font-mono tabular-nums">
                                <span className="font-bold text-ink">Lv.{row.level}</span>
                                <span className="text-ink-muted">
                                  {formatNumber(row.xp_into_level)} / {formatNumber(row.xp_for_next_level)}
                                </span>
                              </div>
                              <div className="h-2 rounded-full bg-inset overflow-hidden">
                                <div className="h-full rounded-full bg-accent" style={{ width: `${pct}%` }} />
                              </div>
                            </td>
                            {isPeriodWindow && (
                              <td className="py-3 px-4 text-right font-mono font-semibold text-sage-ink whitespace-nowrap tabular-nums">
                                +{formatNumber(row.period_xp)} XP
                              </td>
                            )}
                            <td className="py-3 px-4 text-right font-mono font-semibold text-ink whitespace-nowrap tabular-nums">
                              {formatNumber(row.xp)} XP
                            </td>
                            {isAdmin && (
                              <td className="py-3 px-4 text-right whitespace-nowrap">
                                <button
                                  type="button"
                                  onClick={() => {
                                    setXpTarget(row);
                                    setXpAction('add');
                                    setXpAmount('100');
                                    setXpReason('');
                                  }}
                                  className="wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-accent hover:text-on-accent text-ink border border-line transition-colors"
                                >
                                  Adjust XP
                                </button>
                              </td>
                            )}
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                )}
              </div>
            </section>

            {/* Tomato Game All-Categories Leaderboard */}
            <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-card px-5 py-4 space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <TrophyIcon className="h-5 w-5 text-ochre-ink" aria-hidden="true" />
                    <div>
                      <h2 className="font-display text-base font-bold text-ink">
                        Tomato Game Leaderboards
                      </h2>
                      <p className="text-xs text-ink-muted">
                        {data.tomato_scope_shared
                          ? `Showing shared rankings across ${data.tomato_network_name || 'your Community Network'}.`
                          : 'Pick any category below to see who leads the food fight.'}
                      </p>
                    </div>
                  </div>
                  {data.tomato_scope_shared && (
                    <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-md text-xs font-semibold bg-accent-soft text-accent-ink border border-accent-border">
                      <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Shared across {data.tomato_network_name || 'Community Network'}
                    </span>
                  )}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {TOMATO_CATEGORIES.map((cat) => (
                    <button
                      key={cat.id}
                      type="button"
                      aria-pressed={tomatoCategory === cat.id}
                      onClick={() => setTomatoCategory(cat.id)}
                      className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                        tomatoCategory === cat.id
                          ? 'bg-clay-bg border-clay-border text-clay-ink'
                          : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      {cat.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="bg-card overflow-x-auto">
                {!tomatoReady ? (
                  <p className="p-8 text-center text-sm text-ink-muted" role="status">
                    {error ? 'Rankings unavailable for this category.' : 'Loading Tomato rankings...'}
                  </p>
                ) : tomatoBoard.length === 0 ? (
                  <p className="p-8 text-center text-sm text-ink-muted">
                    No players on the {activeCategoryMeta.label} board yet!
                  </p>
                ) : (
                  <table className="w-full text-left text-sm">
                    <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                      <tr>
                        <th className="py-3 px-4 w-14">Rank</th>
                        <th className="py-3 px-4">Player</th>
                        <th className="py-3 px-4">{activeCategoryMeta.label}</th>
                        <th className="py-3 px-4 text-right hidden sm:table-cell">Coins</th>
                        <th className="py-3 px-4 text-right hidden md:table-cell">Best Reflex</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-line">
                      {tomatoBoard.map((row) => (
                        <tr key={row.user_id} className="hover:bg-hover/60 transition-colors">
                          <td className="py-3 px-4 font-mono font-bold text-ink-muted tabular-nums">
                            #{String(row.rank).padStart(2, '0')}
                          </td>
                          <td className="py-3 px-4">
                            <div className="flex items-center gap-2.5">
                              {row.avatar_url && (
                                <img
                                  src={row.avatar_url}
                                  alt=""
                                  className="h-7 w-7 rounded-full border border-line shrink-0"
                                />
                              )}
                              {canModerate ? (
                                <button
                                  type="button"
                                  onClick={() => openDossier(row.user_id, row.display_name)}
                                  className="font-semibold text-accent-ink hover:underline truncate max-w-[180px]"
                                >
                                  {row.display_name}
                                </button>
                              ) : (
                                <span className="font-semibold text-ink truncate max-w-[180px]">
                                  {row.display_name}
                                </span>
                              )}
                            </div>
                          </td>
                          <td className="py-3 px-4 font-mono font-semibold text-ink whitespace-nowrap tabular-nums">
                            {activeCategoryMeta.metric(row)}
                          </td>
                          <td className="py-3 px-4 text-right font-mono text-ochre-ink text-xs whitespace-nowrap hidden sm:table-cell tabular-nums">
                            {formatNumber(row.coins)}
                          </td>
                          <td className="py-3 px-4 text-right font-mono text-ink-muted text-xs whitespace-nowrap hidden md:table-cell tabular-nums">
                            {row.fastest_dodge_ms ? `${row.fastest_dodge_ms} ms` : 'Not recorded'}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
              </div>
            </section>
          </div>
        )}
        </div>
      </div>

      <ConfirmDialog
        open={Boolean(pendingTab)}
        title="Discard XP settings changes?"
        description="Your changes to how members earn XP haven’t been saved."
        variant="warning"
        confirmLabel="Discard Changes"
        cancelLabel="Keep Editing"
        onCancel={() => setPendingTab(null)}
        onConfirm={() => {
          setSettingsDirty(false);
          setActiveTab(pendingTab);
          setPendingTab(null);
        }}
      />
      <ConfirmDialog
        open={confirmPublish && Boolean(publicLbSettings)}
        title={isSandbox ? 'Practice enabling public leaderboards?' : 'Publish leaderboards?'}
        description={isSandbox
          ? 'This rehearsal only changes the practice server. Nothing will be published.'
          : 'Anyone with the link can see member names and scores on the selected boards. Members can opt out.'}
        variant="warning"
        busy={publicLbSaving}
        confirmLabel={isSandbox ? 'Enable in Practice' : 'Publish'}
        onCancel={() => setConfirmPublish(false)}
        onConfirm={() => handleUpdatePublicLb({ enabled: true })}
      >
        <ul className="list-disc pl-5 text-sm text-ink">
          {publicLbSettings?.show_xp && <li>Server XP and levels</li>}
          {publicLbSettings?.show_tomato && <li>Tomato Game {data?.tomato_scope_shared && '(shared across linked servers)'}</li>}
        </ul>
      </ConfirmDialog>
      <ConfirmDialog
        open={Boolean(xpTarget)}
        variant={xpAction === 'reset' ? 'danger' : 'primary'}
        title={`Adjust XP for ${xpTarget?.display_name}`}
        description={`This member has ${formatNumber(xpTarget?.xp || 0)} XP (Level ${xpTarget?.level || 1}). ${isSandbox ? 'Changes only affect practice rankings.' : 'Changes appear in the XP audit ledger and moderation log.'}`}
        confirmLabel={xpAction === 'reset' ? 'Reset Member XP' : 'Save XP Change'}
        busy={xpBusy}
        confirmDisabled={Boolean(xpValidation)}
        onConfirm={handleSaveXp}
        onCancel={() => setXpTarget(null)}
      >
        <fieldset className="space-y-3" disabled={xpBusy}>
          <div className="flex gap-2">
            {[
              { id: 'add', label: 'Add / Remove' },
              { id: 'set', label: 'Set Exact XP' },
              { id: 'reset', label: 'Reset to 0' },
            ].map((opt) => (
              <button
                key={opt.id}
                type="button"
                aria-pressed={xpAction === opt.id}
                onClick={() => setXpAction(opt.id)}
                className={`flex-1 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                  xpAction === opt.id
                    ? 'bg-accent-soft border-accent text-accent-ink'
                    : 'bg-canvas border-line text-ink-secondary hover:bg-hover'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
          {xpAction === 'reset' ? (
            <p className="text-sm text-clay-ink">This resets the member to Level 1 with 0 XP. Earlier earnings no longer count toward recent rankings.</p>
          ) : (
            <label className="block space-y-1 text-xs text-ink-secondary">
              <span>{xpAction === 'add' ? 'XP to add or remove' : 'New XP total'}</span>
              <input
                type="number"
                step="1"
                min={xpAction === 'set' ? 0 : -1_000_000}
                max={xpAction === 'set' ? 100_000_000 : 1_000_000}
                aria-invalid={Boolean(xpValidation)}
                aria-describedby={`${tabPrefix}-xp-help`}
                aria-label="XP amount"
                value={xpAmount}
                onChange={(e) => setXpAmount(e.target.value)}
                placeholder={xpAction === 'add' ? 'Amount (e.g. 250 or -100)' : 'Exact total XP'}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
              />
              <span id={`${tabPrefix}-xp-help`} className={xpValidation ? 'text-clay-ink' : ''}>
                {xpValidation || (xpAction === 'add' ? 'Use a negative number to remove XP.' : 'This replaces the current total.')}
              </span>
            </label>
          )}
          <input
            type="text"
            maxLength={200}
            aria-label="XP adjustment reason"
            value={xpReason}
            onChange={(e) => setXpReason(e.target.value)}
            placeholder="Reason for the audit log (optional)"
            className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </fieldset>
      </ConfirmDialog>
    </PageGuideLayout>
  );
}

export default Community;
