import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowRightOnRectangleIcon,
  ChatBubbleLeftRightIcon,
  FireIcon,
  GlobeAltIcon,
  HeartIcon,
  IdentificationIcon,
  LockClosedIcon,
  ScaleIcon,
  ShieldCheckIcon,
  SparklesIcon,
  TrophyIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import MemberPortalHeader from '../components/MemberPortalHeader';
import MemberServerPicker from '../components/MemberServerPicker';
import AnimatedNumber from '../components/AnimatedNumber';
import SpotlightSurface from '../components/SpotlightSurface';
import { formatNumber, formatRelativeTime, humanizeAction, parseTimestamp } from '../utils/format';

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

const GOOSE_AMMO_META = {
  splat_grenade: { label: 'Splat Grenade', emoji: '💣' },
  golden_tomato: { label: 'Golden Goose Tomato', emoji: '✨' },
  boomerang_tomato: { label: 'Boomerang Tomato', emoji: '🪃' },
  stealth_tomato: { label: 'Stealth Tomato', emoji: '🥷' },
  honkinator: { label: 'The Honkinator', emoji: '🎺' },
};

function humanizeAmmo(ammoType) {
  const key = String(ammoType || '').toLowerCase();
  if (GOOSE_AMMO_META[key]) return GOOSE_AMMO_META[key];
  const label = key
    .split('_')
    .filter(Boolean)
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join(' ');
  return { label: label || 'Special Ammo', emoji: '🪿' };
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
      classes: 'bg-inset border-line text-ink-muted',
    };
  }
  if (mode === 'basil_only') {
    return {
      label: 'Basil-Only Mode',
      classes: 'bg-sage-bg border-sage-border text-sage-ink',
    };
  }
  return {
    label: 'Full Game',
    classes: 'bg-accent-soft border-accent-border text-accent-ink',
  };
}

export default function MemberPortal() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;

  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [member, setMember] = useState(null);
  const [portal, setPortal] = useState(null);
  const [error, setError] = useState(null);
  const [signingOut, setSigningOut] = useState(false);
  const [authErrorParam] = useState(() =>
    new URLSearchParams(window.location.search).get('auth_error')
  );

  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    if (params.has('auth_error')) {
      params.delete('auth_error');
      const next = params.toString();
      window.history.replaceState(
        {},
        '',
        `${window.location.pathname}${next ? `?${next}` : ''}${window.location.hash}`
      );
    }
  }, []);

  const handleSelectGuild = useCallback(
    (gid, _guild, opts = {}) => {
      const next = new URLSearchParams(searchParams);
      if (gid) next.set('guild_id', gid);
      else next.delete('guild_id');
      setSearchParams(next, { replace: Boolean(opts.replace) });
      if (gid !== selectedGuildId) {
        setPortal(null);
        setError(null);
      }
    },
    [searchParams, setSearchParams, selectedGuildId]
  );

  const loadPortal = useCallback(
    async (isRefresh = false, guildId = selectedGuildId) => {
      const seq = ++requestSeqRef.current;
      if (abortRef.current) {
        abortRef.current.abort();
      }
      const controller = new AbortController();
      abortRef.current = controller;

      if (isRefresh) {
        setRefreshing(true);
      } else {
        setLoading(true);
        setPortal(null);
      }
      setError(null);

      let meResolved = false;
      try {
        const me = await apiFetch('/api/member/me', {
          suppressUnauthorized: true,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        meResolved = true;
        setMember(me);

        const data = await apiFetch('/api/member/portal', {
          suppressUnauthorized: true,
          guildId,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        setPortal(data);
        setError(null);
      } catch (err) {
        if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        if (err.status === 401 || (!meResolved && err.status === 403)) {
          setMember(null);
          setPortal(null);
          setError(null);
        } else {
          const msg = err.message || 'Could not load your Member Hub right now.';
          if (isRefresh) {
            toast.error(msg);
          } else {
            setPortal(null);
            setError(msg);
          }
        }
      } finally {
        if (seq === requestSeqRef.current) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [selectedGuildId, toast]
  );

  useEffect(() => {
    document.title = 'My Member Hub · WLM Community';
    setPortal(null);
    setError(null);
    loadPortal(false, selectedGuildId);
    return () => {
      if (abortRef.current) abortRef.current.abort();
    };
  }, [loadPortal, selectedGuildId]);

  const handleSignOut = async () => {
    try {
      setSigningOut(true);
      await apiFetch('/api/auth/logout', { method: 'POST', suppressUnauthorized: true });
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
    portal && (!selectedGuildId || portal.guild_id === selectedGuildId)
  );
  const isSwitchingGuild = Boolean(portal && !portalMatchesGuild);
  const effectiveGuildId = selectedGuildId || (portalMatchesGuild ? portal?.guild_id : null) || null;
  const xpPct =
    portal?.xp && portal.xp.xp_for_next_level > 0
      ? Math.min(100, Math.round((portal.xp.xp_into_level / portal.xp.xp_for_next_level) * 100))
      : 0;
  const splattedDate = portal?.tomato?.splatted_until
    ? parseTimestamp(portal.tomato.splatted_until)
    : null;
  const isCurrentlySplatted = Boolean(splattedDate && splattedDate.getTime() > Date.now());
  const modePill = playModePill(portal?.tomato?.play_mode);

  return (
    <div className="min-h-screen wlm-atelier-bg text-ink">
      <div className="max-w-5xl mx-auto px-4 py-6 sm:py-8 space-y-6">
        <MemberPortalHeader activePortal="portal" selectedGuildId={effectiveGuildId} />

        {authErrorParam && (
          <div
            role="alert"
            className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-sm text-ochre-ink"
          >
            {AUTH_ERROR_MESSAGES[authErrorParam] ||
              'Discord sign-in could not be completed. Please try again.'}
          </div>
        )}

        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={effectiveGuildId}
          onSelectGuild={handleSelectGuild}
          allowExternalSelection
        />

        {loading || isSwitchingGuild ? (
          <div className="wlm-surface p-8 text-center space-y-3">
            <div className="inline-flex h-10 w-10 items-center justify-center rounded-full bg-accent-soft border border-accent-border text-accent-ink">
              <ArrowPathIcon className="h-5 w-5 animate-spin" aria-hidden="true" />
            </div>
            <p className="text-sm text-ink-secondary">Loading your Member Hub...</p>
          </div>
        ) : !member ? (
          <motion.section
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.34, ease: [0.16, 1, 0.3, 1] }}
            className="wlm-surface p-6 sm:p-8 space-y-6"
          >
            <div className="max-w-2xl space-y-2.5">
              <span className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-accent-soft border border-accent-border text-accent-ink">
                <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                Unified Member Self-Service
              </span>
              <h1 className="font-display text-2xl sm:text-3xl font-bold tracking-tight text-ink">
                Welcome to your Member Hub
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Sign in with Discord to see your live XP level progress, Tomato Game 2.0 stats &amp;
                Goose arsenal, Community Q&amp;A activity, profile card, supporter perks, appeals,
                and privacy controls in one calm home.
              </p>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3 text-xs">
              {[
                {
                  icon: SparklesIcon,
                  title: 'XP & Level Progress',
                  desc: 'Track all-time, 7-day, and 30-day standing plus your next role reward.',
                },
                {
                  icon: FireIcon,
                  title: 'Tomato & Goose Stats',
                  desc: 'View coins, daily streak, 7-item pouch, Basil/Caprese counts & active ammo.',
                },
                {
                  icon: ChatBubbleLeftRightIcon,
                  title: 'Community Q&A',
                  desc: 'See your submitted questions, review status, and answers shared.',
                },
                {
                  icon: ShieldCheckIcon,
                  title: 'Profile, Appeals & Privacy',
                  desc: 'Jump straight into your bio, supporter badge, appeals, or data exports.',
                },
              ].map((feat) => {
                const Icon = feat.icon;
                return (
                  <div key={feat.title} className="wlm-inset p-3.5 space-y-1.5">
                    <Icon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                    <p className="font-semibold text-ink">{feat.title}</p>
                    <p className="text-ink-muted leading-snug">{feat.desc}</p>
                  </div>
                );
              })}
            </div>

            <div className="flex flex-wrap items-center gap-3 pt-1">
              <a
                href={loginUrl}
                className="wlm-pressable inline-flex items-center gap-2 rounded-xl bg-accent hover:bg-accent-hover text-on-accent font-semibold text-sm px-5 py-3 shadow-sm transition-colors"
              >
                <span>Sign in with Discord</span>
                <ArrowRightIcon className="h-4 w-4" aria-hidden="true" />
              </a>
              <Link
                to={withGuildQuery('/leaderboard', selectedGuildId)}
                className="wlm-pressable inline-flex items-center gap-2 rounded-xl border border-line bg-card hover:bg-hover text-ink font-semibold text-sm px-4 py-3 transition-colors"
              >
                <TrophyIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                <span>Browse Public Leaderboards</span>
              </Link>
            </div>
          </motion.section>
        ) : error ? (
          <div
            role="alert"
            className="wlm-surface p-6 border-clay-border bg-clay-bg/40 flex flex-wrap items-center justify-between gap-4"
          >
            <div className="space-y-1">
              <p className="text-sm font-semibold text-clay-ink">Couldn&apos;t load your Member Hub</p>
              <p className="text-xs text-ink-secondary">{error}</p>
            </div>
            <button
              type="button"
              onClick={() => loadPortal(false, selectedGuildId)}
              className="wlm-pressable rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-xs font-semibold px-4 py-2"
            >
              Try Again
            </button>
          </div>
        ) : portalMatchesGuild && portal ? (
          <motion.div
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.32, ease: [0.16, 1, 0.3, 1] }}
            className="space-y-6"
          >
            {/* Identity Hero Strip */}
            <section className="wlm-surface p-5 sm:p-6 flex flex-wrap items-center justify-between gap-4">
              <div className="flex items-center gap-4 min-w-0">
                {portal.avatar_url ? (
                  <img
                    src={portal.avatar_url}
                    alt={portal.display_name}
                    className="h-14 w-14 rounded-2xl object-cover border border-line shadow-xs shrink-0"
                  />
                ) : (
                  <div className="h-14 w-14 rounded-2xl bg-accent-soft border border-accent-border text-accent-ink font-display font-bold text-xl flex items-center justify-center shrink-0">
                    {(portal.display_name || '?').slice(0, 1).toUpperCase()}
                  </div>
                )}
                <div className="min-w-0 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="font-display text-xl sm:text-2xl font-bold tracking-tight text-ink truncate">
                      {portal.display_name}
                    </h1>
                    {portal.supporter_privacy?.has_supporter_link && (
                      <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-sage-bg border border-sage-border text-sage-ink">
                        <HeartIcon className="h-3 w-3" aria-hidden="true" />
                        Verified Supporter
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
                    <span>@{portal.username}</span>
                    <span aria-hidden="true">·</span>
                    <span className="font-medium text-ink-secondary">{portal.guild_name}</span>
                    {portal.network_name && (
                      <>
                        <span aria-hidden="true">·</span>
                        <span className="inline-flex items-center gap-1 text-accent-ink font-medium">
                          <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          {portal.network_name}
                        </span>
                      </>
                    )}
                  </div>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  disabled={refreshing}
                  onClick={() => loadPortal(true, selectedGuildId)}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-card hover:bg-hover text-ink-secondary hover:text-ink text-xs font-semibold px-3 py-2"
                >
                  <ArrowPathIcon
                    className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`}
                    aria-hidden="true"
                  />
                  Refresh
                </button>
                <button
                  type="button"
                  disabled={signingOut}
                  onClick={handleSignOut}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl border border-line bg-inset hover:bg-hover text-ink-secondary hover:text-ink text-xs font-semibold px-3 py-2"
                >
                  <ArrowRightOnRectangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  {signingOut ? 'Signing out...' : 'Sign Out'}
                </button>
              </div>
            </section>

            {!portal.is_guild_member && (
              <div
                role="status"
                className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-sm text-ochre-ink leading-relaxed"
              >
                You are not currently a member of <strong>{portal.guild_name}</strong>. You can
                still review your moderation history, submit or track appeals, and manage your
                privacy &amp; data requests below.
              </div>
            )}

            {/* Main 2-Column Activity Grid */}
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-6">
              {/* XP & Level Progress Card */}
              <section className="wlm-surface p-5 sm:p-6 flex flex-col justify-between gap-5">
                <div className="space-y-4">
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="flex items-center gap-2.5">
                      <div className="h-9 w-9 rounded-xl bg-accent-soft border border-accent-border text-accent-ink flex items-center justify-center">
                        <SparklesIcon className="h-5 w-5" aria-hidden="true" />
                      </div>
                      <div>
                        <h2 className="font-display text-base font-bold text-ink">
                          XP &amp; Level Progress
                        </h2>
                        <p className="text-xs text-ink-muted">Per-server activity standing</p>
                      </div>
                    </div>
                    {portal.xp.effective_multiplier > 1.0 && (
                      <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-sage-bg border border-sage-border text-sage-ink tabular-nums">
                        {portal.xp.effective_multiplier.toFixed(2).replace(/\.00$/, '')}x XP Boost
                      </span>
                    )}
                  </div>

                  {portal.xp.xp_opted_out ? (
                    <div className="wlm-inset p-4 space-y-2 text-sm text-ink-secondary">
                      <p className="font-semibold text-ink">XP tracking is currently paused</p>
                      <p className="text-xs leading-relaxed">
                        You have an active XP tracking restriction, so your messages do not earn XP
                        and your account is excluded from public leaderboards.
                      </p>
                      <Link
                        to={withGuildQuery('/privacy', effectiveGuildId)}
                        className="inline-flex items-center gap-1 text-xs font-semibold text-accent-ink hover:underline"
                      >
                        Manage in Privacy Settings
                        <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      </Link>
                    </div>
                  ) : (
                    <>
                      <div className="grid grid-cols-3 gap-3">
                        <div className="wlm-inset p-3.5">
                          <p className="text-[11px] text-ink-muted font-medium">Current Level</p>
                          <p className="font-display text-2xl font-extrabold text-ink mt-0.5">
                            Lv <AnimatedNumber value={portal.xp.level} />
                          </p>
                        </div>
                        <div className="wlm-inset p-3.5">
                          <p className="text-[11px] text-ink-muted font-medium">Total XP</p>
                          <p className="font-display text-2xl font-extrabold text-accent-ink mt-0.5">
                            <AnimatedNumber value={portal.xp.total_xp} />
                          </p>
                        </div>
                        <div className="wlm-inset p-3.5">
                          <p className="text-[11px] text-ink-muted font-medium">All-Time Rank</p>
                          <p className="font-display text-2xl font-extrabold text-ink mt-0.5 tabular-nums">
                            {portal.xp.all_time_rank ? `#${formatNumber(portal.xp.all_time_rank)}` : '—'}
                          </p>
                        </div>
                      </div>

                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-xs">
                          <span className="font-medium text-ink-secondary">
                            Progress to Level {portal.xp.level + 1}
                          </span>
                          <span className="tabular-nums text-ink-muted">
                            {formatNumber(portal.xp.xp_into_level)} /{' '}
                            {formatNumber(portal.xp.xp_for_next_level)} XP ({xpPct}%)
                          </span>
                        </div>
                        <div className="h-2.5 w-full rounded-full bg-inset border border-line overflow-hidden">
                          <div
                            className="h-full rounded-full bg-accent transition-all duration-500"
                            style={{ width: `${xpPct}%` }}
                          />
                        </div>
                      </div>

                      <div className="grid grid-cols-2 gap-2.5 text-xs">
                        <div className="rounded-xl border border-line bg-card/60 px-3 py-2.5 flex items-center justify-between gap-2">
                          <span className="text-ink-muted">Last 7 Days</span>
                          <span className="font-semibold text-ink tabular-nums">
                            {formatNumber(portal.xp.xp_7d)} XP
                            {portal.xp.rank_7d ? ` · #${formatNumber(portal.xp.rank_7d)}` : ''}
                          </span>
                        </div>
                        <div className="rounded-xl border border-line bg-card/60 px-3 py-2.5 flex items-center justify-between gap-2">
                          <span className="text-ink-muted">Last 30 Days</span>
                          <span className="font-semibold text-ink tabular-nums">
                            {formatNumber(portal.xp.xp_30d)} XP
                            {portal.xp.rank_30d ? ` · #${formatNumber(portal.xp.rank_30d)}` : ''}
                          </span>
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-2 text-xs">
                        {portal.xp.xp_to_next_rank != null && (
                          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-ochre-bg border border-ochre-border text-ochre-ink font-medium tabular-nums">
                            {formatNumber(portal.xp.xp_to_next_rank)} XP to climb one rank
                          </span>
                        )}
                        {portal.xp.next_role_reward && (
                          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-accent-soft border border-accent-border text-accent-ink font-medium">
                            Next role at Lv {portal.xp.next_role_reward.level}:{' '}
                            <strong>{portal.xp.next_role_reward.role_name}</strong>
                          </span>
                        )}
                      </div>
                    </>
                  )}
                </div>

                {portal.public_leaderboard_enabled && (
                  <div className="pt-3 border-t border-line flex items-center justify-between">
                    <span className="text-xs text-ink-muted">See how the community stacks up</span>
                    <Link
                      to={withGuildQuery('/leaderboard', effectiveGuildId)}
                      className="inline-flex items-center gap-1.5 text-xs font-semibold text-accent-ink hover:underline"
                    >
                      <TrophyIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Open XP Leaderboard
                    </Link>
                  </div>
                )}
              </section>

              {/* Tomato Game 2.0 & Goose Arsenal Card */}
              <section className="wlm-surface p-5 sm:p-6 flex flex-col justify-between gap-5">
                <div className="space-y-4">
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="flex items-center gap-2.5">
                      <div className="h-9 w-9 rounded-xl bg-clay-bg border border-clay-border text-clay-ink flex items-center justify-center text-lg">
                        <span aria-hidden="true">🍅</span>
                      </div>
                      <div>
                        <h2 className="font-display text-base font-bold text-ink">
                          Tomato Game 2.0 &amp; Goose Arsenal
                        </h2>
                        <p className="text-xs text-ink-muted">{portal.tomato.player_title}</p>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <span
                        className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-[11px] font-semibold border ${modePill.classes}`}
                      >
                        {modePill.label}
                      </span>
                      {portal.tomato.shared_across_network && (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-accent-soft border border-accent-border text-accent-ink">
                          <GlobeAltIcon className="h-3 w-3" aria-hidden="true" />
                          Shared
                        </span>
                      )}
                    </div>
                  </div>

                  {isCurrentlySplatted && (
                    <div className="rounded-xl bg-clay-bg border border-clay-border px-3.5 py-2 text-xs text-clay-ink font-medium">
                      Currently splatted — clears {formatRelativeTime(portal.tomato.splatted_until)}.
                    </div>
                  )}

                  {portal.tomato.game_opted_out ? (
                    <div className="wlm-inset p-4 space-y-2 text-sm text-ink-secondary">
                      <p className="font-semibold text-ink">Tomato Game participation is paused</p>
                      <p className="text-xs leading-relaxed">
                        You are opted out of Tomato Game throwing and public game leaderboards. Use{' '}
                        <code className="text-xs">/tomato</code> in Discord or adjust your{' '}
                        <Link
                          to={withGuildQuery('/privacy', effectiveGuildId)}
                          className="text-accent-ink font-semibold hover:underline"
                        >
                          Privacy Settings
                        </Link>{' '}
                        anytime.
                      </p>
                    </div>
                  ) : (
                    <>
                      <div className="grid grid-cols-3 gap-3">
                        <div className="wlm-inset p-3.5">
                          <p className="text-[11px] text-ink-muted font-medium">Tomato Coins</p>
                          <p className="font-display text-2xl font-extrabold text-ochre-ink mt-0.5">
                            <AnimatedNumber value={portal.tomato.coins} />
                          </p>
                        </div>
                        <div className="wlm-inset p-3.5">
                          <p className="text-[11px] text-ink-muted font-medium">Daily Streak</p>
                          <p className="font-display text-2xl font-extrabold text-ink mt-0.5">
                            <AnimatedNumber value={portal.tomato.daily_streak} />
                            <span className="text-xs font-medium text-ink-muted ml-1">d</span>
                          </p>
                          <p className="text-[10px] text-ink-muted tabular-nums">
                            Best: {formatNumber(portal.tomato.best_daily_streak)}d
                          </p>
                        </div>
                        <div className="wlm-inset p-3.5">
                          <p className="text-[11px] text-ink-muted font-medium">Duels</p>
                          <p className="font-display text-2xl font-extrabold text-ink mt-0.5 tabular-nums">
                            {formatNumber(portal.tomato.duels_won)}W
                            <span className="text-sm font-semibold text-ink-muted">
                              /{formatNumber(portal.tomato.duels_lost)}L
                            </span>
                          </p>
                        </div>
                      </div>

                      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs">
                        {[
                          { label: 'Thrown', value: formatNumber(portal.tomato.tomatoes_thrown) },
                          { label: 'Landed', value: formatNumber(portal.tomato.tomatoes_landed) },
                          { label: 'Dodged', value: formatNumber(portal.tomato.tomatoes_dodged) },
                          {
                            label: 'Best Reflex',
                            value: portal.tomato.fastest_dodge_ms
                              ? `${formatNumber(portal.tomato.fastest_dodge_ms)} ms`
                              : '—',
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
                            label: 'Basil Gifted',
                            value: `${formatNumber(portal.tomato.basil_given)} 🌿`,
                          },
                          {
                            label: 'Caprese Plated',
                            value: `${formatNumber(portal.tomato.caprese_plated)} 🥗`,
                          },
                        ].map((stat) => (
                          <div
                            key={stat.label}
                            className="rounded-xl border border-line bg-card/60 px-2.5 py-2"
                          >
                            <p className="text-[10px] text-ink-muted truncate">{stat.label}</p>
                            <p className="font-semibold text-ink tabular-nums mt-0.5">
                              {stat.value}
                            </p>
                          </div>
                        ))}
                      </div>

                      {/* 7-Item Inventory Pouch */}
                      <div className="space-y-2">
                        <div className="flex items-center justify-between">
                          <p className="text-[11px] font-semibold uppercase tracking-wider text-ink-muted">
                            Tomato Pouch
                          </p>
                          {portal.tomato.basil_buff_charges > 0 && (
                            <span className="text-[11px] font-medium text-sage-ink tabular-nums">
                              🌿 {formatNumber(portal.tomato.basil_buff_charges)} Basil Buff{' '}
                              {portal.tomato.basil_buff_charges === 1 ? 'charge' : 'charges'}
                            </span>
                          )}
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {(portal.tomato.inventory || []).map((item) => (
                            <span
                              key={item.name}
                              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border text-xs tabular-nums ${
                                item.quantity > 0
                                  ? 'bg-card border-line text-ink font-medium'
                                  : 'bg-inset/60 border-line/60 text-ink-muted opacity-70'
                              }`}
                            >
                              <span aria-hidden="true">{item.emoji}</span>
                              <span>{item.name}</span>
                              <span className="font-bold">×{formatNumber(item.quantity)}</span>
                            </span>
                          ))}
                        </div>
                      </div>

                      {/* Active 72h Goose Arsenal */}
                      <div className="space-y-2">
                        <p className="text-[11px] font-semibold uppercase tracking-wider text-ink-muted">
                          Active Goose Arsenal (72h)
                        </p>
                        {(portal.tomato.goose_arsenal || []).length === 0 ? (
                          <p className="text-xs text-ink-muted">
                            No special Goose ammo active right now — feed the Goose during a rampage
                            to earn rare drops.
                          </p>
                        ) : (
                          <div className="flex flex-wrap gap-2">
                            {portal.tomato.goose_arsenal.map((ammo, idx) => {
                              const meta = humanizeAmmo(ammo.ammo_type);
                              return (
                                <div
                                  key={`${ammo.ammo_type}-${idx}`}
                                  className="inline-flex items-center gap-2 rounded-xl bg-ochre-bg/70 border border-ochre-border px-3 py-1.5 text-xs text-ochre-ink"
                                >
                                  <span aria-hidden="true">{meta.emoji}</span>
                                  <span className="font-semibold">
                                    {meta.label} ×{formatNumber(ammo.quantity)}
                                  </span>
                                  {ammo.remaining_uses != null && (
                                    <span className="tabular-nums opacity-85">
                                      ({formatNumber(ammo.remaining_uses)} uses)
                                    </span>
                                  )}
                                  <span className="text-[11px] opacity-75">
                                    · expires {formatRelativeTime(ammo.expires_at)}
                                  </span>
                                </div>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    </>
                  )}
                </div>

                {portal.public_leaderboard_enabled && (
                  <div className="pt-3 border-t border-line flex items-center justify-between">
                    <span className="text-xs text-ink-muted">Compare across all 11 categories</span>
                    <Link
                      to={withGuildQuery('/leaderboard?tab=tomato', effectiveGuildId)}
                      className="inline-flex items-center gap-1.5 text-xs font-semibold text-accent-ink hover:underline"
                    >
                      <TrophyIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Open Tomato Leaderboard
                    </Link>
                  </div>
                )}
              </section>
            </div>

            {/* Community Q&A Activity Card */}
            <section className="wlm-surface p-5 sm:p-6 space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-2.5">
                  <div className="h-9 w-9 rounded-xl bg-sage-bg border border-sage-border text-sage-ink flex items-center justify-center">
                    <ChatBubbleLeftRightIcon className="h-5 w-5" aria-hidden="true" />
                  </div>
                  <div>
                    <h2 className="font-display text-base font-bold text-ink">
                      My Community Q&amp;A Activity
                    </h2>
                    <p className="text-xs text-ink-muted">
                      Your submitted questions and answers in {portal.guild_name}
                    </p>
                  </div>
                </div>
                {portal.qa.qa_opted_out && (
                  <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-inset border border-line text-ink-muted">
                    Q&amp;A Paused
                  </span>
                )}
              </div>

              {!portal.qa.qa_enabled && portal.qa.total_questions === 0 && portal.qa.total_answers === 0 ? (
                <p className="text-xs text-ink-muted">
                  Community Q&amp;A is not currently active on this server.
                </p>
              ) : (
                <>
                  <div className="grid grid-cols-2 sm:grid-cols-4 gap-3">
                    {[
                      { label: 'Questions Asked', value: portal.qa.total_questions },
                      { label: 'Approved', value: portal.qa.approved_questions },
                      { label: 'Pending Review', value: portal.qa.pending_questions },
                      { label: 'Answers Shared', value: portal.qa.total_answers },
                    ].map((metric) => (
                      <div key={metric.label} className="wlm-inset p-3">
                        <p className="text-[11px] text-ink-muted">{metric.label}</p>
                        <p className="font-display text-xl font-bold text-ink mt-0.5 tabular-nums">
                          {formatNumber(metric.value)}
                        </p>
                      </div>
                    ))}
                  </div>

                  {(portal.qa.recent_questions || []).length > 0 && (
                    <div className="divide-y divide-line border border-line rounded-xl overflow-hidden bg-card/60">
                      {portal.qa.recent_questions.map((q) => (
                        <div
                          key={q.id}
                          className="px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs"
                        >
                          <div className="min-w-0 flex-1">
                            <p className="font-semibold text-ink truncate">{q.title}</p>
                            <p className="text-ink-muted mt-0.5">
                              {formatNumber(q.answer_count)}{' '}
                              {q.answer_count === 1 ? 'answer' : 'answers'} ·{' '}
                              {formatRelativeTime(q.created_at)}
                            </p>
                          </div>
                          <span
                            className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-[11px] font-semibold border capitalize ${qaStatusClasses(
                              q.status
                            )}`}
                          >
                            {q.status}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </>
              )}
            </section>

            {/* Self-Service Shortcut Cards */}
            <section className="space-y-3">
              <div className="flex items-center justify-between">
                <h2 className="font-display text-sm font-bold uppercase tracking-wider text-ink-muted">
                  Self-Service Portals &amp; Account Controls
                </h2>
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                {/* Community Profile & Birthday */}
                <SpotlightSurface
                  as={Link}
                  to={withGuildQuery('/profile', effectiveGuildId)}
                  className="group wlm-surface wlm-pressable p-5 flex flex-col justify-between gap-3 hover:border-line-strong transition-colors"
                >
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-2 font-display font-bold text-sm text-ink">
                        <IdentificationIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                        Community Profile &amp; Birthday
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    {portal.profile.has_profile ? (
                      <div className="space-y-1.5 text-xs text-ink-secondary">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-semibold text-ink">
                            {portal.profile.display_name || portal.display_name}
                          </span>
                          {portal.profile.pronouns && (
                            <span className="px-2 py-0.5 rounded-full bg-inset border border-line text-ink-muted">
                              {portal.profile.pronouns}
                            </span>
                          )}
                          {portal.profile.timezone && (
                            <span className="text-ink-muted">{portal.profile.timezone}</span>
                          )}
                        </div>
                        {portal.profile.bio_preview && (
                          <p className="text-ink-muted line-clamp-2 leading-relaxed">
                            {portal.profile.bio_preview}
                          </p>
                        )}
                      </div>
                    ) : (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        You haven&apos;t set up a community profile card yet. Add your pronouns,
                        bio, timezone, or optional birthday shout-out.
                      </p>
                    )}
                  </div>
                  <div className="flex items-center justify-between pt-2 border-t border-line text-[11px] text-ink-muted">
                    <span>
                      Birthday:{' '}
                      <strong className="text-ink-secondary">
                        {portal.profile.birthday_opted_out
                          ? 'Shout-outs paused'
                          : portal.profile.birthday_set
                            ? 'Set'
                            : 'Not set'}
                      </strong>
                    </span>
                    <span className="font-semibold text-accent-ink">Edit Profile</span>
                  </div>
                </SpotlightSurface>

                {/* Moderation History & Appeals */}
                <SpotlightSurface
                  as={Link}
                  to={withGuildQuery('/appeals', effectiveGuildId)}
                  className="group wlm-surface wlm-pressable p-5 flex flex-col justify-between gap-3 hover:border-line-strong transition-colors"
                >
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-2 font-display font-bold text-sm text-ink">
                        <ScaleIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                        Moderation History &amp; Appeals
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    {portal.appeals.total_appealable_cases === 0 ? (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        All clear — you have no appealable moderation cases on {portal.guild_name}.
                      </p>
                    ) : (
                      <div className="space-y-1.5 text-xs">
                        {(portal.appeals.recent_cases || []).slice(0, 2).map((c) => (
                          <div
                            key={c.id}
                            className="rounded-lg bg-inset/80 border border-line px-2.5 py-1.5 flex items-center justify-between gap-2"
                          >
                            <span className="truncate text-ink">
                              <strong>{humanizeAction(c.action)}</strong> — {c.reason || 'No reason'}
                            </span>
                            <span className="shrink-0 text-[10px] font-semibold uppercase text-ink-muted">
                              {c.appeal_status || 'Unappealed'}
                            </span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="flex items-center justify-between pt-2 border-t border-line text-[11px] text-ink-muted">
                    <span className="tabular-nums">
                      {formatNumber(portal.appeals.total_appealable_cases)}{' '}
                      {portal.appeals.total_appealable_cases === 1 ? 'case' : 'cases'} ·{' '}
                      {formatNumber(portal.appeals.active_appeals_count)} pending
                    </span>
                    <span className="font-semibold text-accent-ink">View Appeals</span>
                  </div>
                </SpotlightSurface>

                {/* Supporter Perks */}
                <SpotlightSurface
                  as={Link}
                  to={withGuildQuery('/donate', effectiveGuildId)}
                  className="group wlm-surface wlm-pressable p-5 flex flex-col justify-between gap-3 hover:border-line-strong transition-colors"
                >
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-2 font-display font-bold text-sm text-ink">
                        <HeartIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                        Supporter Role &amp; Givebutter
                      </span>
                      <ArrowRightIcon
                        className="h-4 w-4 text-ink-muted group-hover:text-accent-ink transition-transform group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </div>
                    <p className="text-xs text-ink-muted leading-relaxed">
                      {!portal.supporter_privacy.donations_enabled
                        ? 'Givebutter supporter linking is managed on eligible primary & network servers.'
                        : portal.supporter_privacy.has_supporter_link
                          ? 'Thank you for supporting the community! Your verified supporter link is active.'
                          : 'Link your Givebutter contribution email with a one-time verification code to claim your Supporter role.'}
                    </p>
                  </div>
                  <div className="flex items-center justify-between pt-2 border-t border-line text-[11px] text-ink-muted">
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
                </SpotlightSurface>

                {/* Privacy & Data Controls */}
                <SpotlightSurface
                  as={Link}
                  to={withGuildQuery('/privacy', effectiveGuildId)}
                  className="group wlm-surface wlm-pressable p-5 flex flex-col justify-between gap-3 hover:border-line-strong transition-colors"
                >
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-2 font-display font-bold text-sm text-ink">
                        <LockClosedIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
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
                            className="px-2 py-0.5 rounded-full bg-ochre-bg border border-ochre-border text-ochre-ink text-[11px] font-medium"
                          >
                            {label} paused
                          </span>
                        ))}
                      </div>
                    ) : (
                      <p className="text-xs text-ink-muted leading-relaxed">
                        Export your data, manage active consents, or pause XP tracking, Tomato Game,
                        birthday announcements, or check-in DMs anytime.
                      </p>
                    )}
                  </div>
                  <div className="flex items-center justify-between pt-2 border-t border-line text-[11px] text-ink-muted">
                    <span className="tabular-nums">
                      {formatNumber(portal.supporter_privacy.active_restrictions_count)} paused ·{' '}
                      {formatNumber(portal.supporter_privacy.active_consents_count)} active{' '}
                      {portal.supporter_privacy.active_consents_count === 1
                        ? 'consent'
                        : 'consents'}
                    </span>
                    <span className="font-semibold text-accent-ink">Manage Privacy</span>
                  </div>
                </SpotlightSurface>
              </div>
            </section>
          </motion.div>
        ) : null}
      </div>
    </div>
  );
}
