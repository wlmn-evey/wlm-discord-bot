import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  ArrowRightIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  GlobeAltIcon,
  HomeIcon,
  LockClosedIcon,
  ServerStackIcon,
  TrophyIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, isPortalGuildId, portalGuildId, withGuildQuery } from '../api';
import { useScrollSpy } from '../hooks/useScrollSpy';
import MemberAtlasShell from '../components/MemberAtlasShell';
import AnimatedNumber from '../components/AnimatedNumber';
import ChapterSpine from '../components/synthesis/ChapterSpine';
import { formatNumber } from '../utils/format';

const PAGE_SIZE = 25;

const XP_WINDOWS = [
  { id: 'all_time', label: 'ALL TIME' },
  { id: '7d', label: '7D' },
  { id: '30d', label: '30D' },
];

const TOMATO_CATEGORIES = [
  { id: 'thrown', label: 'Most Thrown' },
  { id: 'landed', label: 'Most Landed' },
  { id: 'dodged', label: 'Most Dodged' },
  { id: 'coins', label: 'Richest Coins' },
  { id: 'perfect_catches', label: 'Perfect Catches' },
  { id: 'best_hit_streak', label: 'Best Hit Streak' },
  { id: 'duels_won', label: 'Duel Wins' },
  { id: 'fastest_reflex', label: 'Fastest Reflex' },
  { id: 'basil_given', label: 'Most Basil Gifted' },
  { id: 'caprese_plated', label: 'Most Caprese Plated' },
  { id: 'times_hit', label: 'Most Splat Hits' },
];

const LB_SECTION_IDS = ['lb-podium', 'lb-ledger', 'lb-trust'];

function formatTomatoMetric(value, unit) {
  if (unit === 'ms') return `${formatNumber(value)} ms`;
  return `${formatNumber(value)} ${unit}`;
}

function AvatarBadge({ avatarUrl, displayName, size = 'md', onLagoon = false }) {
  const dim = size === 'lg' ? 'h-12 w-12 text-base' : 'h-8 w-8 text-xs';
  if (avatarUrl) {
    return (
      <img
        src={avatarUrl}
        alt={displayName}
        className={`${dim} rounded-xl object-cover border shrink-0 ${
          onLagoon ? 'border-band-lagoon-line' : 'border-line'
        }`}
      />
    );
  }
  return (
    <div
      aria-hidden="true"
      className={`${dim} rounded-xl font-atlas font-bold flex items-center justify-center shrink-0 border ${
        onLagoon
          ? 'bg-band-lagoon-surface border-band-lagoon-line text-band-lagoon-ink'
          : 'bg-accent-soft border-accent-border text-accent-ink'
      }`}
    >
      {(displayName || '?').slice(0, 1).toUpperCase()}
    </div>
  );
}

export default function PublicLeaderboard() {
  const [searchParams, setSearchParams] = useSearchParams();
  const urlGuildId = portalGuildId(searchParams);
  const invalidServer = urlGuildId !== null && !isPortalGuildId(urlGuildId);
  const urlTab = searchParams.get('tab') === 'tomato' ? 'tomato' : 'xp';

  const [guilds, setGuilds] = useState([]);
  const [guildsLoaded, setGuildsLoaded] = useState(false);
  const [guildsError, setGuildsError] = useState(null);

  const [metaState, setMetaState] = useState(null);
  const [metaLoading, setMetaLoading] = useState(false);
  const [metaError, setMetaError] = useState(null);

  const [metaRevision, setMetaRevision] = useState(0);
  const [guildsRevision, setGuildsRevision] = useState(0);
  const [defaultGuildId, setDefaultGuildId] = useState(null);
  const [xpWindow, setXpWindow] = useState('all_time');
  const [xpOffset, setXpOffset] = useState(0);
  const [tomatoCategory, setTomatoCategory] = useState('thrown');
  const [tomatoOffset, setTomatoOffset] = useState(0);

  const [boardResult, setBoardResult] = useState(null);
  const [boardLoading, setBoardLoading] = useState(false);
  const [boardError, setBoardError] = useState(null);

  const boardSeqRef = useRef(0);
  const boardAbortRef = useRef(null);

  const { activeId: activeSection, jumpTo: jumpToSection } = useScrollSpy(LB_SECTION_IDS, {
    offsetPx: 140,
  });

  useEffect(() => {
    document.title = 'Community Leaderboards · WLMN';
  }, []);

  // A slow list response must not replace a server or tab chosen in the meantime.
  useEffect(() => {
    const controller = new AbortController();
    setGuildsError(null);
    setGuildsLoaded(false);
    apiFetch('/api/public/leaderboard/guilds', {
      suppressUnauthorized: true,
      signal: controller.signal,
    })
      .then((res) => {
        if (controller.signal.aborted) return;
        if (!Array.isArray(res?.guilds) || res.guilds.some((g) => !isPortalGuildId(g?.guild_id))) {
          throw new Error('Could not confirm the list of public leaderboard servers.');
        }
        const list = res.guilds;
        const primary = list.find((g) => g.guild_id === res?.primary_guild_id) || list[0];
        setGuilds(list);
        setDefaultGuildId(primary?.guild_id ?? null);
      })
      .catch((err) => {
        if (!controller.signal.aborted) {
          setGuildsError(err.message || 'Could not load public leaderboard servers.');
        }
      })
      .finally(() => {
        if (!controller.signal.aborted) setGuildsLoaded(true);
      });
    return () => controller.abort();
  }, [guildsRevision]);

  useEffect(() => {
    if (urlGuildId !== null || !defaultGuildId) return;
    const next = new URLSearchParams(searchParams);
    next.set('guild_id', defaultGuildId);
    setSearchParams(next, { replace: true });
  }, [defaultGuildId, searchParams, setSearchParams, urlGuildId]);

  const activeGuildId = invalidServer ? null : urlGuildId ?? defaultGuildId;
  const unlistedServer = !guilds.some((g) => g.guild_id === activeGuildId);
  const otherServer = guilds.find((g) => g.guild_id !== activeGuildId);
  const meta = metaState?.guild_id === activeGuildId ? metaState : null;

  const activeTab = meta?.show_tomato && !meta.show_xp
    ? 'tomato'
    : meta?.show_xp && !meta.show_tomato ? 'xp' : urlTab;
  const activeOffset = activeTab === 'xp' ? xpOffset : tomatoOffset;
  const activeFilter = activeTab === 'xp' ? xpWindow : tomatoCategory;
  const boardKey = [activeGuildId, activeTab, activeFilter, activeOffset].join('/');
  const activeBoard = boardResult?.key === boardKey ? boardResult.data : null;

  const handleSelectGuild = (gid) => {
    const next = new URLSearchParams(searchParams);
    if (gid) next.set('guild_id', gid);
    else next.delete('guild_id');
    setSearchParams(next, { replace: false });
  };

  const handleSelectTab = (tab) => {
    const next = new URLSearchParams(searchParams);
    if (tab === 'tomato') next.set('tab', 'tomato');
    else next.delete('tab');
    setSearchParams(next, { replace: true });
  };

  // 2. Load server leaderboard metadata whenever activeGuildId changes
  useEffect(() => {
    if (boardAbortRef.current) {
      boardAbortRef.current.abort();
      boardAbortRef.current = null;
    }
    boardSeqRef.current += 1;

    setMetaState(null);
    setMetaError(null);
    setBoardResult(null);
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
        if (res?.guild_id !== activeGuildId) {
          throw new Error('Could not confirm which server these standings belong to.');
        }
        setMetaState(res);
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
  }, [activeGuildId, metaRevision]);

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
      const params = new URLSearchParams({
        [activeTab === 'xp' ? 'window' : 'category']: activeFilter,
        limit: String(PAGE_SIZE),
        offset: String(activeOffset),
      });
      const res = await apiFetch('/api/public/leaderboard/' + activeTab + '?' + params, {
        suppressUnauthorized: true,
        guildId: activeGuildId,
        signal: controller.signal,
      });
      if (seq !== boardSeqRef.current || controller.signal.aborted) return;
      if (!Array.isArray(res?.entries) || res.guild_id !== activeGuildId) {
        throw new Error('Could not confirm the standings for this server.');
      }
      setBoardResult({ key: boardKey, data: res });
    } catch (err) {
      if (err?.name === 'AbortError' || seq !== boardSeqRef.current) return;
      setBoardError(err.message || 'Could not load leaderboard entries.');
    } finally {
      if (seq === boardSeqRef.current) setBoardLoading(false);
    }
  }, [activeGuildId, meta, activeTab, activeFilter, activeOffset, boardKey]);

  useEffect(() => {
    loadBoard();
    return () => {
      if (boardAbortRef.current) boardAbortRef.current.abort();
    };
  }, [loadBoard]);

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
    ...(meta?.show_xp ? [{ id: 'xp', label: 'XP & Levels' }] : []),
    ...(meta?.show_tomato ? [{ id: 'tomato', label: 'Tomato Game 2.0' }] : []),
  ];

  const entries = useMemo(() => activeBoard?.entries || [], [activeBoard]);
  const podiumEntries = activeOffset === 0 ? entries.slice(0, 3) : [];
  const totalRanked = activeBoard?.total_ranked || 0;
  const isPeriodWindow = xpWindow !== 'all_time';
  const isTomato = activeTab === 'tomato';

  const { maxTomatoMetric, minTomatoMetric } = useMemo(() => {
    if (!isTomato || entries.length === 0) {
      return { maxTomatoMetric: 1, minTomatoMetric: 1 };
    }
    const positiveValues = entries.map((r) => Number(r.metric_value) || 0).filter((v) => v > 0);
    if (positiveValues.length === 0) {
      return { maxTomatoMetric: 1, minTomatoMetric: 1 };
    }
    return {
      maxTomatoMetric: Math.max(...positiveValues),
      minTomatoMetric: Math.min(...positiveValues),
    };
  }, [isTomato, entries]);

  const chapters = useMemo(
    () => [
      {
        id: 'lb-podium',
        numeral: 'I',
        label: isTomato ? 'Tomato Podium' : 'XP Podium',
        shortLabel: 'Podium',
        meta: isTomato
          ? activeCategoryMeta.label
          : XP_WINDOWS.find((w) => w.id === xpWindow)?.label || 'ALL TIME',
      },
      {
        id: 'lb-ledger',
        numeral: 'II',
        label: 'Full Standings',
        shortLabel: 'Standings',
        meta: activeBoard ? `${formatNumber(totalRanked)} ranked` : '',
      },
      {
        id: 'lb-trust',
        numeral: 'III',
        label: 'Privacy & Hub',
        shortLabel: 'Privacy',
        meta: 'Opt-in controls',
      },
    ],
    [isTomato, activeCategoryMeta.label, xpWindow, totalRanked, activeBoard]
  );

  return (
    <MemberAtlasShell
      activePortal="leaderboard"
      selectedGuildId={activeGuildId}
      contentClassName="max-w-none"
    >
      {/* Server selector strip */}
      {guildsLoaded && guilds.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-3 bg-card border border-line rounded-2xl px-4 py-2.5">
            <div className="flex items-center gap-2.5 min-w-0 text-xs">
              {meta?.icon_url ? (
                <img
                  src={meta.icon_url}
                  alt=""
                  className="h-6 w-6 rounded-lg object-cover border border-line shrink-0"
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

            {(guilds.length > 1 || unlistedServer) && (
              <select
                aria-label="Select community server leaderboard"
                value={activeGuildId || ''}
                onChange={(e) => handleSelectGuild(e.target.value)}
                className="rounded-lg bg-canvas border border-line px-3 py-1.5 text-xs font-medium text-ink focus:border-accent w-full max-w-full sm:w-auto sm:max-w-xs"
              >
                {unlistedServer && (
                  <option value={activeGuildId || ''} disabled>
                    {meta?.guild_name || 'Choose a server'}
                  </option>
                )}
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
              onClick={() => setGuildsRevision((v) => v + 1)}
              className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card border border-line text-ink"
            >
              Try Again
            </button>
          </div>
        )}

        {/* Empty state: no opted-in servers */}
        {invalidServer ? (
          <div role="alert" className="rounded-2xl border border-clay-border bg-clay-bg p-5 text-sm text-clay-ink flex flex-wrap gap-3 items-center justify-between">
            This link does not identify a single Discord server.
            <button
              type="button"
              onClick={() => handleSelectGuild(null)}
              className="wlm-pressable rounded-lg bg-card border border-line px-3 py-2 font-semibold text-ink"
            >
              View available servers
            </button>
          </div>
        ) : guildsLoaded && !guildsError && guilds.length === 0 && !urlGuildId ? (
          <section className="border border-line rounded-2xl overflow-hidden bg-card p-8 text-center space-y-4">
            <TrophyIcon className="h-7 w-7 text-accent-ink mx-auto" aria-hidden="true" />
            <div className="max-w-md mx-auto space-y-1.5">
              <h1 className="font-atlas text-2xl font-extrabold text-ink">
                Public Leaderboards Are Not Enabled Yet
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Public web leaderboards are opt-in per server. Admins can enable them anytime from{' '}
                <strong>Community &amp; Games</strong> in the Staff Console.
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
                className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-canvas hover:bg-hover text-ink text-xs font-semibold px-4 py-2.5"
              >
                Staff Community Settings
              </Link>
            </div>
          </section>
        ) : (!guildsLoaded || metaLoading || activeGuildId) && !meta && !metaError ? (
          <div
            role="status"
            aria-label="Loading community leaderboard"
            className="border border-line rounded-2xl overflow-hidden divide-y divide-line"
          >
            <div className="wlm-band-lagoon p-6 sm:p-8 space-y-4">
              <div className="h-7 w-64 rounded bg-band-lagoon-surface" />
              <div className="grid grid-cols-1 md:grid-cols-3 gap-4 pt-2">
                <div className="h-24 rounded bg-band-lagoon-surface" />
                <div className="h-24 rounded bg-band-lagoon-surface" />
                <div className="h-24 rounded bg-band-lagoon-surface" />
              </div>
            </div>
            <div className="bg-card p-6 space-y-3">
              <div className="wlm-skeleton h-10 w-full" />
              <div className="wlm-skeleton h-10 w-full" />
              <div className="wlm-skeleton h-10 w-full" />
            </div>
          </div>
        ) : metaError ? (
          <div
            role="alert"
            className="rounded-2xl border border-clay-border bg-clay-bg p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
          >
            <span>{metaError}</span>
            <button
              type="button"
              onClick={() => setMetaRevision((v) => v + 1)}
              className="wlm-pressable rounded-lg bg-card border border-line px-3 py-2 font-semibold text-ink"
            >
              Retry
            </button>
          </div>
        ) : meta && !meta.enabled ? (
          <section className="border border-line rounded-2xl bg-card p-8 text-center space-y-4">
            <LockClosedIcon className="h-7 w-7 text-ochre-ink mx-auto" aria-hidden="true" />
            <div className="max-w-md mx-auto space-y-1.5">
              <h1 className="font-atlas text-2xl font-extrabold text-ink">
                Public Leaderboards Are Off for {meta.guild_name}
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                This server keeps web leaderboards private. Members can still review personal stats
                in the Member Hub.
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
              {otherServer && (
                <button
                  type="button"
                  onClick={() => handleSelectGuild(otherServer.guild_id)}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-canvas hover:bg-hover text-ink text-xs font-semibold px-4 py-2.5"
                >
                  Browse {otherServer.name}
                </button>
              )}
            </div>
          </section>
        ) : meta && meta.enabled ? (
          <div className="flex flex-col lg:flex-row gap-6 items-start">
            <ChapterSpine
              brandEyebrow="WLMN"
              brandTitle="RANKS"
              chapters={chapters}
              activeId={activeSection}
              onSelect={jumpToSection}
              footer={<span>Opted-out members are excluded automatically.</span>}
            />

            <div className="flex-1 min-w-0 w-full border border-line rounded-2xl overflow-hidden divide-y divide-line">
              {/* ============================================================
                  BAND I: ART-DIRECTED HEADER, CONTROLS & TOP-3 PODIUM
                  Deep Lagoon Slate for XP; Sunlit Apricot for Tomato Game 2.0
                 ============================================================ */}
              <section
                id="lb-podium"
                className={`${isTomato ? 'wlm-band-apricot' : 'wlm-band-lagoon'} p-5 sm:p-7 space-y-6`}
              >
                {/* Header & Board Switcher */}
                <div
                  className={`flex flex-wrap items-start justify-between gap-4 pb-5 border-b ${
                    isTomato ? 'border-band-apricot-line' : 'border-band-lagoon-line/70'
                  }`}
                >
                  <div className="space-y-1 min-w-0">
                    <p
                      className={`font-mono text-xs uppercase tracking-[0.12em] ${
                        isTomato ? 'text-band-apricot-muted' : 'text-band-lagoon-muted'
                      }`}
                    >
                      {meta.guild_name} · Community Standings
                    </p>
                    <h1
                      className={`font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight ${
                        isTomato ? 'text-band-apricot-ink' : 'text-band-lagoon-ink'
                      }`}
                    >
                      {isTomato ? `Tomato Game 2.0: ${activeCategoryMeta.label}` : 'XP & Level Leaderboards'}
                    </h1>
                  </div>

                  {visibleTabs.length > 0 && (
                    <div
                      role="group"
                      aria-label="Leaderboard category"
                      className={`inline-flex items-center rounded-full border p-0.5 text-xs ${
                        isTomato
                          ? 'border-band-apricot-line bg-band-apricot-surface'
                          : 'border-band-lagoon-line bg-band-lagoon-surface'
                      }`}
                    >
                      {visibleTabs.map((tab) => {
                        const active = activeTab === tab.id;
                        return (
                          <button
                            key={tab.id}
                            type="button"
                            aria-pressed={active}
                            onClick={() => handleSelectTab(tab.id)}
                            className={`px-3.5 py-1.5 rounded-full font-semibold transition-colors ${
                              active
                                ? isTomato
                                  ? 'bg-band-apricot-fill text-on-accent'
                                  : 'bg-band-lagoon-ink text-band-lagoon'
                                : isTomato
                                  ? 'text-band-apricot-muted hover:text-band-apricot-ink'
                                  : 'text-band-lagoon-muted hover:text-band-lagoon-ink'
                            }`}
                          >
                            {tab.label}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>

                {/* Personal Standing Strip (inline, no floating box) */}
                {!meta.signed_in ? (
                  <div
                    className={`flex flex-wrap items-center justify-between gap-3 py-2.5 px-4 rounded-xl border text-xs ${
                      isTomato
                        ? 'border-band-apricot-line bg-band-apricot-surface text-band-apricot-ink'
                        : 'border-band-lagoon-line bg-band-lagoon-surface text-band-lagoon-ink'
                    }`}
                  >
                    <span>
                      Sign in with Discord to highlight your own rank and open your Member Hub.
                    </span>
                    <a
                      href={loginUrl}
                      className={`wlm-pressable inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 font-semibold ${
                        isTomato
                          ? 'bg-band-apricot-fill text-on-accent'
                          : 'bg-band-lagoon-ink text-band-lagoon'
                      }`}
                    >
                      <span>Sign in to highlight rank</span>
                      <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    </a>
                  </div>
                ) : activeBoard?.my_opted_out ? (
                  <div className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-2.5 flex flex-wrap items-center justify-between gap-3 text-xs text-ochre-ink">
                    <span>
                      You are opted out of this leaderboard, so your standing stays private.
                    </span>
                    <Link
                      to={withGuildQuery('/privacy', activeGuildId)}
                      className="font-semibold underline"
                    >
                      Manage Privacy Settings
                    </Link>
                  </div>
                ) : activeBoard?.my_standing ? (
                  <div
                    className={`flex flex-wrap items-center justify-between gap-4 py-3 px-4 rounded-xl border ${
                      isTomato
                        ? 'border-band-apricot-ink/30 bg-band-apricot-surface text-band-apricot-ink'
                        : 'border-band-lagoon-accent/50 bg-band-lagoon-surface text-band-lagoon-ink'
                    }`}
                  >
                    <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 tabular-nums">
                      <span
                        className={`font-mono text-xs font-bold uppercase tracking-wider ${
                          isTomato ? 'text-band-apricot-muted' : 'text-band-lagoon-muted'
                        }`}
                      >
                        Your Standing
                      </span>
                      <span className="font-atlas text-2xl font-extrabold">
                        #<AnimatedNumber value={activeBoard.my_standing.rank} />
                      </span>
                      {activeTab === 'xp' ? (
                        <span className="font-mono text-xs text-band-lagoon-accent font-semibold">
                          Lv {formatNumber(activeBoard.my_standing.level)} ·{' '}
                          {formatNumber(activeBoard.my_standing.period_xp)} XP
                        </span>
                      ) : (
                        <span className="font-mono text-xs text-band-apricot-accent font-semibold">
                          {formatTomatoMetric(
                            activeBoard.my_standing.metric_value,
                            activeBoard.my_standing.metric_unit
                          )}
                        </span>
                      )}
                    </div>
                    <Link
                      to={withGuildQuery('/portal', activeGuildId)}
                      className={`inline-flex items-center gap-1 text-xs font-semibold hover:underline ${
                        isTomato ? 'text-band-apricot-accent' : 'text-band-lagoon-accent'
                      }`}
                    >
                      Open My Hub
                      <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    </Link>
                  </div>
                ) : activeBoard ? (
                  <p
                    className={`text-xs ${
                      isTomato ? 'text-band-apricot-muted' : 'text-band-lagoon-muted'
                    }`}
                  >
                    You are not ranked on this view yet. Participate in Discord to appear here.
                  </p>
                ) : null}

                {/* Sub-controls: XP timeframe OR 11 Tomato categories */}
                {activeTab === 'xp' && meta.show_xp && (
                  <div className="flex flex-wrap items-center justify-between gap-3">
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
                            className={`px-3 py-1 rounded-full font-mono text-xs font-semibold border transition-colors ${
                              active
                                ? 'bg-band-lagoon-ink text-band-lagoon border-band-lagoon-ink'
                                : 'bg-band-lagoon-surface border-band-lagoon-line text-band-lagoon-muted hover:text-band-lagoon-ink'
                            }`}
                          >
                            {win.label}
                          </button>
                        );
                      })}
                    </div>
                    <span className="font-mono text-xs text-band-lagoon-muted tabular-nums">
                      {formatNumber(totalRanked)} ranked {totalRanked === 1 ? 'member' : 'members'}
                    </span>
                  </div>
                )}

                {activeTab === 'tomato' && meta.show_tomato && (
                  <div className="space-y-3">
                    {(activeBoard?.tomato_scope_shared ||
                      meta.tomato_scope_shared ||
                      meta.share_tomato_economy) && (
                      <div className="flex flex-wrap items-center gap-2 text-xs text-band-apricot-accent font-semibold">
                        <GlobeAltIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span>
                          Shared across{' '}
                          {activeBoard?.network_name || meta.network_name || 'Community Network'}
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
                            className={`px-3 py-1 rounded-full text-xs font-semibold border transition-colors ${
                              active
                                ? 'bg-band-apricot-fill text-on-accent border-band-apricot-fill'
                                : 'bg-band-apricot-surface border-band-apricot-line text-band-apricot-ink hover:border-band-apricot-ink/50'
                            }`}
                          >
                            {cat.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {/* Asymmetric Hairline Top-3 Podium (page 1 only) */}
                {podiumEntries.length > 0 && (
                  <div
                    aria-label="Top three standings"
                    className={`grid grid-cols-1 md:grid-cols-3 divide-y md:divide-y-0 md:divide-x border-t pt-5 ${
                      isTomato
                        ? 'divide-band-apricot-line border-band-apricot-line'
                        : 'divide-band-lagoon-line/70 border-band-lagoon-line/70'
                    }`}
                  >
                    {podiumEntries.map((row, idx) => {
                      const pct =
                        activeTab === 'xp' && row.xp_for_next_level > 0
                          ? Math.min(
                              100,
                              Math.round((row.xp_into_level / row.xp_for_next_level) * 100)
                            )
                          : 0;
                      const isFirst = row.rank === 1;
                      return (
                        <div
                          key={`podium-${activeTab}-${row.rank}`}
                          className={`py-4 md:py-0 ${
                            idx === 0
                              ? 'md:pr-5'
                              : idx === 1
                                ? 'md:px-5'
                                : 'md:pl-5'
                          } space-y-3`}
                        >
                          <div className="flex items-baseline justify-between gap-2">
                            <span
                              className={`font-mono font-extrabold tabular-nums ${
                                isFirst
                                  ? isTomato
                                    ? 'text-2xl text-band-apricot-accent'
                                    : 'text-2xl text-band-lagoon-warm'
                                  : isTomato
                                    ? 'text-lg text-band-apricot-muted'
                                    : 'text-lg text-band-lagoon-muted'
                              }`}
                            >
                              #{String(row.rank).padStart(2, '0')}
                            </span>
                            {row.is_self && (
                              <span
                                className={`px-2 py-0.5 rounded-full font-mono text-[11px] font-bold ${
                                  isTomato
                                    ? 'bg-band-apricot-fill text-on-accent'
                                    : 'bg-band-lagoon-ink text-band-lagoon'
                                }`}
                              >
                                YOU
                              </span>
                            )}
                          </div>

                          <div className="flex items-center gap-3 min-w-0">
                            <AvatarBadge
                              avatarUrl={row.avatar_url}
                              displayName={row.display_name}
                              size="lg"
                              onLagoon={!isTomato}
                            />
                            <div className="min-w-0">
                              <p
                                className={`font-atlas font-bold text-base truncate ${
                                  isTomato ? 'text-band-apricot-ink' : 'text-band-lagoon-ink'
                                }`}
                              >
                                {row.display_name}
                              </p>
                              <p
                                className={`text-xs truncate ${
                                  isTomato ? 'text-band-apricot-muted' : 'text-band-lagoon-muted'
                                }`}
                              >
                                {activeTab === 'xp' ? `Level ${formatNumber(row.level)}` : row.title}
                              </p>
                            </div>
                          </div>

                          {activeTab === 'xp' ? (
                            <div className="space-y-1.5">
                              <div className="flex items-baseline justify-between text-xs tabular-nums">
                                <span className="font-mono font-bold text-band-lagoon-accent">
                                  {formatNumber(isPeriodWindow ? row.period_xp : row.total_xp)} XP
                                </span>
                                <span className="font-mono text-[11px] text-band-lagoon-muted">
                                  {pct}% to Lv {row.level + 1}
                                </span>
                              </div>
                              <div className="h-1.5 w-full rounded-full bg-band-lagoon-surface overflow-hidden">
                                <div
                                  className="h-full rounded-full bg-band-lagoon-ink"
                                  style={{ width: `${pct}%` }}
                                />
                              </div>
                            </div>
                          ) : (
                            <div className="flex items-baseline justify-between gap-2 tabular-nums">
                              <span className="font-atlas text-lg font-extrabold text-band-apricot-accent">
                                {formatTomatoMetric(row.metric_value, row.metric_unit)}
                              </span>
                              <span className="font-mono text-xs text-band-apricot-muted">
                                {formatNumber(row.coins)} coins
                              </span>
                            </div>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </section>

              {/* ============================================================
                  BAND II: WARM RAG-PAPER FULL STANDINGS HAIRLINE LEDGER
                 ============================================================ */}
              <section id="lb-ledger" className="bg-card">
                <div className="px-5 sm:px-7 py-3.5 border-b border-line bg-canvas/70 flex flex-wrap items-center justify-between gap-2 text-xs">
                  <span className="font-atlas font-extrabold uppercase tracking-[0.08em] text-ink">
                    {activeTab === 'xp'
                      ? `XP Standings · ${XP_WINDOWS.find((w) => w.id === xpWindow)?.label}`
                      : `Tomato Standings · ${activeCategoryMeta.label}`}
                  </span>
                  {totalRanked > 0 && entries.length > 0 && (
                    <span className="font-mono text-ink-muted tabular-nums">
                      Showing {formatNumber(activeOffset + 1)} to{' '}
                      {formatNumber(Math.min(activeOffset + entries.length, totalRanked))} of{' '}
                      {formatNumber(totalRanked)}
                    </span>
                  )}
                </div>

                {visibleTabs.length === 0 ? (
                  <div className="p-8 text-center text-sm text-ink-secondary">
                    Both XP and Tomato Game leaderboards are currently hidden by server admins.
                  </div>
                ) : boardError ? (
                  <div
                    role="alert"
                    className="p-5 bg-clay-bg flex flex-wrap items-center justify-between gap-3 text-sm text-clay-ink"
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
                ) : !activeBoard ? (
                  <div role="status" aria-label="Loading standings" className="p-6 space-y-3">
                    <div className="wlm-skeleton h-10 w-full" />
                    <div className="wlm-skeleton h-10 w-full" />
                    <div className="wlm-skeleton h-10 w-full" />
                  </div>
                ) : entries.length === 0 && activeOffset > 0 ? (
                  <div className="p-8 text-center space-y-3">
                    <p>This page no longer has any standings.</p>
                    <button
                      type="button"
                      onClick={() => setActiveOffset(0)}
                      className="wlm-pressable rounded-lg bg-card border border-line px-3 py-2 text-sm font-semibold text-ink"
                    >
                      Back to first page
                    </button>
                  </div>
                ) : entries.length === 0 ? (
                  <div className="p-10 text-center space-y-1.5">
                    <p className="font-atlas font-bold text-base text-ink">No standings yet</p>
                    <p className="text-xs text-ink-muted">
                      {activeTab === 'xp'
                        ? 'No ranked members have earned XP in this time window yet.'
                        : `No players have placed on the ${activeCategoryMeta.label} board yet.`}
                    </p>
                  </div>
                ) : (
                  <>
                    <div className="overflow-x-auto">
                      {activeTab === 'xp' ? (
                        <table className="w-full text-left text-sm">
                          <thead className="bg-canvas/70 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                            <tr>
                              <th className="py-3 px-5 w-20">Rank</th>
                              <th className="py-3 px-4">Member</th>
                              <th className="py-3 px-4">Level Progress</th>
                              {isPeriodWindow && <th className="py-3 px-4 text-right">Window XP</th>}
                              <th className="py-3 px-5 text-right">Total XP</th>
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
                                      ? 'bg-accent-soft/65'
                                      : 'hover:bg-hover/60 transition-colors'
                                  }
                                >
                                  <td className="py-3 px-5 font-mono font-bold text-ink-secondary tabular-nums">
                                    #{String(row.rank).padStart(2, '0')}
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
                                        <span className="px-2 py-0.5 rounded-full font-mono text-[11px] font-bold bg-accent text-on-accent shrink-0">
                                          YOU
                                        </span>
                                      )}
                                    </div>
                                  </td>
                                  <td className="py-3 px-4 min-w-[160px]">
                                    <div className="flex items-center justify-between text-xs mb-1">
                                      <span className="font-mono font-semibold text-ink tabular-nums">
                                        Lv {formatNumber(row.level)}
                                      </span>
                                      <span className="font-mono text-[11px] text-ink-muted tabular-nums">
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
                                    <td className="py-3 px-4 text-right font-mono font-bold text-accent-ink tabular-nums whitespace-nowrap">
                                      +{formatNumber(row.period_xp)}
                                    </td>
                                  )}
                                  <td className="py-3 px-5 text-right font-mono font-semibold text-ink tabular-nums whitespace-nowrap">
                                    {formatNumber(row.total_xp)}
                                  </td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                      ) : (
                        <table className="w-full text-left text-sm">
                          <thead className="bg-canvas/70 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                            <tr>
                              <th className="py-3 px-5 w-20">Rank</th>
                              <th className="py-3 px-4">Player</th>
                              <th className="py-3 px-4">{activeCategoryMeta.label}</th>
                              <th className="py-3 px-4 text-right hidden sm:table-cell">Coins</th>
                              <th className="py-3 px-4 text-right hidden md:table-cell">Duels</th>
                              <th className="py-3 px-5 text-right hidden md:table-cell">
                                Best Reflex
                              </th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-line">
                            {entries.map((row) => {
                              const val = Number(row.metric_value) || 0;
                              const rawPct =
                                tomatoCategory === 'fastest_reflex'
                                  ? val > 0
                                    ? Math.round((minTomatoMetric / val) * 100)
                                    : 0
                                  : Math.round((val / maxTomatoMetric) * 100);
                              const barPct = Math.max(6, Math.min(100, rawPct));
                              return (
                                <tr
                                  key={`tomato-${activeGuildId}-${tomatoCategory}-${row.rank}`}
                                  className={
                                    row.is_self
                                      ? 'bg-accent-soft/65'
                                      : 'hover:bg-hover/60 transition-colors'
                                  }
                                >
                                  <td className="py-3 px-5 font-mono font-bold text-ink-secondary tabular-nums">
                                    #{String(row.rank).padStart(2, '0')}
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
                                            <span className="px-2 py-0.5 rounded-full font-mono text-[11px] font-bold bg-accent text-on-accent shrink-0">
                                              YOU
                                            </span>
                                          )}
                                        </div>
                                        <p className="text-xs text-ink-muted truncate">{row.title}</p>
                                      </div>
                                    </div>
                                  </td>
                                  <td className="py-3 px-4 min-w-[160px]">
                                    <div className="font-mono font-bold text-band-apricot-accent tabular-nums text-xs mb-1">
                                      {formatTomatoMetric(row.metric_value, row.metric_unit)}
                                    </div>
                                    <div className="h-1.5 w-full rounded-full bg-inset overflow-hidden">
                                      <div
                                        className="h-full rounded-full bg-band-apricot-fill"
                                        style={{ width: `${barPct}%` }}
                                      />
                                    </div>
                                  </td>
                                  <td className="py-3 px-4 text-right font-mono text-xs font-semibold text-ochre-ink tabular-nums whitespace-nowrap hidden sm:table-cell">
                                    {formatNumber(row.coins)}
                                  </td>
                                  <td className="py-3 px-4 text-right font-mono text-xs text-ink-secondary tabular-nums whitespace-nowrap hidden md:table-cell">
                                    {formatNumber(row.duels_won)}W / {formatNumber(row.duels_lost)}L
                                  </td>
                                  <td className="py-3 px-5 text-right font-mono text-xs text-ink-muted tabular-nums whitespace-nowrap hidden md:table-cell">
                                    {row.fastest_dodge_ms
                                      ? `${formatNumber(row.fastest_dodge_ms)} ms`
                                      : 'N/A'}
                                  </td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                      )}
                    </div>

                    {totalRanked > PAGE_SIZE && (
                      <div className="px-5 sm:px-7 py-3 border-t border-line bg-canvas/60 flex flex-wrap gap-3 items-center justify-between text-xs">
                        <button
                          type="button"
                          disabled={activeOffset === 0 || boardLoading}
                          onClick={() => setActiveOffset((o) => Math.max(0, o - PAGE_SIZE))}
                          className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg border border-line bg-card text-ink font-semibold disabled:opacity-40"
                        >
                          <ChevronLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Previous
                        </button>
                        <span className="font-mono text-ink-muted tabular-nums">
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
                  </>
                )}
              </section>

              {/* ============================================================
                  BAND III: BOTANICAL SAGE PRIVACY & MEMBER HUB STRIP
                 ============================================================ */}
              <section
                id="lb-trust"
                className="wlm-band-sage px-5 sm:px-7 py-4 flex flex-wrap items-center justify-between gap-3 text-xs"
              >
                <div className="space-y-0.5">
                  <p className="font-atlas font-bold text-sm text-band-sage-ink">
                    Privacy-Respecting Standings
                  </p>
                  <p className="text-band-sage-muted">
                    Members who pause XP tracking or Tomato Game participation are automatically
                    excluded. Zero Discord IDs are exposed publicly.
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2 shrink-0">
                  <Link
                    to={withGuildQuery('/portal', activeGuildId)}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-full border border-band-sage-ink/30 bg-band-sage-surface hover:opacity-95 text-band-sage-ink font-semibold px-3.5 py-1.5"
                  >
                    Open Member Hub
                  </Link>
                  <Link
                    to={withGuildQuery('/privacy', activeGuildId)}
                    className="font-semibold text-band-sage-accent hover:underline px-2 py-1"
                  >
                    Privacy Settings
                  </Link>
                </div>
              </section>
            </div>
          </div>
        ) : null}
    </MemberAtlasShell>
  );
}
