import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  CheckCircleIcon,
  ChevronDownIcon,
  ExclamationTriangleIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, guildPath, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useScrollSpy } from '../hooks/useScrollSpy';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, formatUptime, pluralize, resolveServerLabels } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import { OverviewSkeleton } from '../components/Skeleton';
import AnimatedNumber from '../components/AnimatedNumber';
import RadialHealthGauge from '../components/RadialHealthGauge';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';

function greetingForHour() {
  const hour = new Date().getHours();
  if (hour < 12) return 'Good morning';
  if (hour < 17) return 'Good afternoon';
  return 'Good evening';
}

function buildAttentionItems({ overview, activeGuild, caps, gid, labels }) {
  if (!overview) return [];
  const items = [];
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canWelcome = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));
  const isAdmin = Boolean(caps && caps.is_admin);

  if (activeGuild && !activeGuild.setup_completed && isAdmin) {
    items.push({
      id: 'setup',
      tone: 'accent',
      tag: 'Setup Required',
      title: 'Finish initial server setup',
      detail: 'Pick your moderation channels, onboarding roles, and optional bot modules.',
      cta: 'Open Setup',
      to: guildPath(gid, '/configuration'),
    });
  }

  if (canModerate && (overview.active_locks_count || 0) > 0) {
    items.push({
      id: 'locks',
      tone: 'danger',
      tag: `${pluralize(overview.active_locks_count, 'channel')} locked`,
      title: `${pluralize(overview.active_locks_count, 'channel')} currently locked`,
      detail: 'Unlock channels when the conversation is ready to reopen.',
      cta: 'Manage Locks',
      to: guildPath(gid, '/moderation'),
    });
  }

  if (canModerate && (overview.open_flags_count || 0) > 0) {
    items.push({
      id: 'flags',
      tone: 'warning',
      tag: `${overview.open_flags_count} open ${overview.open_flags_count === 1 ? 'flag' : 'flags'}`,
      title: `${pluralize(overview.open_flags_count, 'open flag')} to review`,
      detail: 'Check active member warnings or channel flags that still need staff follow-up.',
      cta: 'Review Flags',
      to: guildPath(gid, '/moderation'),
    });
  }

  if (canModerate && (overview.active_ask_mod_count || 0) > 0) {
    items.push({
      id: 'ask-mod',
      tone: 'info',
      tag: 'Ask a Mod',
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
      tag: 'Suggestions',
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
      tag: 'Ready to Graduate',
      title: `${pluralize(overview.ready_for_graduation_count, 'member')} ready to graduate`,
      detail: `Members holding ${labels?.newcomerRole || 'Newcomer Role'} who reached the activity milestone for full membership.`,
      cta: labels?.welcomeTeamRole || 'Welcome Team',
      to: guildPath(gid, '/welcome-wagon'),
    });
  }

  return items;
}

const TONE_PILLS = {
  danger: 'bg-clay-fill text-on-accent border-clay-fill',
  warning: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  success: 'bg-sage-bg text-sage-ink border-sage-border',
  info: 'bg-sky-bg text-sky-ink border-sky-border',
  accent: 'bg-accent-soft text-accent-ink border-accent-border',
};

const EASE_EXPO = [0.16, 1, 0.3, 1];

function Dashboard({ user, activeGuild = null }) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const { guildId } = guildMeta;
  const labels = useMemo(
    () => resolveServerLabels({ guildMeta, activeGuild }),
    [guildMeta, activeGuild]
  );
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

  const chapterDefs = useMemo(() => {
    const list = [
      { id: 'dash-triage', label: 'Triage' },
      { id: 'dash-pulse', label: 'Pulse' },
    ];
    if (canModerate) {
      list.push({ id: 'dash-flags', label: 'Flags' });
    }
    list.push({ id: 'dash-shortcuts', label: 'Shortcuts' });
    return list;
  }, [canModerate]);

  const { activeId: activeChapterId, jumpTo: jumpToChapter } = useScrollSpy(
    chapterDefs.map((c) => c.id),
    { scrollContainerId: 'main-content', offsetPx: 140 }
  );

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
    () => buildAttentionItems({ overview, activeGuild, caps, gid, labels }),
    [overview, activeGuild, caps, gid, labels]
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
        label: labels.welcomeTeamRole,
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
  }, [gid, canWelcome, canModerate, isAdmin, labels.welcomeTeamRole]);

  const healthScore =
    overview?.avg_sam_health_score !== null && overview?.avg_sam_health_score !== undefined
      ? Math.max(0, Math.min(100, Number(overview.avg_sam_health_score)))
      : null;

  const firstName = user?.display_name?.split(/\s+/)[0] || '';
  const serverLabel = overview?.guild_name || activeGuild?.name || 'Server Overview';

  const ribbonMetrics = useMemo(() => {
    if (!overview) return [];
    const list = [];
    if (canModerate) {
      list.push({
        id: 'flags',
        value: formatNumber(overview.open_flags_count || 0),
        label: 'Open Flags',
        tone: (overview.open_flags_count || 0) > 0 ? 'warning' : 'success',
      });
    }
    if (canWelcome) {
      list.push({
        id: 'ready',
        value: formatNumber(overview.ready_for_graduation_count || 0),
        label: 'Ready',
        tone: (overview.ready_for_graduation_count || 0) > 0 ? 'success' : 'neutral',
      });
    }
    list.push({
      id: 'sam',
      value: healthScore !== null ? `${healthScore}/100` : 'N/A',
      label: 'SAM',
      tone: 'accent',
    });
    list.push({
      id: 'online',
      value: formatNumber(overview.online_members || 0),
      label: 'Online',
      tone: 'success',
    });
    return list;
  }, [overview, canModerate, canWelcome, healthScore]);

  return (
    <PageGuideLayout
      pageKey="dashboard"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title={serverLabel}
          metrics={ribbonMetrics}
          chapters={overview ? chapterDefs : []}
          activeChapterId={activeChapterId}
          onSelectChapter={jumpToChapter}
          scrollContainerId="main-content"
          actions={
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={refreshing}
                onClick={() => loadOverview(true)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                {refreshing ? 'Refreshing...' : 'Refresh'}
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      {loading && !overview ? (
        <OverviewSkeleton />
      ) : error && !overview ? (
        <div className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
          <span>Could not load the overview: {error}</span>
          <button
            type="button"
            onClick={() => loadOverview(false)}
            className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : overview ? (
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          {overview.bot_error && (
            <div className="bg-clay-bg px-5 py-3.5 text-sm text-clay-ink flex items-start gap-2.5">
              <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
              <div>
                <strong>Discord notice:</strong> {overview.bot_error}
              </div>
            </div>
          )}

          {/* ================================================================
              ASYMMETRIC DISPATCH HEADER (Kinetic Departure Board)
             ================================================================ */}
          <section className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line">
            <div className="lg:col-span-8 px-5 py-6 sm:px-7 sm:py-7 bg-card">
              <div className="space-y-1.5">
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                  {serverLabel}
                </h1>
                <p className="text-sm text-ink-secondary max-w-[60ch] leading-relaxed">
                  {attentionItems.length > 0
                    ? `${pluralize(attentionItems.length, 'area')} currently queued for staff action. Review open items below, then scan community health.`
                    : 'All staff queues are clear. Review server health and scheduled tasks below.'}
                </p>
                <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 pt-1 font-mono text-xs text-ink-muted tabular-nums">
                  <span>
                    {greetingForHour()}
                    {firstName ? `, ${firstName}` : ''}
                  </span>
                  <span aria-hidden="true">·</span>
                  <span>Uptime {formatUptime(overview.uptime_seconds)}</span>
                </div>
              </div>
            </div>

            <div className="lg:col-span-4 px-5 py-6 sm:px-7 flex items-center justify-between gap-4 bg-canvas/55">
              <div className="space-y-1">
                <span className="font-mono text-xs font-bold uppercase tracking-[0.1em] text-ink-muted block">
                  SAM Health Index
                </span>
                <div className="flex items-baseline gap-1.5">
                  <span className="font-display text-5xl font-extrabold text-ink tracking-tight tabular-nums leading-none">
                    {healthScore !== null ? <AnimatedNumber value={healthScore} /> : 'N/A'}
                  </span>
                  {healthScore !== null && (
                    <span className="font-mono text-sm font-semibold text-ink-muted">/100</span>
                  )}
                </div>
                <p className="text-xs text-ink-muted tabular-nums pt-1">
                  {pluralize(overview.sam_channels_count, 'channel')} tracked ·{' '}
                  <strong className="text-ink-secondary">
                    {formatNumber(overview.online_members)}
                  </strong>{' '}
                  online
                </p>
              </div>
              <Link
                to={guildPath(gid, '/sam-reports')}
                className="wlm-pressable shrink-0 inline-flex items-center gap-1.5 px-3 py-2 rounded-lg border border-line-strong bg-card hover:bg-hover text-xs font-semibold text-ink"
              >
                Channel Health
                <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
              </Link>
            </div>
          </section>

          {/* ================================================================
              1. TRIAGE DISPATCH TABLE: NEEDS ATTENTION NOW
             ================================================================ */}
          <section id="dash-triage" aria-labelledby="triage-heading">
            <div className="px-5 sm:px-7 py-3 bg-canvas/70 border-b border-line flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-baseline gap-3">
                <span className="font-mono text-xs font-bold text-ink-muted">1</span>
                <h2
                  id="triage-heading"
                  className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink"
                >
                  Needs Attention Now
                </h2>
              </div>
              <span className="font-mono text-xs font-semibold text-ink-muted uppercase tabular-nums">
                {attentionItems.length > 0
                  ? `${pluralize(attentionItems.length, 'area')} queued`
                  : '0 queued'}
              </span>
            </div>

            {attentionItems.length === 0 ? (
              <div className="px-5 sm:px-7 py-6 flex flex-col sm:flex-row sm:items-center justify-between gap-4">
                <div className="flex items-center gap-3.5">
                  <div className="h-10 w-10 rounded-lg bg-sage-bg border border-sage-border text-sage-ink flex items-center justify-center shrink-0">
                    <svg
                      viewBox="0 0 24 24"
                      className="h-5 w-5"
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
                        transition={{ duration: 0.45, ease: EASE_EXPO }}
                      />
                    </svg>
                  </div>
                  <div>
                    <p className="font-display text-base font-bold text-ink">All caught up</p>
                    <p className="text-sm text-ink-muted mt-0.5 max-w-[60ch]">
                      There are no open flags, locked channels, waiting Ask a Mod threads, or
                      pending approvals right now.
                    </p>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2 shrink-0">
                  <Link
                    to={guildPath(gid, '/members')}
                    className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                  >
                    Browse Members
                  </Link>
                  <Link
                    to={guildPath(gid, '/sam-reports')}
                    className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent text-on-accent hover:bg-accent-hover"
                  >
                    Channel Health
                  </Link>
                </div>
              </div>
            ) : (
              <ol className="divide-y divide-line">
                {attentionItems.map((item, idx) => {
                  const pillCls = TONE_PILLS[item.tone] || TONE_PILLS.accent;
                  return (
                    <li key={item.id}>
                      <Link
                        to={item.to}
                        className="group flex flex-wrap md:flex-nowrap items-center justify-between gap-3 px-5 sm:px-7 py-3.5 hover:bg-hover/65 transition-colors"
                      >
                        <div className="flex flex-wrap sm:flex-nowrap items-center gap-3.5 min-w-0 flex-1">
                          <span className="font-mono text-xs font-semibold text-ink-muted w-4 shrink-0">
                            {idx + 1}
                          </span>
                          <span
                            className={`inline-flex items-center px-2.5 py-0.5 rounded-md border font-mono text-[11px] font-bold uppercase tracking-wide shrink-0 ${pillCls}`}
                          >
                            {item.tag}
                          </span>
                          <div className="min-w-0">
                            <p className="text-sm font-bold text-ink group-hover:text-accent-ink transition-colors">
                              {item.title}
                            </p>
                            <p className="text-xs text-ink-muted leading-snug max-w-[65ch]">
                              {item.detail}
                            </p>
                          </div>
                        </div>
                        <span className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-line-strong bg-canvas group-hover:bg-accent group-hover:text-on-accent group-hover:border-accent font-mono text-xs font-bold uppercase tracking-wide text-ink shrink-0 transition-colors">
                          {item.cta}
                          <ArrowRightIcon
                            className="h-3.5 w-3.5 transition-transform duration-150 group-hover:translate-x-0.5"
                            aria-hidden="true"
                          />
                        </span>
                      </Link>
                    </li>
                  );
                })}
              </ol>
            )}
          </section>

          {/* ================================================================
              2. COMMUNITY PULSE & AUTOMATIONS (Open Hairline 3-Column Grid)
             ================================================================ */}
          <section id="dash-pulse" aria-labelledby="pulse-heading">
            <div className="px-5 sm:px-7 py-3 bg-canvas/70 border-b border-line flex items-baseline gap-3">
              <span className="font-mono text-xs font-bold text-ink-muted">2</span>
              <h2
                id="pulse-heading"
                className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink"
              >
                Community Pulse &amp; Automations
              </h2>
            </div>

            <div className="grid grid-cols-1 lg:grid-cols-3 divide-y lg:divide-y-0 lg:divide-x divide-line">
              {/* Column 1: People & Onboarding */}
              <div className="p-5 sm:p-6 flex flex-col justify-between gap-4">
                <div className="space-y-4">
                  <h3 className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                    People &amp; Onboarding
                  </h3>
                  <div className="flex items-baseline gap-3">
                    <span className="font-display text-3xl font-extrabold text-ink tracking-tight tabular-nums">
                      <AnimatedNumber value={overview.total_members} />
                    </span>
                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-sage-ink tabular-nums">
                      <span className="h-2 w-2 rounded-full bg-sage-fill" aria-hidden="true" />
                      <AnimatedNumber value={overview.online_members} /> online
                    </span>
                  </div>
                  <dl className="grid grid-cols-2 divide-x divide-line border-t border-line pt-3">
                    <div className="pr-4">
                      <dt className="text-xs text-ink-muted truncate" title={labels.newcomerRole}>
                        {labels.newcomerRole}
                      </dt>
                      <dd className="font-mono text-lg font-bold text-ink mt-0.5 tabular-nums">
                        <AnimatedNumber value={overview.new_in_town_count} />
                      </dd>
                    </div>
                    <div className="pl-4">
                      <dt className="text-xs text-ink-muted truncate" title={labels.waitingRoomRole}>
                        {labels.waitingRoomRole}
                      </dt>
                      <dd className="font-mono text-lg font-bold text-ink mt-0.5 tabular-nums">
                        <AnimatedNumber value={overview.waiting_room_count} />
                      </dd>
                    </div>
                  </dl>
                </div>
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1 pt-3 border-t border-line text-xs font-semibold">
                  <Link
                    to={guildPath(gid, '/members')}
                    className="text-accent-ink hover:underline"
                  >
                    View members
                  </Link>
                  {canWelcome && (
                    <>
                      <span className="text-ink-muted" aria-hidden="true">
                        ·
                      </span>
                      <Link
                        to={guildPath(gid, '/welcome-wagon')}
                        className="text-sage-ink hover:underline"
                      >
                        {labels.welcomeTeamRole}
                      </Link>
                    </>
                  )}
                </div>
              </div>

              {/* Column 2: Channel Health */}
              <div className="p-5 sm:p-6 flex flex-col justify-between gap-4">
                <div className="space-y-4">
                  <h3 className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                    Channel Health (SAM)
                  </h3>
                  <div className="flex items-center gap-4">
                    <RadialHealthGauge score={healthScore} size={92} strokeWidth={8} />
                    <div className="min-w-0 flex-1 space-y-1">
                      <p className="text-sm font-bold text-ink">
                        {healthScore !== null ? 'SAM Appraisal Score' : 'Awaiting first check'}
                      </p>
                      <p className="text-xs text-ink-muted leading-relaxed">
                        Tracking{' '}
                        <span className="font-mono font-semibold text-ink-secondary">
                          {pluralize(overview.sam_channels_count, 'text channel')}
                        </span>{' '}
                        for topics, pins, permissions, and 14-day activity.
                      </p>
                    </div>
                  </div>
                </div>
                <div className="pt-3 border-t border-line text-xs font-semibold">
                  <Link
                    to={guildPath(gid, '/sam-reports')}
                    className="group inline-flex items-center gap-1 text-accent-ink hover:underline"
                  >
                    Open Channel Health
                    <ArrowRightIcon
                      className="h-3.5 w-3.5 transition-transform duration-150 group-hover:translate-x-0.5"
                      aria-hidden="true"
                    />
                  </Link>
                </div>
              </div>

              {/* Column 3: Background Automations */}
              <div className="p-5 sm:p-6 space-y-3">
                <h3 className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                  Background Automations
                </h3>
                <ul className="divide-y divide-line">
                  {(overview.scheduled_jobs || []).map((job) => (
                    <li
                      key={job.name}
                      className="py-2.5 first:pt-0 last:pb-0 flex items-center justify-between gap-3 text-xs"
                    >
                      <div className="min-w-0">
                        <p className="font-semibold text-ink truncate">{job.label}</p>
                        <p className="text-ink-muted mt-0.5">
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
          </section>

          {/* ================================================================
              3. RECENT FLAGS & WARNINGS LEDGER
             ================================================================ */}
          {canModerate && (
            <section id="dash-flags" aria-labelledby="flags-heading">
              <div className="px-5 sm:px-7 py-3 bg-canvas/70 border-b border-line flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-baseline gap-3">
                  <span className="font-mono text-xs font-bold text-ink-muted">3</span>
                  <h2
                    id="flags-heading"
                    className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink"
                  >
                    Recent Flags &amp; Warnings
                  </h2>
                  <span className="hidden sm:inline text-xs text-ink-muted">
                    Click any member to open their full staff dossier
                  </span>
                </div>
                <Link
                  to={guildPath(gid, '/moderation')}
                  className="group inline-flex items-center gap-1 text-xs font-semibold text-accent-ink hover:underline shrink-0"
                >
                  Manage all
                  <ArrowRightIcon
                    className="h-3.5 w-3.5 transition-transform duration-150 group-hover:translate-x-0.5"
                    aria-hidden="true"
                  />
                </Link>
              </div>

              {overview.recent_flags.length === 0 ? (
                <div className="px-5 sm:px-7 py-6 text-sm text-ink-muted">
                  All quiet. No recent warnings or channel flags recorded.
                </div>
              ) : (
                <div className="divide-y divide-line">
                  {overview.recent_flags.map((flag) => (
                    <div
                      key={flag.id}
                      className="px-5 sm:px-7 py-3.5 flex flex-wrap items-start justify-between gap-3 hover:bg-hover/50 transition-colors"
                    >
                      <div className="min-w-0 space-y-1 flex-1">
                        <div className="flex flex-wrap items-center gap-2 text-xs">
                          <span
                            className={`px-2 py-0.5 rounded-md font-mono font-bold border ${
                              flag.warning_type === 'red'
                                ? 'bg-clay-bg text-clay-ink border-clay-border'
                                : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                            }`}
                          >
                            {flag.warning_type === 'red' ? 'RED' : 'YELLOW'} #{flag.id}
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
                      <TimeDisplay
                        value={flag.created_at}
                        className="font-mono text-xs text-ink-muted shrink-0"
                      />
                    </div>
                  ))}
                </div>
              )}
            </section>
          )}

          {/* ================================================================
              4. QUIET COLLAPSIBLE ROLE SHORTCUTS
             ================================================================ */}
          <section id="dash-shortcuts">
            <button
              type="button"
              onClick={toggleShortcuts}
              aria-expanded={shortcutsOpen}
              className="w-full px-5 sm:px-7 py-3.5 bg-canvas/70 hover:bg-hover/50 flex items-center justify-between gap-3 text-left transition-colors"
            >
              <div className="flex items-baseline gap-3">
                <span className="font-mono text-xs font-bold text-ink-muted">
                  {canModerate ? '4' : '3'}
                </span>
                <span className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink">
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
                <div className="grid grid-cols-1 sm:grid-cols-2 divide-y sm:divide-y-0 divide-line border-t border-line">
                  {roleShortcuts.map((item, idx) => (
                    <Link
                      key={item.id}
                      to={item.to}
                      className={`group px-5 sm:px-7 py-4 flex items-center justify-between gap-3 hover:bg-hover/60 transition-colors ${
                        idx % 2 === 0 ? 'sm:border-r border-line' : ''
                      } ${idx < 2 ? 'sm:border-b border-line' : ''}`}
                    >
                      <div className="min-w-0">
                        <p className="text-sm font-bold text-ink group-hover:text-accent-ink transition-colors">
                          {item.label}
                        </p>
                        <p className="text-xs text-ink-muted mt-0.5 leading-snug">{item.hint}</p>
                      </div>
                      <ArrowRightIcon
                        className="h-4 w-4 text-accent-ink shrink-0 transition-transform duration-150 group-hover:translate-x-0.5"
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
