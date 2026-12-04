import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  GlobeAltIcon,
  HomeIcon,
  LockClosedIcon,
  ServerStackIcon,
  SparklesIcon,
  TrophyIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, withGuildQuery } from '../api';
import MemberPortalHeader from '../components/MemberPortalHeader';
import AnimatedNumber from '../components/AnimatedNumber';
import { formatNumber } from '../utils/format';

const PAGE_SIZE = 25;
const TAB_SPRING = { type: 'spring', stiffness: 450, damping: 35, mass: 0.7 };

const XP_WINDOWS = [
  { id: 'all_time', label: 'All Time' },
  { id: '7d', label: 'Last 7 Days' },
  { id: '30d', label: 'Last 30 Days' },
];

const TOMATO_CATEGORIES = [
  { id: 'thrown', label: 'Most Thrown', emoji: '🍅' },
  { id: 'landed', label: 'Most Landed', emoji: '🎯' },
  { id: 'dodged', label: 'Most Dodged', emoji: '💨' },
  { id: 'coins', label: 'Richest Coins', emoji: '🪙' },
  { id: 'perfect_catches', label: 'Perfect Catches', emoji: '🙌' },
  { id: 'best_hit_streak', label: 'Best Hit Streak', emoji: '🔥' },
  { id: 'duels_won', label: 'Duel Wins', emoji: '⚔️' },
  { id: 'fastest_reflex', label: 'Fastest Reflex', emoji: '⚡' },
  { id: 'basil_given', label: 'Most Basil Gifted', emoji: '🌿' },
  { id: 'caprese_plated', label: 'Most Caprese Plated', emoji: '🥗' },
  { id: 'times_hit', label: 'Most Splat Hits', emoji: '💥' },
];

function formatTomatoMetric(value, unit) {
  if (unit === 'ms') return `${formatNumber(value)} ms`;
  return `${formatNumber(value)} ${unit}`;
}

function podiumAccent(rank) {
  if (rank === 1) {
    return {
      ring: 'border-ochre-border bg-ochre-bg/55',
      badge: 'bg-ochre-bg border-ochre-border text-ochre-ink',
      medal: '🥇',
    };
  }
  if (rank === 2) {
    return {
      ring: 'border-line-strong bg-inset/80',
      badge: 'bg-inset border-line-strong text-ink',
      medal: '🥈',
    };
  }
  return {
    ring: 'border-clay-border/70 bg-clay-bg/40',
    badge: 'bg-clay-bg border-clay-border text-clay-ink',
    medal: '🥉',
  };
}

function AvatarBadge({ avatarUrl, displayName, size = 'md' }) {
  const dim = size === 'lg' ? 'h-12 w-12 text-base' : 'h-8 w-8 text-xs';
  if (avatarUrl) {
    return (
      <img
        src={avatarUrl}
        alt={displayName}
        className={`${dim} rounded-full object-cover border border-line shrink-0`}
      />
    );
  }
  return (
    <div
      aria-hidden="true"
      className={`${dim} rounded-full bg-accent-soft border border-accent-border text-accent-ink font-display font-bold flex items-center justify-center shrink-0`}
    >
      {(displayName || '?').slice(0, 1).toUpperCase()}
    </div>
  );
}

export default function PublicLeaderboard() {
  const [searchParams, setSearchParams] = useSearchParams();
  const urlGuildId = searchParams.get('guild_id') || null;
  const urlTab = searchParams.get('tab') === 'tomato' ? 'tomato' : 'xp';

  const [guilds, setGuilds] = useState([]);
  const [guildsLoaded, setGuildsLoaded] = useState(false);
  const [guildsError, setGuildsError] = useState(null);

  const [metaState, setMetaState] = useState(null);
  const [metaLoading, setMetaLoading] = useState(false);
  const [metaError, setMetaError] = useState(null);

  const [activeTab, setActiveTab] = useState(urlTab);
  const [xpWindow, setXpWindow] = useState('all_time');
  const [xpOffset, setXpOffset] = useState(0);
  const [tomatoCategory, setTomatoCategory] = useState('thrown');
  const [tomatoOffset, setTomatoOffset] = useState(0);

  const [xpData, setXpData] = useState(null);
  const [tomatoData, setTomatoData] = useState(null);
  const [boardLoading, setBoardLoading] = useState(false);
  const [boardError, setBoardError] = useState(null);

  const boardSeqRef = useRef(0);
  const boardAbortRef = useRef(null);

  useEffect(() => {
    document.title = 'Community Leaderboards · WLM Community';
  }, []);

  useEffect(() => {
    setActiveTab(urlTab);
  }, [urlTab]);

  // 1. Load opted-in public leaderboard servers
  const loadGuilds = useCallback(async () => {
    try {
      setGuildsError(null);
      const res = await apiFetch('/api/public/leaderboard/guilds', {
        suppressUnauthorized: true,
      });
      const list = res?.guilds || [];
      setGuilds(list);
      setGuildsLoaded(true);

      if (!urlGuildId && list.length > 0) {
        const primary =
          list.find((g) => g.guild_id === res?.primary_guild_id) || list[0];
        if (primary) {
          const next = new URLSearchParams(searchParams);
          next.set('guild_id', primary.guild_id);
          setSearchParams(next, { replace: true });
        }
      }
    } catch (err) {
      setGuildsError(err.message || 'Could not load public leaderboard servers.');
      setGuildsLoaded(true);
    }
  }, [searchParams, setSearchParams, urlGuildId]);

  useEffect(() => {
    loadGuilds();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const activeGuildId = urlGuildId || guilds[0]?.guild_id || null;
  const meta = useMemo(
    () => (metaState && metaState._guildId === activeGuildId ? metaState : null),
    [metaState, activeGuildId]
  );

  const handleSelectGuild = (gid) => {
    const next = new URLSearchParams(searchParams);
    if (gid) next.set('guild_id', gid);
    else next.delete('guild_id');
    setSearchParams(next, { replace: false });
  };

  const handleSelectTab = (tab) => {
    setActiveTab(tab);
    const next = new URLSearchParams(searchParams);
    if (tab === 'tomato') next.set('tab', 'tomato');
    else next.delete('tab');
    setSearchParams(next, { replace: true });
  };

  // 2. Reset guild-scoped state and load server leaderboard metadata whenever activeGuildId changes
  useEffect(() => {
    if (boardAbortRef.current) {
      boardAbortRef.current.abort();
      boardAbortRef.current = null;
    }
    boardSeqRef.current += 1;

    setMetaState(null);
    setMetaError(null);
    setXpData(null);
    setTomatoData(null);
    setXpOffset(0);
    setTomatoOffset(0);
    setBoardError(null);
    setBoardLoading(false);

    if (!activeGuildId) {
      setMetaLoading(false);
      return undefined;
    }

    const controller = new AbortController();
    let cancelled = false;
    setMetaLoading(true);

    apiFetch('/api/public/leaderboard/meta', {
      suppressUnauthorized: true,
      guildId: activeGuildId,
      signal: controller.signal,
    })
      .then((res) => {
        if (cancelled || controller.signal.aborted) return;
        setMetaState(res ? { ...res, _guildId: activeGuildId } : null);
        // Auto-select available board if current tab is disabled by server admins
        if (res?.enabled) {
          setActiveTab((prev) => {
            if (prev === 'xp' && !res.show_xp && res.show_tomato) return 'tomato';
            if (prev === 'tomato' && !res.show_tomato && res.show_xp) return 'xp';
            return prev;
          });
        }
      })
      .catch((err) => {
        if (cancelled || err?.name === 'AbortError') return;
        setMetaState(null);
        setMetaError(err.message || 'Could not load server leaderboard settings.');
      })
      .finally(() => {
        if (!cancelled && !controller.signal.aborted) setMetaLoading(false);
      });

    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [activeGuildId]);

  // 3. Load active leaderboard rows (XP or Tomato)
  const loadBoard = useCallback(async () => {
    if (!activeGuildId || !meta?.enabled) return;
    if (activeTab === 'xp' && !meta.show_xp) return;
    if (activeTab === 'tomato' && !meta.show_tomato) return;

    const seq = ++boardSeqRef.current;
    if (boardAbortRef.current) {
      boardAbortRef.current.abort();
    }
    const controller = new AbortController();
    boardAbortRef.current = controller;

    setBoardLoading(true);
    setBoardError(null);
    try {
      if (activeTab === 'xp') {
        const params = new URLSearchParams({
          window: xpWindow,
          limit: String(PAGE_SIZE),
          offset: String(xpOffset),
        });
        const res = await apiFetch(`/api/public/leaderboard/xp?${params.toString()}`, {
          suppressUnauthorized: true,
          guildId: activeGuildId,
          signal: controller.signal,
        });
        if (seq !== boardSeqRef.current) return;
        setXpData(res);
      } else {
        const params = new URLSearchParams({
          category: tomatoCategory,
          limit: String(PAGE_SIZE),
          offset: String(tomatoOffset),
        });
        const res = await apiFetch(`/api/public/leaderboard/tomato?${params.toString()}`, {
          suppressUnauthorized: true,
          guildId: activeGuildId,
          signal: controller.signal,
        });
        if (seq !== boardSeqRef.current) return;
        setTomatoData(res);
      }
    } catch (err) {
      if (err?.name === 'AbortError' || seq !== boardSeqRef.current) return;
      setBoardError(err.message || 'Could not load leaderboard entries.');
    } finally {
      if (seq === boardSeqRef.current) setBoardLoading(false);
    }
  }, [activeGuildId, meta, activeTab, xpWindow, xpOffset, tomatoCategory, tomatoOffset]);

  useEffect(() => {
    loadBoard();
    return () => {
      if (boardAbortRef.current) boardAbortRef.current.abort();
    };
  }, [loadBoard]);

  const activeBoard = activeTab === 'xp' ? xpData : tomatoData;
  const activeOffset = activeTab === 'xp' ? xpOffset : tomatoOffset;
  const setActiveOffset = activeTab === 'xp' ? setXpOffset : setTomatoOffset;
  const activeCategoryMeta =
    TOMATO_CATEGORIES.find((c) => c.id === tomatoCategory) || TOMATO_CATEGORIES[0];

  const returnPath = activeTab === 'tomato' ? '/leaderboard?tab=tomato' : '/leaderboard';
  const loginUrl = apiUrl(
    `/api/auth/login?mode=member&return_to=${encodeURIComponent(
      withGuildQuery(returnPath, activeGuildId)
    )}`
  );

  const visibleTabs = [
    ...(meta?.show_xp ? [{ id: 'xp', label: 'XP & Levels', icon: SparklesIcon }] : []),
    ...(meta?.show_tomato ? [{ id: 'tomato', label: 'Tomato Game 2.0', icon: TrophyIcon }] : []),
  ];

  const entries = activeBoard?.entries || [];
  const podiumEntries = activeOffset === 0 ? entries.slice(0, 3) : [];
  const totalRanked = activeBoard?.total_ranked || 0;
  const isPeriodWindow = xpWindow !== 'all_time';

  return (
    <div className="min-h-screen wlm-atelier-bg text-ink">
      <div className="max-w-5xl mx-auto px-4 py-6 sm:py-8 space-y-6">
        <MemberPortalHeader activePortal="leaderboard" selectedGuildId={activeGuildId} />

        {/* Server selector strip */}
        {guildsLoaded && guilds.length > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-3 bg-card border border-line rounded-xl px-4 py-2.5">
            <div className="flex items-center gap-2.5 min-w-0 text-xs">
              {meta?.icon_url ? (
                <img
                  src={meta.icon_url}
                  alt=""
                  className="h-6 w-6 rounded-full object-cover border border-line shrink-0"
                />
              ) : (
                <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
              )}
              <span className="font-semibold text-ink truncate">
                {meta?.guild_name ||
                  guilds.find((g) => g.guild_id === activeGuildId)?.name ||
                  'Community Server'}
              </span>
              {meta?.network_name && (
                <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-accent-soft border border-accent-border text-accent-ink text-[11px] font-medium">
                  <GlobeAltIcon className="h-3 w-3" aria-hidden="true" />
                  {meta.network_name}
                </span>
              )}
            </div>

            {guilds.length > 1 && (
              <select
                aria-label="Select community server leaderboard"
                value={activeGuildId || ''}
                onChange={(e) => handleSelectGuild(e.target.value)}
                className="rounded-xl bg-inset border border-line px-3 py-1.5 text-xs font-medium text-ink focus:border-accent focus-visible:ring-2 focus-visible:ring-accent max-w-xs"
              >
                {guilds.map((g) => (
                  <option key={g.guild_id} value={g.guild_id}>
                    {g.name}
                    {g.is_primary ? ' (Primary)' : ''}
                    {g.network_name ? ` · ${g.network_name}` : ''}
                  </option>
                ))}
              </select>
            )}
          </div>
        )}

        {guildsError && (
          <div
            role="alert"
            className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
          >
            <span>{guildsError}</span>
            <button
              type="button"
              onClick={loadGuilds}
              className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card border border-line text-ink"
            >
              Try Again
            </button>
          </div>
        )}

        {/* Empty state: no opted-in servers at all */}
        {guildsLoaded && !guildsError && guilds.length === 0 && !urlGuildId ? (
          <section className="wlm-surface p-8 text-center space-y-4">
            <div className="inline-flex h-12 w-12 items-center justify-center rounded-2xl bg-accent-soft border border-accent-border text-accent-ink mx-auto">
              <TrophyIcon className="h-6 w-6" aria-hidden="true" />
            </div>
            <div className="max-w-md mx-auto space-y-1.5">
              <h1 className="font-display text-xl font-bold text-ink">
                Public Leaderboards Aren&apos;t Enabled Yet
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Public web leaderboards are opt-in per server. Server admins can turn them on
                anytime from the <strong>Community &amp; Games</strong> tab in the Staff Console.
              </p>
            </div>
            <div className="flex flex-wrap items-center justify-center gap-3 pt-1">
              <Link
                to="/portal"
                className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-4 py-2.5"
              >
                <HomeIcon className="h-4 w-4" aria-hidden="true" />
                Open My Member Hub
              </Link>
              <Link
                to="/community"
                className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-card hover:bg-hover text-ink text-xs font-semibold px-4 py-2.5"
              >
                Staff Community Settings
              </Link>
            </div>
          </section>
        ) : (metaLoading || (Boolean(activeGuildId) && !meta && !metaError)) && !meta ? (
          <div className="wlm-surface p-8 text-center space-y-3">
            <ArrowPathIcon
              className="h-6 w-6 text-accent-ink animate-spin mx-auto"
              aria-hidden="true"
            />
            <p className="text-sm text-ink-secondary">Loading community leaderboard...</p>
          </div>
        ) : metaError ? (
          <div
            role="alert"
            className="wlm-surface p-6 border-clay-border bg-clay-bg/40 text-sm text-clay-ink"
          >
            {metaError}
          </div>
        ) : meta && !meta.enabled ? (
          <section className="wlm-surface p-8 text-center space-y-4">
            <div className="inline-flex h-12 w-12 items-center justify-center rounded-2xl bg-ochre-bg border border-ochre-border text-ochre-ink mx-auto">
              <LockClosedIcon className="h-6 w-6" aria-hidden="true" />
            </div>
            <div className="max-w-md mx-auto space-y-1.5">
              <h1 className="font-display text-xl font-bold text-ink">
                Public Leaderboards Are Off for {meta.guild_name}
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                This server has chosen to keep its web leaderboards private. Members can still view
                their personal stats by signing in to the Member Hub.
              </p>
            </div>
            <div className="flex flex-wrap items-center justify-center gap-3">
              <Link
                to={withGuildQuery('/portal', activeGuildId)}
                className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-4 py-2.5"
              >
                <HomeIcon className="h-4 w-4" aria-hidden="true" />
                Go to My Member Hub
              </Link>
              {guilds.length > 0 && (
                <button
                  type="button"
                  onClick={() => handleSelectGuild(guilds[0].guild_id)}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-card hover:bg-hover text-ink text-xs font-semibold px-4 py-2.5"
                >
                  Browse {guilds[0].name}
                </button>
              )}
            </div>
          </section>
        ) : meta && meta.enabled ? (
          <motion.div
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.3, ease: [0.16, 1, 0.3, 1] }}
            className="space-y-6"
          >
            {/* Hero & Controls Header */}
            <section className="wlm-surface p-5 sm:p-6 space-y-5">
              <div className="flex flex-wrap items-start justify-between gap-4">
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="font-display text-2xl sm:text-3xl font-bold tracking-tight text-ink">
                      {meta.guild_name} Leaderboards
                    </h1>
                  </div>
                  <p className="text-xs sm:text-sm text-ink-secondary">
                    Privacy-respecting public standings — members who pause tracking or opt out are
                    automatically excluded.
                  </p>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  {visibleTabs.length > 0 && (
                    <div
                      role="tablist"
                      aria-label="Leaderboard category"
                      className="inline-flex items-center gap-1 rounded-xl bg-inset border border-line p-1"
                    >
                      {visibleTabs.map((tab) => {
                        const Icon = tab.icon;
                        const active = activeTab === tab.id;
                        return (
                          <button
                            key={tab.id}
                            type="button"
                            role="tab"
                            aria-selected={active}
                            onClick={() => handleSelectTab(tab.id)}
                            className={`relative inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold transition-colors ${
                              active ? 'text-accent-ink' : 'text-ink-secondary hover:text-ink'
                            }`}
                          >
                            {active && (
                              <motion.span
                                layoutId="wlm-public-lb-tab"
                                transition={TAB_SPRING}
                                className="absolute inset-0 rounded-lg bg-card border border-accent-border shadow-2xs"
                                aria-hidden="true"
                              />
                            )}
                            <span className="relative z-10 inline-flex items-center gap-1.5">
                              <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                              {tab.label}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              </div>

              {/* Optional Sign-In Callout or Sticky Personal Standing Card */}
              {!meta.signed_in ? (
                <div className="wlm-inset px-4 py-3 flex flex-wrap items-center justify-between gap-3">
                  <p className="text-xs text-ink-secondary">
                    Want to see your exact rank highlighted and track your personal stats?
                  </p>
                  <a
                    href={loginUrl}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-3.5 py-1.5 transition-colors"
                  >
                    <span>Sign in to highlight your rank</span>
                    <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </a>
                </div>
              ) : activeBoard?.my_opted_out ? (
                <div className="rounded-xl bg-ochre-bg/70 border border-ochre-border px-4 py-3 flex flex-wrap items-center justify-between gap-3 text-xs text-ochre-ink">
                  <span>
                    You&apos;re opted out of this leaderboard, so your standing is kept private.
                  </span>
                  <Link
                    to={withGuildQuery('/privacy', activeGuildId)}
                    className="font-semibold underline hover:opacity-80"
                  >
                    Manage Privacy Settings
                  </Link>
                </div>
              ) : activeBoard?.my_standing ? (
                <div className="rounded-xl bg-accent-soft border border-accent-border px-4 py-3.5 flex flex-wrap items-center justify-between gap-4">
                  <div className="flex flex-wrap items-center gap-4">
                    <div>
                      <p className="text-[11px] font-semibold uppercase tracking-wider text-accent-ink">
                        Your Standing
                      </p>
                      <p className="font-display text-2xl font-extrabold text-ink tabular-nums">
                        #<AnimatedNumber value={activeBoard.my_standing.rank} />
                      </p>
                    </div>
                    <div className="h-8 w-px bg-accent-border hidden sm:block" aria-hidden="true" />
                    {activeTab === 'xp' ? (
                      <div className="flex flex-wrap items-center gap-4 text-xs">
                        <div>
                          <p className="text-ink-muted">Level</p>
                          <p className="font-bold text-ink tabular-nums">
                            Lv {formatNumber(activeBoard.my_standing.level)}
                          </p>
                        </div>
                        <div>
                          <p className="text-ink-muted">
                            {isPeriodWindow ? 'Window XP' : 'Total XP'}
                          </p>
                          <p className="font-bold text-accent-ink tabular-nums">
                            {formatNumber(activeBoard.my_standing.period_xp)} XP
                          </p>
                        </div>
                      </div>
                    ) : (
                      <div className="text-xs">
                        <p className="text-ink-muted">{activeCategoryMeta.label}</p>
                        <p className="font-bold text-accent-ink tabular-nums">
                          {formatTomatoMetric(
                            activeBoard.my_standing.metric_value,
                            activeBoard.my_standing.metric_unit
                          )}
                        </p>
                      </div>
                    )}
                  </div>
                  <Link
                    to={withGuildQuery('/portal', activeGuildId)}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-card border border-accent-border text-accent-ink text-xs font-semibold px-3 py-1.5 hover:bg-hover"
                  >
                    <span>Open My Hub</span>
                    <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </Link>
                </div>
              ) : activeBoard ? (
                <div className="wlm-inset px-4 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-ink-muted">
                  <span>
                    You aren&apos;t ranked on this view yet — participate in Discord to appear here.
                  </span>
                  <Link
                    to={withGuildQuery('/portal', activeGuildId)}
                    className="font-semibold text-accent-ink hover:underline"
                  >
                    View My Hub
                  </Link>
                </div>
              ) : null}

              {/* Sub-controls: XP window switcher OR Tomato 11-category selector */}
              {activeTab === 'xp' && meta.show_xp && (
                <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    {XP_WINDOWS.map((win) => {
                      const active = xpWindow === win.id;
                      return (
                        <button
                          key={win.id}
                          type="button"
                          aria-pressed={active}
                          onClick={() => {
                            setXpWindow(win.id);
                            setXpOffset(0);
                          }}
                          className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                            active
                              ? 'bg-accent-soft border-accent-border text-accent-ink'
                              : 'bg-inset border-line text-ink-secondary hover:text-ink'
                          }`}
                        >
                          {win.label}
                        </button>
                      );
                    })}
                  </div>
                  <span className="text-xs text-ink-muted tabular-nums">
                    {formatNumber(totalRanked)} ranked{' '}
                    {totalRanked === 1 ? 'member' : 'members'}
                  </span>
                </div>
              )}

              {activeTab === 'tomato' && meta.show_tomato && (
                <div className="space-y-3 pt-1">
                  {(tomatoData?.tomato_scope_shared || meta.tomato_scope_shared) && (
                    <div className="rounded-xl bg-accent-soft/80 border border-accent-border px-3.5 py-2 text-xs text-accent-ink flex flex-wrap items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 font-semibold">
                        <GlobeAltIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                        Shared across{' '}
                        {tomatoData?.network_name || meta.network_name || 'Community Network'}
                      </span>
                      <span className="text-ink-secondary">
                        Tomato Game standings are shared across linked network servers.
                      </span>
                    </div>
                  )}
                  <div className="flex flex-wrap items-center gap-1.5">
                    {TOMATO_CATEGORIES.map((cat) => {
                      const active = tomatoCategory === cat.id;
                      return (
                        <button
                          key={cat.id}
                          type="button"
                          aria-pressed={active}
                          onClick={() => {
                            setTomatoCategory(cat.id);
                            setTomatoOffset(0);
                          }}
                          className={`inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                            active
                              ? 'bg-accent-soft border-accent-border text-accent-ink'
                              : 'bg-inset border-line text-ink-secondary hover:text-ink'
                          }`}
                        >
                          <span aria-hidden="true">{cat.emoji}</span>
                          <span>{cat.label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
            </section>

            {/* Both sub-boards hidden */}
            {visibleTabs.length === 0 ? (
              <div className="wlm-surface p-8 text-center text-sm text-ink-secondary">
                Both XP and Tomato Game leaderboards are currently hidden by this server&apos;s
                admins.
              </div>
            ) : boardError ? (
              <div
                role="alert"
                className="wlm-surface p-5 border-clay-border bg-clay-bg/40 flex flex-wrap items-center justify-between gap-3 text-sm text-clay-ink"
              >
                <span>{boardError}</span>
                <button
                  type="button"
                  onClick={loadBoard}
                  className="wlm-pressable rounded-lg bg-card border border-line px-3 py-1.5 text-xs font-semibold text-ink"
                >
                  Retry
                </button>
              </div>
            ) : boardLoading && entries.length === 0 ? (
              <div className="wlm-surface p-10 text-center space-y-2">
                <ArrowPathIcon
                  className="h-6 w-6 text-accent-ink animate-spin mx-auto"
                  aria-hidden="true"
                />
                <p className="text-xs text-ink-muted">Loading rankings...</p>
              </div>
            ) : entries.length === 0 ? (
              <div className="wlm-surface p-10 text-center space-y-1.5">
                <p className="font-display font-bold text-base text-ink">No standings yet</p>
                <p className="text-xs text-ink-muted">
                  {activeTab === 'xp'
                    ? 'No ranked members have earned XP in this time window yet.'
                    : `No players have placed on the ${activeCategoryMeta.label} board yet.`}
                </p>
              </div>
            ) : (
              <>
                {/* Top-3 Podium Cards (page 1 only) */}
                {podiumEntries.length > 0 && (
                  <section
                    aria-label="Top three standings"
                    className="grid grid-cols-1 md:grid-cols-3 gap-4"
                  >
                    {podiumEntries.map((row) => {
                      const style = podiumAccent(row.rank);
                      const pct =
                        activeTab === 'xp' && row.xp_for_next_level > 0
                          ? Math.min(
                              100,
                              Math.round((row.xp_into_level / row.xp_for_next_level) * 100)
                            )
                          : 0;
                      return (
                        <div
                          key={`podium-${activeTab}-${row.rank}`}
                          className={`wlm-surface p-4 sm:p-5 border ${style.ring} space-y-3`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span
                              className={`inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-bold border tabular-nums ${style.badge}`}
                            >
                              <span aria-hidden="true">{style.medal}</span>#{row.rank}
                            </span>
                            {row.is_self && (
                              <span className="px-2 py-0.5 rounded-full text-[11px] font-bold bg-accent text-on-accent">
                                You
                              </span>
                            )}
                          </div>

                          <div className="flex items-center gap-3 min-w-0">
                            <AvatarBadge
                              avatarUrl={row.avatar_url}
                              displayName={row.display_name}
                              size="lg"
                            />
                            <div className="min-w-0">
                              <p className="font-display font-bold text-base text-ink truncate">
                                {row.display_name}
                              </p>
                              <p className="text-xs text-ink-muted truncate">
                                {activeTab === 'xp' ? `Level ${formatNumber(row.level)}` : row.title}
                              </p>
                            </div>
                          </div>

                          {activeTab === 'xp' ? (
                            <div className="space-y-1.5 pt-1">
                              <div className="flex items-baseline justify-between text-xs">
                                <span className="font-bold text-accent-ink tabular-nums">
                                  {formatNumber(isPeriodWindow ? row.period_xp : row.total_xp)} XP
                                </span>
                                <span className="text-[11px] text-ink-muted tabular-nums">
                                  {pct}% to Lv {row.level + 1}
                                </span>
                              </div>
                              <div className="h-1.5 w-full rounded-full bg-inset overflow-hidden">
                                <div
                                  className="h-full rounded-full bg-accent"
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                            </div>
                          ) : (
                            <div className="pt-1 flex items-baseline justify-between">
                              <span className="font-display text-lg font-extrabold text-accent-ink tabular-nums">
                                {formatTomatoMetric(row.metric_value, row.metric_unit)}
                              </span>
                              <span className="text-[11px] text-ink-muted tabular-nums">
                                {formatNumber(row.coins)} coins
                              </span>
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </section>
                )}

                {/* Paginated Standings Table */}
                <section className="wlm-surface overflow-hidden">
                  <div className="px-5 py-3.5 border-b border-line flex flex-wrap items-center justify-between gap-2 text-xs">
                    <span className="font-semibold text-ink">
                      {activeTab === 'xp'
                        ? `XP Rankings · ${XP_WINDOWS.find((w) => w.id === xpWindow)?.label}`
                        : `Tomato Game · ${activeCategoryMeta.label}`}
                    </span>
                    <span className="text-ink-muted tabular-nums">
                      Showing {formatNumber(activeOffset + 1)}–
                      {formatNumber(Math.min(activeOffset + entries.length, totalRanked))} of{' '}
                      {formatNumber(totalRanked)}
                    </span>
                  </div>

                  <div className="overflow-x-auto">
                    {activeTab === 'xp' ? (
                      <table className="w-full text-left text-sm">
                        <thead className="bg-inset/70 text-[11px] uppercase tracking-wider text-ink-muted border-b border-line">
                          <tr>
                            <th className="py-3 px-4 w-16">Rank</th>
                            <th className="py-3 px-4">Member</th>
                            <th className="py-3 px-4">Level Progress</th>
                            {isPeriodWindow && <th className="py-3 px-4 text-right">Window XP</th>}
                            <th className="py-3 px-4 text-right">Total XP</th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-line">
                          {entries.map((row) => {
                            const pct =
                              row.xp_for_next_level > 0
                                ? Math.min(
                                    100,
                                    Math.round((row.xp_into_level / row.xp_for_next_level) * 100)
                                  )
                                : 0;
                            return (
                              <tr
                                key={`xp-${activeGuildId}-${xpWindow}-${row.rank}`}
                                className={
                                  row.is_self
                                    ? 'bg-accent-soft/60'
                                    : 'hover:bg-hover/60 transition-colors'
                                }
                              >
                                <td className="py-3 px-4 font-display font-bold text-ink-secondary tabular-nums">
                                  #{row.rank}
                                </td>
                                <td className="py-3 px-4">
                                  <div className="flex items-center gap-2.5 min-w-0">
                                    <AvatarBadge
                                      avatarUrl={row.avatar_url}
                                      displayName={row.display_name}
                                    />
                                    <span className="font-semibold text-ink truncate max-w-[220px]">
                                      {row.display_name}
                                    </span>
                                    {row.is_self && (
                                      <span className="px-2 py-0.5 rounded-full text-[10px] font-bold bg-accent text-on-accent shrink-0">
                                        You
                                      </span>
                                    )}
                                  </div>
                                </td>
                                <td className="py-3 px-4 min-w-[160px]">
                                  <div className="flex items-center justify-between text-xs mb-1">
                                    <span className="font-semibold text-ink tabular-nums">
                                      Lv {formatNumber(row.level)}
                                    </span>
                                    <span className="text-[11px] text-ink-muted tabular-nums">
                                      {pct}%
                                    </span>
                                  </div>
                                  <div className="h-1.5 w-full rounded-full bg-inset overflow-hidden">
                                    <div
                                      className="h-full rounded-full bg-accent"
                                      style={{ width: `${pct}%` }}
                                    />
                                  </div>
                                </td>
                                {isPeriodWindow && (
                                  <td className="py-3 px-4 text-right font-bold text-accent-ink tabular-nums whitespace-nowrap">
                                    +{formatNumber(row.period_xp)}
                                  </td>
                                )}
                                <td className="py-3 px-4 text-right font-semibold text-ink tabular-nums whitespace-nowrap">
                                  {formatNumber(row.total_xp)}
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    ) : (
                      <table className="w-full text-left text-sm">
                        <thead className="bg-inset/70 text-[11px] uppercase tracking-wider text-ink-muted border-b border-line">
                          <tr>
                            <th className="py-3 px-4 w-16">Rank</th>
                            <th className="py-3 px-4">Player</th>
                            <th className="py-3 px-4">{activeCategoryMeta.label}</th>
                            <th className="py-3 px-4 text-right hidden sm:table-cell">Coins</th>
                            <th className="py-3 px-4 text-right hidden md:table-cell">Duels</th>
                            <th className="py-3 px-4 text-right hidden md:table-cell">
                              Best Reflex
                            </th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-line">
                          {entries.map((row) => (
                            <tr
                              key={`tomato-${activeGuildId}-${tomatoCategory}-${row.rank}`}
                              className={
                                row.is_self
                                  ? 'bg-accent-soft/60'
                                  : 'hover:bg-hover/60 transition-colors'
                              }
                            >
                              <td className="py-3 px-4 font-display font-bold text-ink-secondary tabular-nums">
                                #{row.rank}
                              </td>
                              <td className="py-3 px-4">
                                <div className="flex items-center gap-2.5 min-w-0">
                                  <AvatarBadge
                                    avatarUrl={row.avatar_url}
                                    displayName={row.display_name}
                                  />
                                  <div className="min-w-0">
                                    <div className="flex items-center gap-1.5">
                                      <span className="font-semibold text-ink truncate max-w-[180px]">
                                        {row.display_name}
                                      </span>
                                      {row.is_self && (
                                        <span className="px-2 py-0.5 rounded-full text-[10px] font-bold bg-accent text-on-accent shrink-0">
                                          You
                                        </span>
                                      )}
                                    </div>
                                    <p className="text-[11px] text-ink-muted truncate">
                                      {row.title}
                                    </p>
                                  </div>
                                </div>
                              </td>
                              <td className="py-3 px-4 font-bold text-accent-ink tabular-nums whitespace-nowrap">
                                {formatTomatoMetric(row.metric_value, row.metric_unit)}
                              </td>
                              <td className="py-3 px-4 text-right text-xs font-semibold text-ochre-ink tabular-nums whitespace-nowrap hidden sm:table-cell">
                                {formatNumber(row.coins)}
                              </td>
                              <td className="py-3 px-4 text-right text-xs text-ink-secondary tabular-nums whitespace-nowrap hidden md:table-cell">
                                {formatNumber(row.duels_won)}W / {formatNumber(row.duels_lost)}L
                              </td>
                              <td className="py-3 px-4 text-right text-xs text-ink-muted tabular-nums whitespace-nowrap hidden md:table-cell">
                                {row.fastest_dodge_ms
                                  ? `${formatNumber(row.fastest_dodge_ms)} ms`
                                  : '—'}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    )}
                  </div>

                  {totalRanked > PAGE_SIZE && (
                    <div className="px-5 py-3 border-t border-line bg-inset/40 flex items-center justify-between text-xs">
                      <button
                        type="button"
                        disabled={activeOffset === 0 || boardLoading}
                        onClick={() => setActiveOffset((o) => Math.max(0, o - PAGE_SIZE))}
                        className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg border border-line bg-card text-ink font-semibold disabled:opacity-40"
                      >
                        <ChevronLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Previous
                      </button>
                      <span className="text-ink-muted tabular-nums">
                        Page {Math.floor(activeOffset / PAGE_SIZE) + 1} of{' '}
                        {Math.max(1, Math.ceil(totalRanked / PAGE_SIZE))}
                      </span>
                      <button
                        type="button"
                        disabled={activeOffset + PAGE_SIZE >= totalRanked || boardLoading}
                        onClick={() => setActiveOffset((o) => o + PAGE_SIZE)}
                        className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg border border-line bg-card text-ink font-semibold disabled:opacity-40"
                      >
                        Next
                        <ChevronRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    </div>
                  )}
                </section>
              </>
            )}
          </motion.div>
        ) : null}
      </div>
    </div>
  );
}
