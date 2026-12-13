import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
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
import { formatNumber, formatUptime, pluralize, resolveServerLabels } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import { OverviewSkeleton } from '../components/Skeleton';
import RadialHealthGauge from '../components/RadialHealthGauge';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';

const SECTION_LABELS = {
  locks: 'channel locks',
  suggestions: 'suggestion reviews',
  ask_mod: 'Ask a Mod',
  graduations: 'graduations',
  jobs: 'automation history',
};

function memberCoverage(overview) {
  if (!overview?.bot_logged_in || !overview.total_members || !overview.cached_members) {
    return 'unavailable';
  }
  return overview.cached_members < overview.total_members ? 'partial' : 'complete';
}

function discordNotice(code) {
  if (code === 'bot_unconfigured') return 'The bot needs to be configured before it can connect to Discord.';
  if (code === 'bot_init_failed') return 'The bot could not start. Ask a server admin to check its configuration.';
  return 'Discord is disconnected. Live member counts are unavailable.';
}

function buildAttentionItems({ overview, activeGuild, caps, gid, labels }) {
  if (!overview) return [];
  const items = [];
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canWelcome = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));
  const isAdmin = Boolean(caps && caps.is_admin);

  const hasMembers = memberCoverage(overview) !== 'unavailable';
  const unavailable = overview.unavailable_sections || [];

  if (canModerate && !unavailable.includes('locks') && (overview.active_locks_count || 0) > 0) {
    items.push({
      id: 'locks',
      tone: 'danger',
      tag: 'Channel locks',
      title: `${pluralize(overview.active_locks_count, 'channel')} currently locked`,
      detail: 'Unlock channels when the conversation is ready to reopen.',
      cta: 'Manage Locks',
      to: guildPath(gid, '/moderation?tab=locks'),
    });
  }

  if (canModerate && (overview.open_flags_count || 0) > 0) {
    items.push({
      id: 'flags',
      tone: 'warning',
      tag: 'Flags',
      title: `${pluralize(overview.open_flags_count, 'open flag')} to review`,
      detail: 'Check active member warnings or channel flags that still need staff follow-up.',
      cta: 'Review Flags',
      to: guildPath(gid, '/moderation'),
    });
  }

  if (canModerate && !unavailable.includes('ask_mod') && (overview.active_ask_mod_count || 0) > 0) {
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

  if (canModerate && !unavailable.includes('suggestions') && (overview.pending_suggestions_count || 0) > 0) {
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

  if (canWelcome && hasMembers && overview.waiting_room_count > 0) {
    items.push({
      id: 'waiting',
      tone: 'warning',
      tag: 'Waiting room',
      title: `${pluralize(overview.waiting_room_count, 'member')} waiting for approval`,
      detail: 'Review arrivals and check who still needs help joining.',
      cta: 'Open Waiting Room',
      to: guildPath(gid, '/welcome-wagon?tab=waiting-room'),
    });
  }

  if (canWelcome && hasMembers && !unavailable.includes('graduations') && overview.ready_for_graduation_count > 0) {
    items.push({
      id: 'graduations',
      tone: 'success',
      tag: 'Graduation',
      title: `${pluralize(overview.ready_for_graduation_count, 'member')} ready to graduate`,
      detail: `Review members with ${labels.newcomerRole} who reached the activity milestone.`,
      cta: 'Review Graduations',
      to: guildPath(gid, '/welcome-wagon?tab=ready'),
    });
  }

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

  return items;
}

const TONE_PILLS = {
  danger: 'bg-clay-fill text-on-accent border-clay-fill',
  warning: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  success: 'bg-sage-bg text-sage-ink border-sage-border',
  info: 'bg-sky-bg text-sky-ink border-sky-border',
  accent: 'bg-accent-soft text-accent-ink border-accent-border',
};

function Dashboard({ user, activeGuild = null }) {
  const guildMeta = useGuildMetadata();
  const { guildId } = guildMeta;
  const labels = useMemo(
    () => resolveServerLabels({ guildMeta, activeGuild }),
    [guildMeta, activeGuild]
  );
  const { openDossier, refreshTick } = useDossier();
  const [snapshot, setOverview] = useState(null);
  const [updatedAt, setUpdatedAt] = useState(null);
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
  const overview = snapshot && snapshot.guild_id === gid ? snapshot : null;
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
      const hasData = overviewRef.current?.guild_id === gid;
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const data = await apiFetch('/api/overview', { signal, guildId: gid });
        if (!isCurrent()) return;
        if (!gid || data?.guild_id !== gid) {
          overviewRef.current = null;
          setOverview(null);
          setUpdatedAt(null);
          setError('Could not verify the selected server. Return to Your Discord Servers and choose it again.');
          return;
        }
        overviewRef.current = data;
        setOverview(data);
        setUpdatedAt(new Date().toISOString());
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (!hasData || [401, 403, 404].includes(err.status)) {
          // A revoked permission must not leave a staff snapshot on screen.
          overviewRef.current = null;
          setOverview(null);
          setUpdatedAt(null);
        }
        setError(err.message || 'Could not load the server overview. Please try again.');
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [gid, overviewGuard]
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
    return list;
  }, [gid, canWelcome, canModerate, isAdmin, labels.welcomeTeamRole]);

  const healthScore =
    overview?.avg_sam_health_score !== null && overview?.avg_sam_health_score !== undefined
      ? Math.max(0, Math.min(100, Number(overview.avg_sam_health_score)))
      : null;

  const serverLabel = overview?.guild_name || activeGuild?.name || 'Server Overview';
  const coverage = memberCoverage(overview);
  const unavailable = (overview?.unavailable_sections || []).filter((key) => {
    if (key === 'jobs') return true;
    return key === 'graduations' ? canWelcome : canModerate;
  });
  const showMembers = coverage !== 'unavailable';
  const incomplete = Boolean(error || coverage !== 'complete' || unavailable.length || overview?.bot_error);
  const recentFlags = overview?.recent_flags || [];
  const jobs = overview?.scheduled_jobs || [];
  const showReady = showMembers && !unavailable.includes('graduations');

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
    if (canWelcome && showReady) {
      list.push({
        id: 'ready',
        value: formatNumber(overview.ready_for_graduation_count || 0),
        label: coverage === 'partial' ? 'Ready so far' : 'Ready',
        tone: (overview.ready_for_graduation_count || 0) > 0 ? 'success' : 'neutral',
      });
    }
    if (showMembers) {
      list.push({
        id: 'online',
        value: formatNumber(overview.online_members),
        label: 'Online',
        tone: 'neutral',
      });
    }
    return list;
  }, [overview, canModerate, canWelcome, coverage, showMembers, showReady]);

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
                disabled={refreshing || loading}
                onClick={() => loadOverview(true)}
                className="wlm-pressable inline-flex min-h-11 items-center gap-1.5 px-3 py-1.5 rounded-lg text-sm font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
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
        <div role="alert" className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
          <span className="[overflow-wrap:anywhere]">Could not load the overview. {error}</span>
          <button
            type="button"
            onClick={() => loadOverview(false)}
            className="wlm-pressable min-h-11 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : overview ? (
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line [overflow-wrap:anywhere]">
          <header className="flex flex-wrap items-center justify-between gap-4 px-5 py-5 sm:px-7">
            <div className="min-w-0">
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                {serverLabel}
              </h1>
              <div className="mt-1 text-sm text-ink-muted flex flex-wrap gap-x-3 gap-y-1">
                <span role="status">
                  {refreshing ? 'Checking for updates...' : <>Last checked <TimeDisplay mode="local" value={updatedAt} /></>}
                </span>
                <span>Bot uptime {formatUptime(overview.uptime_seconds)}</span>
              </div>
            </div>
            <div className="flex flex-wrap gap-2">
              <Link
                to={guildPath(gid, '/members')}
                className="wlm-pressable min-h-11 inline-flex items-center px-4 py-2 rounded-lg bg-accent hover:bg-accent-hover text-on-accent text-sm font-semibold"
              >
                Find a Member
              </Link>
              {canModerate && (
                <Link
                  to={guildPath(gid, '/announcements?tab=profiles')}
                  className="wlm-pressable min-h-11 inline-flex items-center px-4 py-2 rounded-lg bg-canvas border border-line-strong hover:bg-hover text-ink text-sm font-semibold"
                >
                  Member Profiles
                </Link>
              )}
            </div>
          </header>
          {incomplete && (
            <div role="alert" className="bg-ochre-bg px-5 sm:px-7 py-3.5 text-sm text-ochre-ink flex items-start gap-2.5">
              <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
              <div className="space-y-1">
                {error && <p><strong>Refresh failed.</strong> Showing the last successful check. Counts may have changed.</p>}
                {!overview.bot_logged_in && <p>{discordNotice(overview.bot_error)}</p>}
                {overview.bot_logged_in && overview.bot_error && <p>Discord reported a connection problem. Check the latest counts before acting.</p>}
                {isAdmin && overview.bot_error && !overview.bot_error.startsWith('bot_') && (
                  <details>
                    <summary className="cursor-pointer py-1 font-semibold">Connection details</summary>
                    <p className="mt-1">{overview.bot_error}</p>
                  </details>
                )}
                {coverage === 'unavailable' && overview.bot_logged_in && <p>Waiting for Discord to load this server’s members.</p>}
                {coverage === 'partial' && (
                  <p>Loaded {formatNumber(overview.cached_members)} of {formatNumber(overview.total_members)} members. Onboarding counts may increase as more members load.</p>
                )}
                {unavailable.length > 0 && (
                  <p>Could not check {unavailable.map((key) => SECTION_LABELS[key] || 'a staff queue').join(', ')}.</p>
                )}
                <p>Use Refresh to check again.</p>
              </div>
            </div>
          )}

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
                  ? pluralize(attentionItems.length, 'queue')
                  : incomplete ? 'Incomplete' : 'No items'}
              </span>
            </div>

            {attentionItems.length === 0 ? (
              <div className="px-5 sm:px-7 py-5 flex items-center gap-3">
                {!incomplete && <CheckCircleIcon className="h-6 w-6 text-sage-ink shrink-0" aria-hidden="true" />}
                <p className="text-base text-ink-secondary">
                  {incomplete
                    ? 'No items to show from the available data. Some queues may be incomplete.'
                    : 'No actions are waiting in the queues shown for your role.'}
                </p>
              </div>
            ) : (
              <ol className="divide-y divide-line">
                {attentionItems.map((item) => (
                  <li key={item.id}>
                    <Link
                      to={item.to}
                      className="group flex flex-col sm:flex-row sm:items-center justify-between gap-2 sm:gap-4 px-5 sm:px-7 py-4 hover:bg-hover/65 transition-colors"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className={`inline-flex px-2 py-0.5 rounded-md border text-xs font-bold ${TONE_PILLS[item.tone]}`}>
                            {item.tag}
                          </span>
                          <p className="text-base font-bold text-ink group-hover:text-accent-ink">{item.title}</p>
                        </div>
                        <p className="text-sm text-ink-secondary max-w-[65ch]">{item.detail}</p>
                      </div>
                      <span className="inline-flex items-center gap-1.5 text-sm font-bold text-accent-ink group-hover:underline sm:max-w-[35%]">
                        {item.cta}
                        <ArrowRightIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      </span>
                    </Link>
                  </li>
                ))}
              </ol>
            )}
          </section>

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

            <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line">
              <div className="p-5 sm:p-6 flex flex-col justify-between gap-4">
                <h3 className="font-display text-base font-bold text-ink">People &amp; Onboarding</h3>
                {showMembers ? (
                  <>
                    <p className="flex flex-wrap items-baseline gap-x-3">
                      <span className="font-display text-2xl font-extrabold text-ink tabular-nums">
                        {pluralize(overview.total_members, 'member')}
                      </span>
                      <span className="text-sm font-semibold text-ink-secondary tabular-nums">
                        {formatNumber(overview.online_members)} online
                      </span>
                    </p>
                    <dl className="grid grid-cols-2 divide-x divide-line border-t border-line pt-3">
                      <div className="pr-3">
                        <dt className="text-sm text-ink-muted">{labels.newcomerRole}</dt>
                        <dd className="font-mono text-lg font-bold text-ink mt-0.5 tabular-nums">
                          {formatNumber(overview.new_in_town_count)}
                        </dd>
                      </div>
                      <div className="pl-3">
                        <dt className="text-sm text-ink-muted">{labels.waitingRoomRole}</dt>
                        <dd className="font-mono text-lg font-bold text-ink mt-0.5 tabular-nums">
                          {formatNumber(overview.waiting_room_count)}
                        </dd>
                      </div>
                    </dl>
                    {coverage === 'partial' && <p className="text-sm text-ochre-ink">Role counts include loaded members only.</p>}
                  </>
                ) : (
                  <p className="text-sm text-ink-muted">Live membership and onboarding counts are unavailable.</p>
                )}
                {canWelcome && (
                  <Link
                    to={guildPath(gid, '/welcome-wagon')}
                    className="inline-flex min-h-11 items-center gap-2 text-sm font-semibold text-accent-ink hover:underline"
                  >
                    {labels.welcomeTeamRole}
                    <ArrowRightIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                  </Link>
                )}
              </div>
              <div className="p-5 sm:p-6 flex flex-col justify-between gap-4">
                <h3 className="font-display text-base font-bold text-ink">Channel Health</h3>
                {healthScore !== null ? (
                  <div className="flex flex-wrap items-center gap-4">
                    <RadialHealthGauge score={healthScore} size={104} strokeWidth={8} />
                    <p className="text-sm text-ink-secondary flex-1 min-w-[min(100%,10rem)]">
                      {formatNumber(healthScore)} out of 100 across {pluralize(overview.sam_channels_count, 'channel')}.
                      Check topics, pins, permissions and activity.
                    </p>
                  </div>
                ) : (
                  <p className="text-sm text-ink-muted">No channel health reports yet.</p>
                )}
                <Link
                  to={guildPath(gid, '/sam-reports')}
                  className="inline-flex min-h-11 items-center gap-2 text-sm font-semibold text-accent-ink hover:underline"
                >
                  Open Channel Health
                  <ArrowRightIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                </Link>
              </div>
            </div>

            <details className="border-t border-line">
              <summary className="cursor-pointer px-5 sm:px-7 py-3 text-sm font-semibold text-ink hover:bg-hover">
                Background Automations
              </summary>
              {unavailable.includes('jobs') || jobs.length === 0 ? (
                <p className="px-5 sm:px-7 pb-4 text-sm text-ink-muted">
                  {unavailable.includes('jobs') ? 'Automation history is unavailable.' : 'No automations to display.'}
                </p>
              ) : (
                <div className="px-5 sm:px-7 pb-4">
                  <p className="text-sm text-ink-muted pb-2">
                    Last recorded activity for each task. A task can be disabled or still waiting for its first run.
                  </p>
                  <ul className="divide-y divide-line">
                    {jobs.map((job) => (
                      <li key={job.name} className="py-2.5 flex flex-wrap items-center justify-between gap-2 text-sm">
                        <span className="font-semibold text-ink">{job.label}</span>
                        <TimeDisplay className="text-ink-muted" value={job.last_run_at} fallback="No activity recorded" />
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </details>
          </section>

          {/* ================================================================
              3. RECENT FLAGS & WARNINGS LEDGER
             ================================================================ */}
          {canModerate && (
            <section id="dash-flags" aria-labelledby="flags-heading">
              <div className="px-5 sm:px-7 py-3 bg-canvas/70 border-b border-line flex flex-wrap items-center justify-between gap-3">
                <div className="flex flex-wrap items-baseline gap-3">
                  <span className="font-mono text-xs font-bold text-ink-muted">3</span>
                  <h2
                    id="flags-heading"
                    className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink"
                  >
                    Recent Flags &amp; Warnings
                  </h2>
                  <span className="hidden sm:inline text-xs text-ink-muted">
                    Select a member to open their staff dossier
                  </span>
                </div>
                <Link
                  to={guildPath(gid, '/moderation')}
                  className="group min-h-11 inline-flex items-center gap-1 text-sm font-semibold text-accent-ink hover:underline shrink-0"
                >
                  Manage all
                  <ArrowRightIcon
                    className="h-3.5 w-3.5 transition-transform duration-150 group-hover:translate-x-0.5"
                    aria-hidden="true"
                  />
                </Link>
              </div>

              {recentFlags.length === 0 ? (
                <div className="px-5 sm:px-7 py-6 text-sm text-ink-muted">
                  All quiet. No recent warnings or channel flags recorded.
                </div>
              ) : (
                <div className="divide-y divide-line">
                  {recentFlags.map((flag) => (
                    <div
                      key={flag.id}
                      className="px-5 sm:px-7 py-3.5 flex flex-wrap items-start justify-between gap-3 hover:bg-hover/50 transition-colors"
                    >
                      <div className="min-w-0 basis-full md:basis-[60%] space-y-1 flex-1">
                        <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm">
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
                              className="min-h-11 font-semibold text-accent-ink hover:underline"
                              aria-label={`Open staff dossier for ${flag.user_name || flag.user_id}`}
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
              aria-controls="dashboard-shortcut-links"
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
              id="dashboard-shortcut-links"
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
                      } ${idx > 1 ? 'sm:border-t border-line' : ''}`}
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
