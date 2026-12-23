import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowRightOnRectangleIcon,
  ChevronDownIcon,
  GlobeAltIcon,
  HeartIcon,
  TrophyIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, isPortalGuildId, portalGuildId, withGuildQuery } from '../api';
import { usePreferences } from '../context/PreferencesContext';
import { useToast } from '../context/ToastContext';
import { useScrollSpy } from '../hooks/useScrollSpy';
import MemberAtlasShell from '../components/MemberAtlasShell';
import { checkMemberResponse, memberServerForRequest, validateMemberServer } from './memberPageScope';
import MemberServerPicker from '../components/MemberServerPicker';
import AnimatedNumber from '../components/AnimatedNumber';
import ChapterSpine from '../components/synthesis/ChapterSpine';
import BotanicalItemIcon from '../components/synthesis/BotanicalPouchIcons';
import { appealResult } from '../utils/appeals';
import { formatNumber, formatRelativeTime, humanizeAction, parseTimestamp } from '../utils/format';

const DEFAULT_GUILD_SENTINEL = '__default__';

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

const GOOSE_AMMO_META = {
  splat_grenade: { label: 'Splat Grenade' },
  golden_tomato: { label: 'Golden Goose Tomato' },
  boomerang_tomato: { label: 'Boomerang Tomato' },
  stealth_tomato: { label: 'Stealth Tomato' },
  honkinator: { label: 'The Honkinator' },
};

const XP_WINDOWS = [
  { id: '7d', label: '7D' },
  { id: '30d', label: '30D' },
  { id: 'all', label: 'ALL TIME' },
];

function humanizeAmmo(ammoType) {
  const key = String(ammoType || '').toLowerCase();
  if (GOOSE_AMMO_META[key]) return GOOSE_AMMO_META[key];
  const label = key
    .split('_')
    .filter(Boolean)
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join(' ');
  return { label: label || 'Special Ammo' };
}

function shortItemLabel(name) {
  const raw = String(name || '');
  if (raw === 'Regular Tomato') return 'Regular';
  if (raw === 'Rotten Tomato') return 'Rotten';
  if (raw === 'Spicy Tomato') return 'Spicy';
  if (raw === 'Mystery Tomato') return 'Mystery';
  if (raw === 'Golden Tomato') return 'Golden';
  if (raw === 'Fresh Basil') return 'Basil';
  if (raw === 'Tomato Umbrella') return 'Umbrella';
  return raw;
}

function formatDayShort(isoDate, isLast) {
  if (!isoDate) return '';
  if (isLast) return 'Today';
  const parts = String(isoDate).split('-');
  if (parts.length !== 3) return isoDate;
  const d = new Date(Date.UTC(Number(parts[0]), Number(parts[1]) - 1, Number(parts[2])));
  if (Number.isNaN(d.getTime())) return isoDate;
  return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', timeZone: 'UTC' });
}

function qaStatusClasses(status) {
  const s = String(status || '').toLowerCase();
  if (s === 'approved' || s === 'published') {
    return 'bg-sage-bg border-sage-border text-sage-ink';
  }
  if (s === 'pending') {
    return 'bg-ochre-bg border-ochre-border text-ochre-ink';
  }
  if (s === 'rejected' || s === 'declined') {
    return 'bg-clay-bg border-clay-border text-clay-ink';
  }
  return 'bg-inset border-line text-ink-secondary';
}

function playModePill(mode) {
  if (mode === 'opted_out') {
    return {
      label: 'Opted Out',
      classes: 'border-band-apricot-line text-band-apricot-muted bg-band-apricot-surface',
    };
  }
  if (mode === 'basil_only') {
    return {
      label: 'Basil-Only Mode',
      classes: 'border-sage-border bg-sage-bg text-sage-ink',
    };
  }
  return {
    label: 'Full Game',
    classes: 'border-band-apricot-line bg-band-apricot-surface text-band-apricot-ink',
  };
}

function buildFallbackBuckets() {
  const out = [];
  const today = new Date();
  for (let i = 13; i >= 0; i -= 1) {
    const d = new Date(Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate() - i));
    out.push({
      date: d.toISOString().slice(0, 10),
      total_xp: 0,
      message_xp: 0,
      voice_xp: 0,
      reaction_xp: 0,
      bonus_xp: 0,
    });
  }
  return out;
}

const PORTAL_SECTION_IDS = ['act-standing', 'act-tomato', 'act-qa', 'act-privacy'];

export default function MemberPortal() {
  const { isCalmMotion } = usePreferences();
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = portalGuildId(searchParams);

  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [member, setMember] = useState(null);
  const [portal, setPortal] = useState(null);
  const [error, setError] = useState(null);
  const [signingOut, setSigningOut] = useState(false);
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));

  const [xpWindow, setXpWindow] = useState('all');
  const [selectedDayIdx, setSelectedDayIdx] = useState(13);
  const [combatOpen, setCombatOpen] = useState(false);

  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);
  const activeGuildRef = useRef(selectedGuildId);
  const loadedGuildIdRef = useRef(null);
  const inFlightGuildIdRef = useRef(null);

  const { activeId: activeSection, jumpTo: jumpToSection } = useScrollSpy(PORTAL_SECTION_IDS, {
    offsetPx: 140,
  });

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const next = new URLSearchParams(searchParams);
    next.delete('auth_error');
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);

  const loadPortal = useCallback(
    async (isRefresh = false, guildId = activeGuildRef.current) => {
      const targetGuildId = guildId ?? null;
      const seq = ++requestSeqRef.current;
      if (abortRef.current) {
        abortRef.current.abort();
      }
      const controller = new AbortController();
      abortRef.current = controller;

      if (isRefresh) {
        setRefreshing(true);
      } else {
        inFlightGuildIdRef.current = targetGuildId || DEFAULT_GUILD_SENTINEL;
        setLoading(true);
        setPortal(null);
      }
      setError(null);

      try {
        validateMemberServer(targetGuildId);
        const me = await apiFetch('/api/member/me', {
          guildId: targetGuildId,
          suppressUnauthorized: true,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        const requestedServer = memberServerForRequest(targetGuildId, me);
        setMember(me);
        if (targetGuildId === null) {
          inFlightGuildIdRef.current = me.guild_id;
          if (!activeGuildRef.current) {
            activeGuildRef.current = me.guild_id;
          }
        }

        const data = await apiFetch('/api/member/portal', {
          suppressUnauthorized: true,
          guildId: requestedServer,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;

        checkMemberResponse(data, requestedServer, me);
        if (!data.profile || !data.appeals || !data.supporter_privacy || !data.xp || !data.qa || !data.tomato) {
          throw new Error('Some Member Hub details were missing. Try again to load your account.');
        }
        loadedGuildIdRef.current = requestedServer;
        inFlightGuildIdRef.current = null;
        if (!activeGuildRef.current) activeGuildRef.current = requestedServer;

        setPortal(data);
        setError(null);
        const buckets = data?.xp?.daily_xp_14d;
        if (Array.isArray(buckets) && buckets.length > 0) {
          setSelectedDayIdx(buckets.length - 1);
        }
      } catch (err) {
        if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        inFlightGuildIdRef.current = null;
        if (err.status === 401) {
          loadedGuildIdRef.current = null;
          setMember(null);
          setPortal(null);
          setError(null);
        } else {
          const msg = err.message || 'Could not load your Member Hub right now.';
          loadedGuildIdRef.current = null;
          setPortal(null);
          setError(msg);
        }
      } finally {
        if (seq === requestSeqRef.current) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    []
  );

  const handleSelectGuild = useCallback(
    (gid, _guild, opts = {}) => {
      if (
        opts.replace &&
        opts.isPrimaryFallback &&
        gid &&
        (inFlightGuildIdRef.current === DEFAULT_GUILD_SENTINEL ||
          inFlightGuildIdRef.current === gid ||
          loadedGuildIdRef.current === gid)
      ) {
        if (inFlightGuildIdRef.current === DEFAULT_GUILD_SENTINEL) {
          inFlightGuildIdRef.current = gid;
        }
        activeGuildRef.current = gid;
      }
      const next = new URLSearchParams(searchParams);
      if (gid) next.set('guild_id', gid);
      else next.delete('guild_id');
      setSearchParams(next, { replace: Boolean(opts.replace) });
    },
    [searchParams, setSearchParams]
  );

  // Load portal data when selectedGuildId changes, while avoiding a redundant double-fetch
  // and skeleton flash when bare /portal resolves null -> default primary guild ID.
  useEffect(() => {
    document.title = 'Member Hub · WLMN';

    if (
      selectedGuildId &&
      (selectedGuildId === loadedGuildIdRef.current ||
        selectedGuildId === inFlightGuildIdRef.current)
    ) {
      activeGuildRef.current = selectedGuildId;
      return;
    }

    activeGuildRef.current = selectedGuildId;
    loadedGuildIdRef.current = null;
    inFlightGuildIdRef.current = null;
    setPortal(null);
    setError(null);
    loadPortal(false, selectedGuildId);
  }, [loadPortal, selectedGuildId]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const handleSignOut = async () => {
    try {
      setSigningOut(true);
      await apiFetch('/api/auth/logout', { method: 'POST', suppressUnauthorized: true });
      requestSeqRef.current += 1;
      abortRef.current?.abort();
      setLoading(false);
      setRefreshing(false);
      setError(null);
      loadedGuildIdRef.current = null;
      inFlightGuildIdRef.current = null;
      setMember(null);
      setPortal(null);
      toast.success('Signed out of your Member Hub.');
    } catch (err) {
      toast.error(err.message || 'Could not sign out right now.');
    } finally {
      setSigningOut(false);
    }
  };

  const loginUrl = apiUrl(
    `/api/auth/login?mode=member&return_to=${encodeURIComponent(
      withGuildQuery('/portal', selectedGuildId)
    )}`
  );

  const portalMatchesGuild = Boolean(
    portal && (selectedGuildId === null || portal.guild_id === selectedGuildId)
  );
  const isSwitchingGuild = Boolean(portal && !portalMatchesGuild);
  const effectiveGuildId =
    selectedGuildId ?? (portalMatchesGuild ? portal?.guild_id : null) ?? member?.guild_id ?? null;
  const xpPct =
    portal?.xp && portal.xp.xp_for_next_level > 0
      ? Math.min(100, Math.round((portal.xp.xp_into_level / portal.xp.xp_for_next_level) * 100))
      : 0;
  const splattedDate = portal?.tomato?.splatted_until
    ? parseTimestamp(portal.tomato.splatted_until)
    : null;
  const isCurrentlySplatted = Boolean(splattedDate && splattedDate.getTime() > Date.now());
  const modePill = playModePill(portal?.tomato?.play_mode);

  const dailyBuckets = useMemo(() => {
    const raw = portal?.xp?.daily_xp_14d;
    if (Array.isArray(raw) && raw.length > 0) return raw;
    return buildFallbackBuckets();
  }, [portal?.xp?.daily_xp_14d]);

  const maxDailyXp = useMemo(
    () => Math.max(1, ...dailyBuckets.map((b) => Math.max(0, Number(b.total_xp) || 0))),
    [dailyBuckets]
  );

  const safeDayIdx = Math.max(0, Math.min(dailyBuckets.length - 1, selectedDayIdx));
  const selectedDay = dailyBuckets[safeDayIdx] || dailyBuckets[dailyBuckets.length - 1];

  const windowStats = useMemo(() => {
    if (!portal?.xp) {
      return { xp: 0, rank: null, label: 'All-Time XP' };
    }
    if (xpWindow === '7d') {
      return { xp: portal.xp.xp_7d, rank: portal.xp.rank_7d, label: 'Last 7 Days XP' };
    }
    if (xpWindow === '30d') {
      return { xp: portal.xp.xp_30d, rank: portal.xp.rank_30d, label: 'Last 30 Days XP' };
    }
    return { xp: portal.xp.total_xp, rank: portal.xp.all_time_rank, label: 'All-Time XP' };
  }, [portal?.xp, xpWindow]);

  const accuracyPct = useMemo(() => {
    const thrown = portal?.tomato?.tomatoes_thrown || 0;
    const landed = portal?.tomato?.tomatoes_landed || 0;
    if (thrown <= 0) return null;
    return Math.round((landed / thrown) * 100);
  }, [portal?.tomato?.tomatoes_thrown, portal?.tomato?.tomatoes_landed]);

  const chapters = useMemo(() => {
    if (!portal) return [];
    return [
      {
        id: 'act-standing',
        numeral: 'I',
        label: 'Level & XP',
        shortLabel: 'XP',
        meta: portal.xp.xp_opted_out ? 'Tracking paused' : `Lv ${portal.xp.level}`,
      },
      {
        id: 'act-tomato',
        numeral: 'II',
        label: 'Tomato & Goose',
        shortLabel: 'Tomato',
        meta: portal.tomato.game_opted_out
          ? 'Paused'
          : `${formatNumber(portal.tomato.coins)} coins`,
      },
      {
        id: 'act-qa',
        numeral: 'III',
        label: 'Community Q&A',
        shortLabel: 'Q&A',
        meta: `${formatNumber(portal.qa.total_questions)}Q · ${formatNumber(portal.qa.total_answers)}A`,
      },
      {
        id: 'act-privacy',
        numeral: 'IV',
        label: 'Privacy & Account',
        shortLabel: 'Privacy',
        meta:
          portal.appeals.active_appeals_count > 0
            ? `${portal.appeals.active_appeals_count} active appeal`
            : 'Controls & exports',
      },
    ];
  }, [portal]);

  return (
    <MemberAtlasShell
      activePortal="portal"
      selectedGuildId={effectiveGuildId}
      contentClassName="max-w-none"
    >
      {authErrorParam && !member && (
        <div
          role="alert"
          className="border border-ochre-border bg-ochre-bg px-4 py-3 text-sm text-ochre-ink rounded-2xl"
        >
          {AUTH_ERROR_MESSAGES[authErrorParam] ||
            'Discord sign-in could not be completed. Please try again.'}
        </div>
      )}

      <MemberServerPicker
        enabled={Boolean(member) && (selectedGuildId === null || isPortalGuildId(selectedGuildId))}
        selectedGuildId={selectedGuildId}
        onSelectGuild={handleSelectGuild}
        allowExternalSelection
      />

      {loading || isSwitchingGuild ? (
        <div
          role="status"
          aria-label="Loading Member Hub"
          className="border border-line rounded-2xl overflow-hidden divide-y divide-line"
        >
          <div className="wlm-band-lagoon p-6 sm:p-8 space-y-4">
            <div className="h-5 w-48 rounded bg-band-lagoon-surface" />
            <div className="h-9 w-80 max-w-full rounded bg-band-lagoon-surface" />
            <div className="h-24 w-full rounded bg-band-lagoon-surface" />
          </div>
          <div className="wlm-band-apricot p-6 sm:p-8 space-y-4">
            <div className="h-6 w-64 rounded bg-band-apricot-surface" />
            <div className="h-20 w-full rounded bg-band-apricot-surface" />
          </div>
          <div className="wlm-band-sage p-6 sm:p-8 space-y-3">
            <div className="h-6 w-52 rounded bg-band-sage-surface" />
            <div className="h-12 w-full rounded bg-band-sage-surface" />
          </div>
        </div>
      ) : !member && !error ? (
        /* Signed-out Member Hub Welcome Surface */
        <section className="border border-line rounded-2xl overflow-hidden divide-y divide-line">
          <div className="wlm-band-lagoon p-6 sm:p-9 space-y-5">
            <div className="max-w-2xl space-y-3">
              <p className="font-mono text-xs uppercase tracking-[0.12em] text-band-lagoon-muted">
                WLMN · Member Hub
              </p>
              <h1 className="font-atlas text-3xl sm:text-4xl font-extrabold tracking-tight text-band-lagoon-ink leading-tight">
                Your XP, Tomato Game bag, Q&amp;A, and privacy settings in one place.
              </h1>
              <p className="text-base text-band-lagoon-muted leading-relaxed max-w-[60ch]">
                Sign in with Discord to explore your 14-day XP chart, check your Tomato Bag and
                active Goose drops, follow your Community Q&amp;A posts, and manage your privacy
                settings.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-3 pt-1">
              <a
                href={loginUrl}
                className="wlm-pressable inline-flex items-center gap-2 rounded-xl bg-band-lagoon-ink text-band-lagoon font-semibold text-sm px-5 py-3 hover:opacity-95 transition-opacity"
              >
                <span>Sign in with Discord</span>
                <ArrowRightIcon className="h-4 w-4" aria-hidden="true" />
              </a>
              <Link
                to={withGuildQuery('/leaderboard', selectedGuildId)}
                className="wlm-pressable inline-flex items-center gap-2 rounded-xl border border-band-lagoon-line bg-band-lagoon-surface hover:opacity-95 text-band-lagoon-ink font-semibold text-sm px-4 py-3"
              >
                <TrophyIcon className="h-4 w-4 text-band-lagoon-accent" aria-hidden="true" />
                <span>Browse Public Leaderboards</span>
              </Link>
            </div>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 divide-y sm:divide-y-0 sm:divide-x divide-line bg-card text-sm">
            {[
              {
                num: 'I',
                title: 'Level & 14-Day XP',
                desc: 'Compare 7-day, 30-day, and all-time standing alongside your next role reward.',
              },
              {
                num: 'II',
                title: 'Tomato Bag & Goose Drops',
                desc: 'Check your Tomato Bag, daily streak, Basil buffs, and 72-hour Goose drops.',
              },
              {
                num: 'III',
                title: 'Community Q&A',
                desc: 'Track submitted questions, review status, and helpful answers shared.',
              },
              {
                num: 'IV',
                title: 'Privacy & Appeals',
                desc: 'Adjust opt-outs, export your data archive, or check appeal status anytime.',
              },
            ].map((feat) => (
              <div key={feat.num} className="p-5 space-y-1.5">
                <span className="font-mono text-xs font-bold text-accent-ink">{feat.num}.</span>
                <p className="font-atlas font-bold text-ink">{feat.title}</p>
                <p className="text-xs text-ink-muted leading-relaxed">{feat.desc}</p>
              </div>
            ))}
          </div>
        </section>
      ) : error ? (
        <div
          role="alert"
          className="rounded-2xl border border-clay-border bg-clay-bg p-5 flex flex-wrap items-center justify-between gap-4"
        >
          <div className="space-y-1">
            <p className="text-sm font-bold text-clay-ink">
              Could not load your Member Hub right now
            </p>
            <p className="text-xs text-ink-secondary">{error}</p>
          </div>
          <button
            type="button"
            onClick={() =>
              selectedGuildId !== null && !isPortalGuildId(selectedGuildId)
                ? handleSelectGuild(null, null, { replace: true })
                : loadPortal(false, selectedGuildId)
            }
            className="wlm-pressable rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-4 py-2"
          >
            {selectedGuildId !== null && !isPortalGuildId(selectedGuildId) ? 'Open My Hub' : 'Try Again'}
          </button>
        </div>
      ) : portalMatchesGuild && portal ? (
        <div className="flex flex-col lg:flex-row gap-6 items-start">
          <ChapterSpine
            brandEyebrow="WLMN"
            brandTitle="MY HUB"
            chapters={chapters}
            activeId={activeSection}
            onSelect={jumpToSection}
            footer={<span>Jump straight to any section on this page.</span>}
          />

          <div className="flex-1 min-w-0 w-full border border-line rounded-2xl overflow-hidden divide-y divide-line">
            {!portal.is_guild_member && (
              <div
                role="status"
                className="bg-ochre-bg px-5 py-3.5 text-sm text-ochre-ink leading-relaxed"
              >
                You are not currently a member of this server. You can still{' '}
                <Link to={withGuildQuery('/appeals', effectiveGuildId)} className="font-semibold underline">
                  review cases and appeal
                </Link>{' '}
                or{' '}
                <Link to={withGuildQuery('/privacy', effectiveGuildId)} className="font-semibold underline">
                  manage your data
                </Link>. Only current members can create or edit profiles.
              </div>
            )}

            {/* Section 1: Level & 14-Day XP Chart */}
            <section id="act-standing" className="wlm-band-lagoon p-5 sm:p-7 space-y-6">
              {/* Identity & Window Strip */}
              <div className="flex flex-wrap items-center justify-between gap-4 pb-5 border-b border-band-lagoon-line/70">
                <div className="flex items-center gap-3.5 min-w-0">
                  {portal.avatar_url ? (
                    <img
                      src={portal.avatar_url}
                      alt={portal.display_name}
                      className="h-12 w-12 rounded-xl object-cover border border-band-lagoon-line shrink-0"
                    />
                  ) : (
                    <div className="h-12 w-12 rounded-xl bg-band-lagoon-surface border border-band-lagoon-line text-band-lagoon-ink font-atlas font-bold text-lg flex items-center justify-center shrink-0">
                      {(portal.display_name || '?').slice(0, 1).toUpperCase()}
                    </div>
                  )}
                  <div className="min-w-0 space-y-0.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <h1 className="font-atlas text-xl sm:text-2xl font-extrabold tracking-tight text-band-lagoon-ink truncate">
                        {portal.display_name}
                      </h1>
                      {portal.supporter_privacy?.has_supporter_link && (
                        <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-semibold bg-band-lagoon-surface border border-band-lagoon-accent/60 text-band-lagoon-accent">
                          <HeartIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Verified Supporter
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-2 text-xs text-band-lagoon-muted">
                      <span className="font-mono [overflow-wrap:anywhere]">@{portal.username}</span>
                      <span aria-hidden="true">·</span>
                      <span className="font-semibold text-band-lagoon-ink/90 [overflow-wrap:anywhere]">
                        {portal.guild_name}
                      </span>
                      {portal.network_name && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span className="inline-flex items-center gap-1 text-band-lagoon-accent">
                            <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            {portal.network_name}
                          </span>
                        </>
                      )}
                    </div>
                    <div className="flex flex-wrap gap-x-4 text-sm font-semibold text-band-lagoon-accent">
                      <Link to={withGuildQuery('/profile', effectiveGuildId)} className="py-2 hover:underline">
                        {portal.profile.paused
                          ? 'View paused profile'
                          : !portal.is_guild_member
                            ? 'View profile settings'
                            : portal.profile.has_profile ? 'Edit your profile' : 'Create your profile'}
                      </Link>
                      <Link to={withGuildQuery('/privacy', effectiveGuildId)} className="py-2 hover:underline">
                        Privacy settings
                      </Link>
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  {!portal.xp.xp_opted_out && (
                    <div
                      role="group"
                      aria-label="XP timeframe window"
                      className="inline-flex items-center rounded-full border border-band-lagoon-line bg-band-lagoon-surface p-0.5 text-xs"
                    >
                      {XP_WINDOWS.map((win) => {
                        const active = xpWindow === win.id;
                        return (
                          <button
                            key={win.id}
                            type="button"
                            aria-pressed={active}
                            onClick={() => setXpWindow(win.id)}
                            className={`px-3 py-1 rounded-full font-mono text-xs font-semibold transition-colors ${
                              active
                                ? 'bg-band-lagoon-ink text-band-lagoon'
                                : 'text-band-lagoon-muted hover:text-band-lagoon-ink'
                            }`}
                          >
                            {win.label}
                          </button>
                        );
                      })}
                    </div>
                  )}
                  <button
                    type="button"
                    disabled={refreshing || signingOut}
                    onClick={() => loadPortal(true, selectedGuildId)}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-band-lagoon-line bg-band-lagoon-surface hover:opacity-95 text-band-lagoon-ink text-xs font-semibold px-3 py-1.5"
                  >
                    <ArrowPathIcon
                      className={`h-3.5 w-3.5 ${refreshing && !isCalmMotion ? 'animate-spin' : ''}`}
                      aria-hidden="true"
                    />
                    Refresh
                  </button>
                  <button
                    type="button"
                    disabled={signingOut}
                    onClick={handleSignOut}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-band-lagoon-line hover:bg-band-lagoon-surface text-band-lagoon-muted hover:text-band-lagoon-ink text-xs font-semibold px-3 py-1.5"
                  >
                    <ArrowRightOnRectangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    {signingOut ? 'Signing out...' : 'Sign Out'}
                  </button>
                </div>
              </div>

              {portal.xp.xp_opted_out ? (
                <div className="rounded-xl border border-band-lagoon-line bg-band-lagoon-surface p-5 space-y-2 max-w-2xl">
                  <p className="font-atlas text-base font-bold text-band-lagoon-ink">
                    XP tracking is currently paused
                  </p>
                  <p className="text-sm text-band-lagoon-muted leading-relaxed">
                    You have an active XP tracking restriction, so messages do not earn XP and your
                    account is excluded from public leaderboards.
                  </p>
                  <Link
                    to={withGuildQuery('/privacy', effectiveGuildId)}
                    className="inline-flex items-center gap-1 text-xs font-semibold text-band-lagoon-accent hover:underline pt-1"
                  >
                    Manage in Privacy Settings
                    <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </Link>
                </div>
              ) : (
                <div className="grid grid-cols-1 xl:grid-cols-12 gap-6 items-end">
                  {/* Left: Level & XP Progress */}
                  <div className="xl:col-span-6 space-y-4">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-mono text-xs uppercase tracking-[0.12em] text-band-lagoon-muted">
                        Level &amp; XP
                      </span>
                      {portal.xp.effective_multiplier > 1.0 && (
                        <span className="font-mono text-xs font-semibold px-2 py-0.5 rounded-full bg-band-lagoon-surface border border-band-lagoon-accent/60 text-band-lagoon-accent tabular-nums">
                          {portal.xp.effective_multiplier.toFixed(2).replace(/\.00$/, '')}x XP Boost
                        </span>
                      )}
                    </div>

                    <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1 font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-lagoon-ink tabular-nums">
                      <span>
                        LV <AnimatedNumber value={portal.xp.level} />
                      </span>
                      <span aria-hidden="true" className="text-band-lagoon-line">
                        ·
                      </span>
                      <span className="text-band-lagoon-accent">
                        <AnimatedNumber value={windowStats.xp} /> XP
                      </span>
                      <span aria-hidden="true" className="text-band-lagoon-line">
                        ·
                      </span>
                      <span>
                        {windowStats.rank ? `RANK #${formatNumber(windowStats.rank)}` : 'UNRANKED'}
                      </span>
                    </div>

                    <div className="space-y-2">
                      <div className="h-2.5 w-full rounded-full bg-band-lagoon-surface border border-band-lagoon-line overflow-hidden">
                        <div
                          className="h-full rounded-full bg-band-lagoon-ink transition-[width] duration-300"
                          style={{ width: `${xpPct}%` }}
                        />
                      </div>
                      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-band-lagoon-muted tabular-nums">
                        <span>
                          {xpPct}% to Level {portal.xp.level + 1}
                          {portal.xp.next_role_reward && (
                            <>
                              {' '}
                              (Next role at Lv {portal.xp.next_role_reward.level}:{' '}
                              <strong className="text-band-lagoon-ink">
                                {portal.xp.next_role_reward.role_name}
                              </strong>
                              )
                            </>
                          )}
                        </span>
                        <span className="font-mono">
                          {formatNumber(portal.xp.xp_into_level)} /{' '}
                          {formatNumber(portal.xp.xp_for_next_level)} XP
                        </span>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-xs text-band-lagoon-muted pt-1">
                      <span className="font-mono">{windowStats.label}</span>
                      {portal.xp.xp_to_next_rank != null && (
                        <span>
                          <strong className="font-mono text-band-lagoon-warm">
                            {formatNumber(portal.xp.xp_to_next_rank)} XP
                          </strong>{' '}
                          to climb one rank
                        </span>
                      )}
                      {portal.public_leaderboard_enabled && (
                        <Link
                          to={withGuildQuery('/leaderboard', effectiveGuildId)}
                          className="inline-flex items-center gap-1 font-semibold text-band-lagoon-accent hover:underline"
                        >
                          <TrophyIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          XP Leaderboard
                        </Link>
                      )}
                    </div>
                  </div>

                  {/* Right: Interactive 14-Day XP Chart */}
                  <div className="xl:col-span-6 space-y-2.5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <label
                        htmlFor="portal-xp-scrubber"
                        className="font-mono text-xs uppercase tracking-[0.08em] text-band-lagoon-muted"
                      >
                        14-Day XP Chart
                      </label>
                      <div className="inline-flex flex-wrap items-center gap-2 rounded-lg bg-band-lagoon-ink text-band-lagoon px-2.5 py-1 text-xs font-semibold tabular-nums">
                        <span>
                          {formatDayShort(
                            selectedDay?.date,
                            safeDayIdx === dailyBuckets.length - 1
                          )}
                          :
                        </span>
                        <span className="font-mono">
                          {selectedDay?.total_xp > 0
                            ? `+${formatNumber(selectedDay.total_xp)}`
                            : formatNumber(selectedDay?.total_xp || 0)}{' '}
                          XP
                        </span>
                        {(selectedDay?.message_xp > 0 ||
                          selectedDay?.voice_xp > 0 ||
                          selectedDay?.reaction_xp > 0 ||
                          (selectedDay?.bonus_xp || 0) !== 0) && (
                          <span className="font-normal opacity-80">
                            {[
                              selectedDay.message_xp > 0
                                ? `${formatNumber(selectedDay.message_xp)} msg`
                                : null,
                              selectedDay.voice_xp > 0
                                ? `${formatNumber(selectedDay.voice_xp)} voice`
                                : null,
                              selectedDay.reaction_xp > 0
                                ? `${formatNumber(selectedDay.reaction_xp)} react`
                                : null,
                              selectedDay.bonus_xp > 0
                                ? `${formatNumber(selectedDay.bonus_xp)} bonus`
                                : selectedDay.bonus_xp < 0
                                  ? `${formatNumber(selectedDay.bonus_xp)} adj`
                                  : null,
                            ]
                              .filter(Boolean)
                              .join(' · ')}
                          </span>
                        )}
                      </div>
                    </div>

                    <div
                      className="grid items-end gap-1.5 h-20 pt-2 border-b border-band-lagoon-line"
                      style={{
                        gridTemplateColumns: `repeat(${dailyBuckets.length}, minmax(0, 1fr))`,
                      }}
                    >
                      {dailyBuckets.map((bucket, idx) => {
                        const total = Math.max(0, Number(bucket.total_xp) || 0);
                        const other =
                          Math.max(0, Number(bucket.voice_xp) || 0) +
                          Math.max(0, Number(bucket.reaction_xp) || 0) +
                          Math.max(0, Number(bucket.bonus_xp) || 0);
                        const totalPct =
                          total > 0 ? Math.max(12, Math.round((total / maxDailyXp) * 100)) : 5;
                        const otherPct =
                          other > 0 ? Math.max(10, Math.round((other / maxDailyXp) * 100)) : 0;
                        const isSelected = idx === safeDayIdx;
                        return (
                          <button
                            key={bucket.date}
                            type="button"
                            onClick={() => setSelectedDayIdx(idx)}
                            aria-label={`${formatDayShort(bucket.date, idx === dailyBuckets.length - 1)}: ${formatNumber(bucket.total_xp)} XP`}
                            aria-pressed={isSelected}
                            className={`h-full flex items-end justify-center gap-0.5 pb-0.5 rounded-t transition-opacity ${
                              isSelected ? 'opacity-100' : 'opacity-65 hover:opacity-95'
                            }`}
                          >
                            <span
                              className="w-full max-w-[10px] rounded-t-xs transition-[height] duration-200"
                              style={{
                                height: `${totalPct}%`,
                                backgroundColor: isSelected
                                  ? 'var(--band-lagoon-ink)'
                                  : 'var(--band-lagoon-accent)',
                              }}
                            />
                            {otherPct > 0 && (
                              <span
                                className="w-full max-w-[8px] rounded-t-xs transition-[height] duration-200"
                                style={{
                                  height: `${otherPct}%`,
                                  backgroundColor: 'var(--band-lagoon-warm)',
                                }}
                              />
                            )}
                          </button>
                        );
                      })}
                    </div>

                    <input
                      id="portal-xp-scrubber"
                      type="range"
                      min={0}
                      max={Math.max(0, dailyBuckets.length - 1)}
                      value={safeDayIdx}
                      onChange={(e) => setSelectedDayIdx(Number(e.target.value))}
                      className="wlm-scrubber"
                    />

                    <div className="flex items-center justify-between font-mono text-[11px] text-band-lagoon-muted">
                      <span>{formatDayShort(dailyBuckets[0]?.date, false)}</span>
                      <span>
                        {formatDayShort(
                          dailyBuckets[Math.floor(dailyBuckets.length / 2)]?.date,
                          false
                        )}
                      </span>
                      <span>Today</span>
                    </div>
                  </div>
                </div>
              )}
            </section>

            {/* Section 2: Tomato Game 2.0 & Goose Arsenal */}
            <section id="act-tomato" className="wlm-band-apricot p-5 sm:p-7 space-y-5">
              <div className="flex flex-wrap items-baseline justify-between gap-4 pb-4 border-b border-band-apricot-line">
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2.5">
                    <h2 className="font-atlas text-2xl font-extrabold tracking-tight text-band-apricot-ink">
                      Tomato Game 2.0 &amp; Goose Arsenal
                    </h2>
                    <span
                      className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-semibold border ${modePill.classes}`}
                    >
                      {modePill.label}
                    </span>
                    {portal.tomato.shared_across_network && (
                      <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-xs font-medium border border-band-apricot-line bg-band-apricot-surface text-band-apricot-ink">
                        <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Shared
                      </span>
                    )}
                  </div>
                  <p className="text-xs text-band-apricot-muted">{portal.tomato.player_title}</p>
                </div>

                {/* Single Inline Hairline Metric Bar */}
                {!portal.tomato.game_opted_out && (
                  <dl className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm tabular-nums">
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-apricot-accent">
                        <AnimatedNumber value={portal.tomato.coins} />
                      </dd>
                      <dt className="text-xs text-band-apricot-muted">Coins</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-apricot-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-apricot-ink">
                        {formatNumber(portal.tomato.tomatoes_thrown)}
                      </dd>
                      <dt className="text-xs text-band-apricot-muted">Thrown</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-apricot-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-apricot-ink">
                        {accuracyPct !== null ? `${accuracyPct}%` : 'N/A'}
                      </dd>
                      <dt className="text-xs text-band-apricot-muted">Accuracy</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-apricot-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-apricot-ink">
                        {portal.tomato.fastest_dodge_ms
                          ? `${formatNumber(portal.tomato.fastest_dodge_ms)} ms`
                          : 'N/A'}
                      </dd>
                      <dt className="text-xs text-band-apricot-muted">Best Reflex</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-apricot-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-apricot-ink">
                        {formatNumber(portal.tomato.basil_given)} /{' '}
                        {formatNumber(portal.tomato.caprese_plated)}
                      </dd>
                      <dt className="text-xs text-band-apricot-muted">Basil / Caprese</dt>
                    </div>
                  </dl>
                )}
              </div>

              {isCurrentlySplatted && (
                <div className="rounded-xl bg-clay-bg border border-clay-border px-4 py-2.5 text-sm text-clay-ink font-medium">
                  Currently splatted: clears {formatRelativeTime(portal.tomato.splatted_until)}.
                </div>
              )}

              {portal.tomato.game_opted_out ? (
                <div className="rounded-xl border border-band-apricot-line bg-band-apricot-surface p-5 space-y-2 max-w-2xl">
                  <p className="font-atlas text-base font-bold text-band-apricot-ink">
                    Tomato Game participation is paused
                  </p>
                  <p className="text-sm text-band-apricot-muted leading-relaxed">
                    You are opted out of Tomato Game throwing and public game leaderboards. Run{' '}
                    <code className="font-mono text-xs">/tomato-optout</code> in Discord or update
                    your{' '}
                    <Link
                      to={withGuildQuery('/privacy', effectiveGuildId)}
                      className="font-semibold text-band-apricot-accent hover:underline"
                    >
                      Privacy Settings
                    </Link>{' '}
                    anytime to rejoin.
                  </p>
                </div>
              ) : (
                <div className="space-y-5">
                  {/* Active 72h Goose Arsenal + Basil Buff Strip */}
                  <div className="flex flex-col sm:flex-row sm:items-center gap-3">
                    <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-band-apricot-muted sm:w-40 shrink-0">
                      Active 72h Goose Arsenal
                    </span>
                    <div className="flex flex-wrap items-center gap-2">
                      {(portal.tomato.goose_arsenal || []).map((ammo, idx) => {
                        const meta = humanizeAmmo(ammo.ammo_type);
                        return (
                          <span
                            key={`${ammo.ammo_type}-${idx}`}
                            className="inline-flex items-center gap-1.5 rounded-full bg-band-apricot-fill text-on-accent px-3.5 py-1 text-xs font-semibold tabular-nums"
                          >
                            <span>
                              {meta.label} ×{formatNumber(ammo.quantity)}
                            </span>
                            {ammo.remaining_uses != null && (
                              <span className="opacity-85">
                                ({formatNumber(ammo.remaining_uses)} uses)
                              </span>
                            )}
                            <span className="opacity-80">
                              · {formatRelativeTime(ammo.expires_at)}
                            </span>
                          </span>
                        );
                      })}
                      {portal.tomato.basil_buff_charges > 0 && (
                        <span className="inline-flex items-center gap-1 rounded-full border border-band-apricot-ink/40 bg-band-apricot-surface px-3.5 py-1 text-xs font-semibold text-band-apricot-ink tabular-nums">
                          {formatNumber(portal.tomato.basil_buff_charges)} Basil Buff{' '}
                          {portal.tomato.basil_buff_charges === 1 ? 'charge' : 'charges'}
                        </span>
                      )}
                      {(portal.tomato.goose_arsenal || []).length === 0 &&
                        portal.tomato.basil_buff_charges === 0 && (
                          <span className="text-xs text-band-apricot-muted">
                            No special Goose drops active right now. Feed the Goose during a rampage
                            to earn 72-hour drops.
                          </span>
                        )}
                    </div>
                  </div>

                  {/* Tomato Bag */}
                  <div className="flex flex-col sm:flex-row sm:items-stretch gap-3">
                    <div className="sm:w-40 shrink-0 pt-1">
                      <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-band-apricot-muted block">
                        Tomato Bag ({(portal.tomato.inventory || []).length})
                      </span>
                      <span className="text-xs text-band-apricot-muted mt-1 block tabular-nums">
                        Streak {formatNumber(portal.tomato.daily_streak)}d (best{' '}
                        {formatNumber(portal.tomato.best_daily_streak)}d)
                      </span>
                    </div>
                    <div className="flex-1 min-w-0 rounded-xl border border-band-apricot-ink/35 bg-band-apricot-surface overflow-x-auto">
                      <div className="grid grid-cols-3 sm:grid-cols-4 md:grid-cols-7 divide-x divide-y md:divide-y-0 divide-band-apricot-line">
                        {(portal.tomato.inventory || []).map((item) => {
                          const hasQty = item.quantity > 0;
                          return (
                            <div
                              key={item.name}
                              title={`${item.name}: ${formatNumber(item.quantity)}`}
                              className={`px-2.5 py-3.5 flex flex-col items-center justify-center text-center gap-1.5 ${
                                hasQty
                                  ? 'text-band-apricot-ink'
                                  : 'text-band-apricot-muted opacity-55'
                              }`}
                            >
                              <BotanicalItemIcon name={item.name} className="h-9 w-9" />
                              <span className="text-xs font-semibold leading-tight">
                                {shortItemLabel(item.name)}
                              </span>
                              <span className="font-mono text-xs font-bold tabular-nums">
                                ×{formatNumber(item.quantity)}
                              </span>
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  </div>

                  {/* Inline Expanding Combat & Duels Lens + Leaderboard Footer */}
                  <div className="pt-2 border-t border-band-apricot-line flex flex-wrap items-center justify-between gap-3">
                    <button
                      type="button"
                      aria-expanded={combatOpen}
                      onClick={() => setCombatOpen((v) => !v)}
                      className="inline-flex items-center gap-1.5 text-xs font-semibold text-band-apricot-ink hover:text-band-apricot-accent"
                    >
                      <span>
                        {combatOpen ? 'Hide combat & duel details' : 'Expand combat & duel details'}
                      </span>
                      <ChevronDownIcon
                        className={`h-4 w-4 transition-transform duration-200 ${
                          combatOpen ? 'rotate-180' : ''
                        }`}
                        aria-hidden="true"
                      />
                    </button>

                    {portal.public_leaderboard_enabled && (
                      <Link
                        to={withGuildQuery('/leaderboard?tab=tomato', effectiveGuildId)}
                        className="inline-flex items-center gap-1.5 text-xs font-semibold text-band-apricot-accent hover:underline"
                      >
                        <TrophyIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Compare across 11 Tomato categories
                      </Link>
                    )}
                  </div>

                  <div
                    className="wlm-accordion"
                    data-open={combatOpen ? 'true' : 'false'}
                    aria-hidden={!combatOpen}
                    inert={!combatOpen}
                  >
                    <div>
                      <dl className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-4 pt-3 border-t border-band-apricot-line/70 text-xs tabular-nums">
                        {[
                          {
                            label: 'Duels Record',
                            value: `${formatNumber(portal.tomato.duels_won)}W / ${formatNumber(portal.tomato.duels_lost)}L`,
                          },
                          {
                            label: 'Tomatoes Landed',
                            value: formatNumber(portal.tomato.tomatoes_landed),
                          },
                          {
                            label: 'Tomatoes Dodged',
                            value: formatNumber(portal.tomato.tomatoes_dodged),
                          },
                          {
                            label: 'Perfect Catches',
                            value: formatNumber(portal.tomato.perfect_catches),
                          },
                          {
                            label: 'Best Hit Streak',
                            value: formatNumber(portal.tomato.best_hit_streak),
                          },
                          {
                            label: 'Basil Received',
                            value: formatNumber(portal.tomato.basil_received),
                          },
                        ].map((stat) => (
                          <div key={stat.label} className="space-y-0.5">
                            <dt className="text-band-apricot-muted">{stat.label}</dt>
                            <dd className="font-mono text-sm font-bold text-band-apricot-ink">
                              {stat.value}
                            </dd>
                          </div>
                        ))}
                      </dl>
                    </div>
                  </div>
                </div>
              )}
            </section>

            {/* Section 3: Community Q&A */}
            <section id="act-qa" className="wlm-band-sage p-5 sm:p-7 space-y-4">
              <div className="flex flex-wrap items-baseline justify-between gap-4 pb-3 border-b border-band-sage-line">
                <div className="flex flex-wrap items-center gap-2.5">
                  <h2 className="font-atlas text-2xl font-extrabold tracking-tight text-band-sage-ink">
                    Community Q&amp;A
                  </h2>
                  {portal.qa.qa_opted_out && (
                    <span className="px-2.5 py-0.5 rounded-full text-xs font-semibold border border-band-sage-line bg-band-sage-surface text-band-sage-muted">
                      Q&amp;A Paused
                    </span>
                  )}
                </div>

                {!portal.qa.qa_enabled &&
                portal.qa.total_questions === 0 &&
                portal.qa.total_answers === 0 ? (
                  <span className="text-xs text-band-sage-muted">
                    Not currently active on this server
                  </span>
                ) : (
                  <dl className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-sm tabular-nums">
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-sage-ink">
                        {formatNumber(portal.qa.total_questions)}
                      </dd>
                      <dt className="text-xs text-band-sage-muted">Questions</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-sage-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-sage-accent">
                        {formatNumber(portal.qa.approved_questions)}
                      </dd>
                      <dt className="text-xs text-band-sage-muted">Approved</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-sage-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-sage-ink">
                        {formatNumber(portal.qa.pending_questions)}
                      </dd>
                      <dt className="text-xs text-band-sage-muted">Pending</dt>
                    </div>
                    <span aria-hidden="true" className="text-band-sage-line">
                      |
                    </span>
                    <div className="flex items-baseline gap-1.5">
                      <dd className="font-mono font-bold text-band-sage-ink">
                        {formatNumber(portal.qa.total_answers)}
                      </dd>
                      <dt className="text-xs text-band-sage-muted">Answers Shared</dt>
                    </div>
                  </dl>
                )}
              </div>

              {(portal.qa.recent_questions || []).length > 0 ? (
                <ul className="divide-y divide-band-sage-line">
                  {portal.qa.recent_questions.map((q) => (
                    <li
                      key={q.id}
                      className="py-3 first:pt-0 last:pb-0 flex flex-wrap items-center justify-between gap-3 text-sm"
                    >
                      <div className="min-w-0 flex-1">
                        <p className="font-semibold text-band-sage-ink truncate">{q.title}</p>
                        <p className="text-xs text-band-sage-muted mt-0.5 tabular-nums">
                          {formatNumber(q.answer_count)}{' '}
                          {q.answer_count === 1 ? 'answer' : 'answers'} ·{' '}
                          {formatRelativeTime(q.created_at)}
                        </p>
                      </div>
                      <span
                        className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-semibold border capitalize ${qaStatusClasses(
                          q.status
                        )}`}
                      >
                        {q.status}
                      </span>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="text-sm text-band-sage-muted">
                  No submitted questions recorded on {portal.guild_name} yet.
                </p>
              )}
            </section>

            {/* Section 4: Privacy, Appeals, Profile & Supporter Hairline Grid */}
            <section id="act-privacy" className="bg-card">
              <div className="px-5 sm:px-7 py-4 border-b border-line flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="font-atlas text-xl font-extrabold tracking-tight text-ink">
                    Privacy &amp; Account Controls
                  </h2>
                  <p className="text-xs text-ink-muted mt-0.5">
                    Review your profile, appeal moderation actions, manage links to donations, or
                    export your data.
                  </p>
                </div>
                <Link
                  to={withGuildQuery('/privacy', effectiveGuildId)}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-full border border-ink/30 bg-canvas hover:bg-hover text-ink text-xs font-semibold px-3.5 py-1.5"
                >
                  Privacy &amp; Data Export
                  <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                </Link>
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 divide-line">
                {/* Profile */}
                <Link
                  to={withGuildQuery('/profile', effectiveGuildId)}
                  className="group p-5 sm:p-6 md:border-r md:border-b border-line hover:bg-hover/50 transition-colors flex flex-col justify-between gap-4 [overflow-wrap:anywhere]"
                >
                  <div className="space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-atlas text-base font-bold text-ink group-hover:text-accent-ink">
                        Community Profile &amp; Birthday
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    {portal.profile.paused ? (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        Your profile is paused. You can manage it without making it visible again.
                      </p>
                    ) : portal.profile.has_profile ? (
                      <div className="space-y-1 text-sm text-ink-secondary">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-semibold text-ink">
                            {portal.profile.display_name || portal.display_name}
                          </span>
                          {portal.profile.pronouns && (
                            <span className="px-2 py-0.5 rounded-full border border-line bg-canvas text-xs text-ink-muted">
                              {portal.profile.pronouns}
                            </span>
                          )}
                          {portal.profile.timezone && (
                            <span className="text-xs text-ink-muted">
                              {portal.profile.timezone}
                            </span>
                          )}
                        </div>
                        {portal.profile.bio_preview && (
                          <p className="text-xs text-ink-muted line-clamp-2 leading-relaxed">
                            {portal.profile.bio_preview}
                          </p>
                        )}
                      </div>
                    ) : (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        {portal.is_guild_member
                          ? 'Add your pronouns, short bio, timezone, or optional birthday shout-out.'
                          : 'You have no saved profile for this server.'}
                      </p>
                    )}
                  </div>
                  <div className="flex items-center justify-between text-xs text-ink-muted">
                    <span>
                      Birthday:{' '}
                      <strong className="text-ink-secondary">
                        {portal.profile.paused || portal.profile.birthday_opted_out
                          ? 'Shout-outs paused'
                          : portal.profile.birthday_set
                            ? 'Set'
                            : 'Not set'}
                      </strong>
                    </span>
                    <span className="font-semibold text-accent-ink">
                      {portal.profile.paused || !portal.is_guild_member ? 'Manage Profile' : 'Edit Profile'}
                    </span>
                  </div>
                </Link>

                {/* Appeals */}
                <Link
                  to={withGuildQuery('/appeals', effectiveGuildId)}
                  className="group p-5 sm:p-6 md:border-b border-line hover:bg-hover/50 transition-colors flex flex-col justify-between gap-4"
                >
                  <div className="space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-atlas text-base font-bold text-ink group-hover:text-accent-ink">
                        Moderation History &amp; Appeals
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    {portal.appeals.total_appealable_cases === 0 ? (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        All clear: you have no appealable moderation cases on {portal.guild_name}.
                      </p>
                    ) : (
                      <div className="space-y-1.5 text-xs">
                        {(portal.appeals.recent_cases || []).slice(0, 2).map((c) => (
                          <div
                            key={c.id}
                            className="flex items-center justify-between gap-2 py-1 border-b border-line/70 last:border-b-0"
                          >
                            <span className="truncate text-ink">
                              <strong>{humanizeAction(c.action)}</strong>: {c.reason || 'No reason'}
                            </span>
                            <span className="shrink-0 font-mono text-[11px] uppercase text-ink-muted">
                              {c.appeal_result ? appealResult(c.appeal_result).label : 'Not appealed'}
                            </span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="flex items-center justify-between text-xs text-ink-muted tabular-nums">
                    <span>
                      {formatNumber(portal.appeals.total_appealable_cases)}{' '}
                      {portal.appeals.total_appealable_cases === 1 ? 'case' : 'cases'} ·{' '}
                      {formatNumber(portal.appeals.active_appeals_count)} waiting for a decision
                    </span>
                    <span className="font-semibold text-accent-ink">View Appeals</span>
                  </div>
                </Link>

                {/* Supporter */}
                <Link
                  to={withGuildQuery('/donate', effectiveGuildId)}
                  className="group p-5 sm:p-6 md:border-r border-line hover:bg-hover/50 transition-colors flex flex-col justify-between gap-4"
                >
                  <div className="space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-atlas text-base font-bold text-ink group-hover:text-accent-ink">
                        Supporter Role &amp; Givebutter
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    <p className="text-xs text-ink-muted leading-relaxed">
                      {!portal.supporter_privacy.donations_enabled
                        ? 'Givebutter supporter linking is managed on eligible primary and network servers.'
                        : portal.supporter_privacy.has_supporter_link
                          ? 'Thank you for supporting the community. Your verified supporter link is active.'
                          : 'Link your Givebutter contribution email with a one-time code to claim your Supporter role.'}
                    </p>
                  </div>
                  <div className="flex items-center justify-between text-xs text-ink-muted">
                    <span>
                      Status:{' '}
                      <strong className="text-ink-secondary">
                        {portal.supporter_privacy.has_supporter_link
                          ? 'Active Supporter'
                          : portal.supporter_privacy.donations_enabled
                            ? 'Available'
                            : 'Unavailable on this server'}
                      </strong>
                    </span>
                    <span className="font-semibold text-accent-ink">Open Supporter Portal</span>
                  </div>
                </Link>

                {/* Privacy */}
                <Link
                  to={withGuildQuery('/privacy', effectiveGuildId)}
                  className="group p-5 sm:p-6 hover:bg-hover/50 transition-colors flex flex-col justify-between gap-4"
                >
                  <div className="space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-atlas text-base font-bold text-ink group-hover:text-accent-ink">
                        Privacy &amp; Data Controls
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    {(portal.supporter_privacy.active_restriction_labels || []).length > 0 ? (
                      <div className="flex flex-wrap gap-1.5">
                        {portal.supporter_privacy.active_restriction_labels.map((label) => (
                          <span
                            key={label}
                            className="px-2 py-0.5 rounded-full bg-ochre-bg border border-ochre-border text-ochre-ink text-xs font-medium"
                          >
                            {label} paused
                          </span>
                        ))}
                      </div>
                    ) : (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        Export your data archive, review active consents, or pause XP, Tomato Game,
                        birthdays, or check-in DMs anytime.
                      </p>
                    )}
                  </div>
                  <div className="flex items-center justify-between text-xs text-ink-muted tabular-nums">
                    <span>
                      {formatNumber(portal.supporter_privacy.active_restrictions_count)} paused ·{' '}
                      {formatNumber(portal.supporter_privacy.active_consents_count)} active{' '}
                      {portal.supporter_privacy.active_consents_count === 1
                        ? 'consent'
                        : 'consents'}
                    </span>
                    <span className="font-semibold text-accent-ink">Manage Privacy</span>
                  </div>
                </Link>
              </div>
            </section>
          </div>
        </div>
      ) : null}
    </MemberAtlasShell>
  );
}
