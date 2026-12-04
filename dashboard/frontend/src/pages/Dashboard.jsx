import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  CheckCircleIcon,
  ChevronDownIcon,
  ClockIcon,
  Cog6ToothIcon,
  ExclamationTriangleIcon,
  FlagIcon,
  InboxStackIcon,
  LightBulbIcon,
  LockClosedIcon,
  ShieldCheckIcon,
  SparklesIcon,
  UserGroupIcon,
  UsersIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, guildPath, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatUptime, pluralize } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import { OverviewSkeleton } from '../components/Skeleton';
import MolecularField from '../components/MolecularField';
import AnimatedNumber from '../components/AnimatedNumber';
import RadialHealthGauge from '../components/RadialHealthGauge';
import SpotlightSurface from '../components/SpotlightSurface';

function greetingForHour() {
  const hour = new Date().getHours();
  if (hour < 12) return 'Good morning';
  if (hour < 17) return 'Good afternoon';
  return 'Good evening';
}

function buildAttentionItems({ overview, activeGuild, caps, gid }) {
  if (!overview) return [];
  const items = [];
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canWelcome = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));
  const isAdmin = Boolean(caps && caps.is_admin);

  if (activeGuild && !activeGuild.setup_completed && isAdmin) {
    items.push({
      id: 'setup',
      tone: 'accent',
      icon: Cog6ToothIcon,
      title: 'Finish initial server setup',
      detail: 'Pick your moderation channels, onboarding roles, and optional bot modules.',
      cta: 'Open Setup',
      to: guildPath(gid, '/configuration'),
    });
  }

  if (canModerate && (overview.open_flags_count || 0) > 0) {
    items.push({
      id: 'flags',
      tone: 'warning',
      icon: FlagIcon,
      count: overview.open_flags_count,
      title: `${pluralize(overview.open_flags_count, 'open flag')} to review`,
      detail: 'Check active member warnings or channel flags that still need staff follow-up.',
      cta: 'Review Flags',
      to: guildPath(gid, '/moderation'),
    });
  }

  if (canModerate && (overview.active_locks_count || 0) > 0) {
    items.push({
      id: 'locks',
      tone: 'danger',
      icon: LockClosedIcon,
      count: overview.active_locks_count,
      title: `${pluralize(overview.active_locks_count, 'channel')} currently locked`,
      detail: 'Unlock channels when the conversation is ready to reopen.',
      cta: 'Manage Locks',
      to: guildPath(gid, '/moderation'),
    });
  }

  if (canModerate && (overview.active_ask_mod_count || 0) > 0) {
    items.push({
      id: 'ask-mod',
      tone: 'info',
      icon: InboxStackIcon,
      count: overview.active_ask_mod_count,
      title: `${pluralize(overview.active_ask_mod_count, 'active Ask a Mod thread')}`,
      detail: 'Private member questions currently open with your moderation team.',
      cta: 'Open Inbox',
      to: guildPath(gid, '/ask-a-mod'),
    });
  }

  if ((overview.pending_suggestions_count || 0) > 0) {
    items.push({
      id: 'suggestions',
      tone: 'accent',
      icon: LightBulbIcon,
      count: overview.pending_suggestions_count,
      title: `${pluralize(overview.pending_suggestions_count, 'suggestion')} awaiting approval`,
      detail: 'Approve or respond to community ideas before posting them for voting.',
      cta: 'Review Queue',
      to: guildPath(gid, '/suggestions'),
    });
  }

  if (canWelcome && (overview.ready_for_graduation_count || 0) > 0) {
    items.push({
      id: 'graduations',
      tone: 'success',
      icon: SparklesIcon,
      count: overview.ready_for_graduation_count,
      title: `${pluralize(overview.ready_for_graduation_count, 'member')} ready to graduate`,
      detail: 'New In Town members who reached the activity milestone for full membership.',
      cta: 'Welcome Wagon',
      to: guildPath(gid, '/welcome-wagon'),
    });
  }

  return items;
}

const TONE_BADGES = {
  danger: 'bg-clay-bg text-clay-ink border-clay-border',
  warning: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  success: 'bg-sage-bg text-sage-ink border-sage-border',
  info: 'bg-sky-bg text-sky-ink border-sky-border',
  accent: 'bg-accent-soft text-accent-ink border-accent-border',
};

const EASE_EXPO = [0.16, 1, 0.3, 1];

function Dashboard({ user, activeGuild = null }) {
  const toast = useToast();
  const { guildId } = useGuildMetadata();
  const { openDossier, refreshTick } = useDossier();
  const [overview, setOverview] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(() => {
    try {
      return window.localStorage.getItem('wlm_overview_shortcuts_open') === 'true';
    } catch {
      return false;
    }
  });

  const overviewRef = useRef(null);
  const gid = guildId || user?.guild_id || activeGuild?.guild_id || null;
  const caps = user?.capabilities;
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canWelcome = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));
  const isAdmin = Boolean(caps && caps.is_admin);
  const overviewGuard = useAbortableRequest();

  const loadOverview = useCallback(
    async (isRefresh = false) => {
      const { signal, isCurrent } = overviewGuard.begin();
      const hasData = Boolean(overviewRef.current);
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const data = await apiFetch('/api/overview', { signal });
        if (!isCurrent()) return;
        overviewRef.current = data;
        setOverview(data);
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
    [toast, overviewGuard]
  );

  useEffect(() => {
    loadOverview(Boolean(overviewRef.current));
  }, [refreshTick, loadOverview]);

  const toggleShortcuts = () => {
    setShortcutsOpen((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem('wlm_overview_shortcuts_open', String(next));
      } catch {
        // ignore
      }
      return next;
    });
  };

  const attentionItems = useMemo(
    () => buildAttentionItems({ overview, activeGuild, caps, gid }),
    [overview, activeGuild, caps, gid]
  );

  const roleShortcuts = useMemo(() => {
    const list = [
      {
        id: 'members',
        label: 'Member Directory',
        hint: 'Search members, view activity, or open a dossier.',
        to: guildPath(gid, '/members'),
      },
      {
        id: 'sam',
        label: 'Channel Health',
        hint: 'See channels that need a topic, pin, or permission check.',
        to: guildPath(gid, '/sam-reports'),
      },
    ];
    if (canWelcome) {
      list.unshift({
        id: 'ww',
        label: 'Welcome Wagon',
        hint: 'Check waiting-room arrivals and graduate ready newcomers.',
        to: guildPath(gid, '/welcome-wagon'),
      });
    }
    if (canModerate) {
      list.unshift({
        id: 'mod',
        label: 'Flags & Moderation',
        hint: 'Inspect warnings, cases, appeals, and channel locks.',
        to: guildPath(gid, '/moderation'),
      });
    }
    if (isAdmin) {
      list.push({
        id: 'config',
        label: 'Setup & Settings',
        hint: 'Verify channels, pronoun format, and bot permissions.',
        to: guildPath(gid, '/configuration'),
      });
    }
    return list.slice(0, 4);
  }, [gid, canWelcome, canModerate, isAdmin]);

  const healthScore =
    overview?.avg_sam_health_score !== null && overview?.avg_sam_health_score !== undefined
      ? Math.max(0, Math.min(100, Number(overview.avg_sam_health_score)))
      : null;

  const firstName = user?.display_name?.split(/\s+/)[0] || '';

  return (
    <PageGuideLayout
      pageKey="dashboard"
      title={overview?.guild_name ? `${overview.guild_name}` : 'Server Overview'}
      renderHeader={({ guideButton }) => (
        <motion.section
          initial={{ opacity: 0, y: 10 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.36, ease: EASE_EXPO }}
          className="wlm-surface relative overflow-hidden px-6 py-6 sm:px-7 sm:py-7"
        >
          <MolecularField density={16} />
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-0 bg-gradient-to-r from-card/85 via-card/50 to-transparent"
          />
          <div className="relative z-10 flex flex-wrap items-start justify-between gap-4">
            <div className="min-w-0 space-y-2">
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1.5 rounded-full bg-accent-soft border border-accent-border px-2.5 py-0.5 text-[11px] font-semibold text-accent-ink">
                  <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  {greetingForHour()}
                  {firstName ? `, ${firstName}` : ''}
                </span>
                {overview && (
                  <span className="inline-flex items-center gap-1.5 rounded-full bg-inset border border-line px-2.5 py-0.5 text-[11px] font-medium text-ink-secondary tabular-nums">
                    Uptime {formatUptime(overview.uptime_seconds)}
                  </span>
                )}
              </div>
              <h1 className="font-display text-2xl sm:text-3xl font-extrabold text-ink tracking-tight">
                {overview?.guild_name || activeGuild?.name || 'Server Overview'}
              </h1>
              <p className="text-sm text-ink-muted max-w-[62ch] leading-relaxed">
                Start with what needs your attention now, then review community health and recent activity.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={refreshing}
                onClick={() => loadOverview(true)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-sm font-medium bg-card/90 hover:bg-hover text-ink-secondary hover:text-ink border border-line shadow-2xs disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                {refreshing ? 'Refreshing...' : 'Refresh'}
              </button>
              {guideButton}
            </div>
          </div>
        </motion.section>
      )}
    >
      {loading && !overview ? (
        <OverviewSkeleton />
      ) : error && !overview ? (
        <div className="rounded-2xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
          <span>Could not load the overview: {error}</span>
          <button
            type="button"
            onClick={() => loadOverview(false)}
            className="wlm-pressable px-3.5 py-1.5 rounded-xl text-xs font-semibold bg-clay-fill text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : overview ? (
        <div className="space-y-6">
          {overview.bot_error && (
            <div className="rounded-2xl bg-clay-bg border border-clay-border p-4 text-sm text-clay-ink flex items-start gap-2.5">
              <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
              <div>
                <strong>Discord notice:</strong> {overview.bot_error}
              </div>
            </div>
          )}

          {/* 1. TRIAGE FIRST: Needs Attention Now */}
          <motion.section
            aria-labelledby="triage-heading"
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.36, delay: 0.05, ease: EASE_EXPO }}
            className="wlm-surface overflow-hidden"
          >
            <div className="px-6 py-4 border-b border-line flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 id="triage-heading" className="font-display text-base font-bold text-ink">
                  Needs Attention Now
                </h3>
                <p className="text-xs text-ink-muted mt-0.5">
                  {attentionItems.length > 0
                    ? `${pluralize(attentionItems.length, 'area')} with open items for your roles.`
                    : 'Everything assigned to your roles is calm and up to date.'}
                </p>
              </div>
              {attentionItems.length > 0 && (
                <span className="inline-flex items-center px-2.5 py-1 rounded-full text-xs font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border tabular-nums">
                  {attentionItems.length} open
                </span>
              )}
            </div>

            {attentionItems.length === 0 ? (
              <div className="p-6 flex flex-col sm:flex-row sm:items-center justify-between gap-4">
                <div className="flex items-start gap-3.5">
                  <div className="p-2.5 rounded-2xl bg-sage-bg border border-sage-border text-sage-ink shrink-0">
                    <svg
                      viewBox="0 0 24 24"
                      className="h-6 w-6"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2.2"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <motion.path
                        d="M5 13l4.5 4.5L19 7.5"
                        initial={{ pathLength: 0 }}
                        animate={{ pathLength: 1 }}
                        transition={{ duration: 0.55, delay: 0.15, ease: EASE_EXPO }}
                      />
                    </svg>
                  </div>
                  <div>
                    <p className="font-display text-base font-bold text-ink">All caught up</p>
                    <p className="text-sm text-ink-muted mt-0.5 max-w-[58ch] leading-relaxed">
                      There are no open flags, locked channels, waiting Ask a Mod threads, or pending
                      approvals right now.
                    </p>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2 shrink-0">
                  <Link
                    to={guildPath(gid, '/members')}
                    className="wlm-pressable px-3.5 py-2 rounded-xl text-xs font-semibold bg-inset hover:bg-hover text-ink border border-line"
                  >
                    Browse Members
                  </Link>
                  <Link
                    to={guildPath(gid, '/sam-reports')}
                    className="wlm-pressable px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border"
                  >
                    Channel Health
                  </Link>
                </div>
              </div>
            ) : (
              <ul className="divide-y divide-line">
                {attentionItems.map((item, idx) => {
                  const Icon = item.icon;
                  const badgeCls = TONE_BADGES[item.tone] || TONE_BADGES.accent;
                  return (
                    <motion.li
                      key={item.id}
                      initial={{ opacity: 0, y: 10 }}
                      animate={{ opacity: 1, y: 0 }}
                      transition={{
                        duration: 0.32,
                        delay: 0.08 + idx * 0.045,
                        ease: EASE_EXPO,
                      }}
                    >
                      <SpotlightSurface className="transition-colors hover:bg-hover/40">
                        <Link
                          to={item.to}
                          className="group relative z-10 flex flex-wrap sm:flex-nowrap items-center justify-between gap-4 px-6 py-4"
                        >
                          <div className="flex items-start gap-3.5 min-w-0">
                            <span
                              className={`p-2.5 rounded-xl border shrink-0 mt-0.5 transition-transform duration-200 group-hover:scale-105 ${badgeCls}`}
                              aria-hidden="true"
                            >
                              <Icon className="h-5 w-5" />
                            </span>
                            <div className="min-w-0">
                              <p className="font-display text-sm font-bold text-ink group-hover:text-accent-ink transition-colors">
                                {item.title}
                              </p>
                              <p className="text-xs text-ink-muted mt-0.5 leading-relaxed max-w-[62ch]">
                                {item.detail}
                              </p>
                            </div>
                          </div>
                          <span className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold bg-inset group-hover:bg-accent group-hover:text-on-accent text-ink border border-line group-hover:border-accent shrink-0 transition-all duration-200">
                            {item.cta}
                            <ArrowRightIcon
                              className="h-3.5 w-3.5 transition-transform duration-200 group-hover:translate-x-0.5"
                              aria-hidden="true"
                            />
                          </span>
                        </Link>
                      </SpotlightSurface>
                    </motion.li>
                  );
                })}
              </ul>
            )}
          </motion.section>

          {/* 2. LIVING COMMUNITY SNAPSHOT (3 Luminous Asymmetric Cards) */}
          <section aria-label="Community snapshot" className="grid grid-cols-1 lg:grid-cols-3 gap-4">
            {/* People & Onboarding */}
            <motion.div
              initial={{ opacity: 0, y: 14 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.38, delay: 0.12, ease: EASE_EXPO }}
              className="h-full"
            >
              <SpotlightSurface className="wlm-surface p-5 h-full flex flex-col justify-between gap-4">
                <div className="relative z-10 space-y-3">
                  <div className="flex items-center justify-between">
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                      People &amp; Onboarding
                    </h3>
                    <span className="p-1.5 rounded-lg bg-accent-soft text-accent-ink">
                      <UsersIcon className="h-4 w-4" aria-hidden="true" />
                    </span>
                  </div>
                  <div className="flex items-baseline gap-2.5">
                    <span className="font-display text-3xl font-extrabold text-ink tracking-tight">
                      <AnimatedNumber value={overview.total_members} />
                    </span>
                    <span className="inline-flex items-center gap-1.5 text-xs text-sage-ink font-medium tabular-nums">
                      <span className="h-1.5 w-1.5 rounded-full bg-sage-fill" aria-hidden="true" />
                      <AnimatedNumber value={overview.online_members} /> online
                    </span>
                  </div>
                  <dl className="grid grid-cols-2 gap-2 pt-1">
                    <div className="wlm-inset px-3 py-2.5">
                      <dt className="text-[11px] text-ink-muted">New In Town</dt>
                      <dd className="font-display text-base font-bold text-ink mt-0.5">
                        <AnimatedNumber value={overview.new_in_town_count} />
                      </dd>
                    </div>
                    <div className="wlm-inset px-3 py-2.5">
                      <dt className="text-[11px] text-ink-muted">Waiting Room</dt>
                      <dd className="font-display text-base font-bold text-ink mt-0.5">
                        <AnimatedNumber value={overview.waiting_room_count} />
                      </dd>
                    </div>
                  </dl>
                </div>
                <div className="relative z-10 flex flex-wrap items-center gap-x-3 gap-y-1 pt-2.5 border-t border-line text-xs font-semibold">
                  <Link
                    to={guildPath(gid, '/members')}
                    className="text-accent-ink hover:underline whitespace-nowrap"
                  >
                    View members
                  </Link>
                  {canWelcome && (
                    <>
                      <span className="text-ink-muted" aria-hidden="true">·</span>
                      <Link
                        to={guildPath(gid, '/welcome-wagon')}
                        className="text-sage-ink hover:underline whitespace-nowrap"
                      >
                        Welcome Wagon
                      </Link>
                    </>
                  )}
                </div>
              </SpotlightSurface>
            </motion.div>

            {/* Channel Health (SAM Radial Gauge) */}
            <motion.div
              initial={{ opacity: 0, y: 14 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.38, delay: 0.17, ease: EASE_EXPO }}
              className="h-full"
            >
              <SpotlightSurface className="wlm-surface p-5 h-full flex flex-col justify-between gap-4">
                <div className="relative z-10 space-y-3">
                  <div className="flex items-center justify-between">
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                      Channel Health
                    </h3>
                    <span className="p-1.5 rounded-lg bg-sage-bg text-sage-ink">
                      <ShieldCheckIcon className="h-4 w-4" aria-hidden="true" />
                    </span>
                  </div>
                  <div className="flex flex-wrap items-center gap-4 pt-1">
                    <RadialHealthGauge score={healthScore} size={96} strokeWidth={8} />
                    <div className="min-w-[135px] flex-1 space-y-1">
                      <p className="text-sm font-semibold text-ink">
                        {healthScore !== null ? 'SAM Appraisal Score' : 'Awaiting first check'}
                      </p>
                      <p className="text-xs text-ink-muted leading-relaxed">
                        Tracking{' '}
                        <span className="font-semibold text-ink-secondary tabular-nums">
                          {pluralize(overview.sam_channels_count, 'text channel')}
                        </span>{' '}
                        for topics, pins, and activity.
                      </p>
                    </div>
                  </div>
                </div>
                <div className="relative z-10 pt-2.5 border-t border-line text-xs font-semibold">
                  <Link
                    to={guildPath(gid, '/sam-reports')}
                    className="group inline-flex items-center gap-1 text-accent-ink hover:underline"
                  >
                    Open channel breakdown
                    <ArrowRightIcon
                      className="h-3.5 w-3.5 transition-transform duration-200 group-hover:translate-x-0.5"
                      aria-hidden="true"
                    />
                  </Link>
                </div>
              </SpotlightSurface>
            </motion.div>

            {/* Bot & Background Automations */}
            <motion.div
              initial={{ opacity: 0, y: 14 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.38, delay: 0.22, ease: EASE_EXPO }}
              className="h-full"
            >
              <div className="wlm-surface p-5 h-full flex flex-col justify-between gap-3">
                <div className="space-y-3">
                  <div className="flex items-center justify-between">
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                      Background Automations
                    </h3>
                    <span className="p-1.5 rounded-lg bg-inset text-ink-muted">
                      <ClockIcon className="h-4 w-4" aria-hidden="true" />
                    </span>
                  </div>
                  <ul className="space-y-2">
                    {(overview.scheduled_jobs || []).map((job) => (
                      <li
                        key={job.name}
                        className="flex items-center justify-between gap-2 text-xs wlm-inset px-3 py-2"
                      >
                        <div className="min-w-0">
                          <p className="font-semibold text-ink truncate">{job.label}</p>
                          <p className="text-[11px] text-ink-muted mt-0.5">
                            <TimeDisplay value={job.last_run_at} fallback="Waiting for first run" />
                          </p>
                        </div>
                        <CheckCircleIcon
                          className={`h-4 w-4 shrink-0 ${
                            job.last_run_at ? 'text-sage-ink' : 'text-ink-muted opacity-50'
                          }`}
                          aria-hidden="true"
                        />
                      </li>
                    ))}
                  </ul>
                </div>
              </div>
            </motion.div>
          </section>

          {/* 3. Recent Flags & Warnings */}
          {canModerate && (
            <motion.section
              initial={{ opacity: 0, y: 14 }}
              animate={{ opacity: 1, y: 0 }}
              transition={{ duration: 0.38, delay: 0.26, ease: EASE_EXPO }}
              className="wlm-surface overflow-hidden"
            >
              <div className="px-6 py-4 border-b border-line flex items-center justify-between gap-3">
                <div>
                  <h3 className="font-display text-sm font-bold text-ink">
                    Recent Flags &amp; Warnings
                  </h3>
                  <p className="text-xs text-ink-muted mt-0.5">
                    Click any member name to open their full staff dossier.
                  </p>
                </div>
                <Link
                  to={guildPath(gid, '/moderation')}
                  className="group inline-flex items-center gap-1 text-xs font-semibold text-accent-ink hover:underline shrink-0"
                >
                  Manage all
                  <ArrowRightIcon
                    className="h-3.5 w-3.5 transition-transform duration-200 group-hover:translate-x-0.5"
                    aria-hidden="true"
                  />
                </Link>
              </div>
              {overview.recent_flags.length === 0 ? (
                <div className="p-6 text-center text-sm text-ink-muted">
                  All quiet. No recent warnings or channel flags recorded.
                </div>
              ) : (
                <div className="divide-y divide-line">
                  {overview.recent_flags.map((flag) => (
                    <div
                      key={flag.id}
                      className="px-6 py-3.5 flex flex-wrap items-start justify-between gap-3 hover:bg-hover/50 transition-colors"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2 text-xs">
                          <span
                            className={`px-2 py-0.5 rounded-full font-semibold border ${
                              flag.warning_type === 'red'
                                ? 'bg-clay-bg text-clay-ink border-clay-border'
                                : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                            }`}
                          >
                            {flag.warning_type === 'red' ? 'Red' : 'Yellow'} #{flag.id}
                          </span>
                          {flag.user_id ? (
                            <button
                              type="button"
                              onClick={() => openDossier(flag.user_id, flag.user_name)}
                              className="font-semibold text-accent-ink hover:underline"
                            >
                              {flag.user_name || 'Member'}
                            </button>
                          ) : (
                            <span className="font-semibold text-ink">
                              {flag.channel_name || 'Channel'}
                            </span>
                          )}
                          <span className="text-ink-muted">
                            · {flag.is_active ? 'Open' : 'Resolved'} · By {flag.moderator_name}
                          </span>
                        </div>
                        <p className="text-sm text-ink-secondary break-words max-w-[68ch]">
                          {flag.reason}
                        </p>
                      </div>
                      <TimeDisplay value={flag.created_at} className="text-xs text-ink-muted shrink-0" />
                    </div>
                  ))}
                </div>
              )}
            </motion.section>
          )}

          {/* 4. Quiet Collapsible Role Shortcuts */}
          <section className="wlm-surface overflow-hidden">
            <button
              type="button"
              onClick={toggleShortcuts}
              aria-expanded={shortcutsOpen}
              className="w-full px-6 py-4 flex items-center justify-between gap-3 text-left hover:bg-hover/40 transition-colors"
            >
              <div className="flex items-center gap-2.5">
                <UserGroupIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                <span className="font-display text-sm font-bold text-ink">
                  Quick Shortcuts for Your Roles
                </span>
              </div>
              <ChevronDownIcon
                className={`h-4 w-4 text-ink-muted shrink-0 transition-transform duration-200 ${
                  shortcutsOpen ? 'rotate-180' : 'rotate-0'
                }`}
                style={{ transitionTimingFunction: 'var(--ease-out-quart)' }}
                aria-hidden="true"
              />
            </button>
            <div
              className="wlm-accordion"
              data-open={shortcutsOpen ? 'true' : 'false'}
              aria-hidden={!shortcutsOpen}
              inert={!shortcutsOpen}
            >
              <div>
                <div className="px-6 pb-5 pt-2.5 border-t border-line grid grid-cols-1 sm:grid-cols-2 gap-3">
                  {roleShortcuts.map((item) => (
                    <Link
                      key={item.id}
                      to={item.to}
                      className="group wlm-card-interactive wlm-inset px-4 py-3 flex items-center justify-between gap-3 hover:bg-hover"
                    >
                      <div className="min-w-0">
                        <p className="text-sm font-semibold text-ink group-hover:text-accent-ink transition-colors">
                          {item.label}
                        </p>
                        <p className="text-xs text-ink-muted mt-0.5 leading-snug">{item.hint}</p>
                      </div>
                      <ArrowRightIcon
                        className="h-4 w-4 text-accent-ink shrink-0 transition-transform duration-200 group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </Link>
                  ))}
                </div>
              </div>
            </div>
          </section>
        </div>
      ) : null}
    </PageGuideLayout>
  );
}

export default Dashboard;
