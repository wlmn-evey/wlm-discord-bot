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

/**
 * How this page words each kind of waiting work. What is waiting, who can do it and in which order
 * is decided by the server (`src/waiting/mod.rs`).
 */
const WAITING_KINDS = {
  flag: {
    tone: 'danger',
    tag: 'Flags',
    checking: 'channel flags',
    title: (count) => `${pluralize(count, 'channel flag')} to check`,
    detail: 'Someone asked a conversation to slow down or stop.',
    cta: 'Review Flags',
    to: '/moderation?scope=channel',
  },
  ask_mod: {
    tone: 'warning',
    tag: 'Ask a Mod',
    checking: 'Ask a Mod',
    title: (count) => `${pluralize(count, 'private question')} waiting for a reply`,
    detail: 'Members sent them to your moderation team with Ask a Mod.',
    cta: 'Open Inbox',
    to: '/ask-a-mod?show=awaiting_staff',
    canBeClaimed: true,
  },
  appeal: {
    tone: 'warning',
    tag: 'Appeals',
    checking: 'appeals',
    title: (count) => `${pluralize(count, 'appeal')} to decide`,
    detail: 'An appeal that nobody decides is turned down automatically.',
    cta: 'Review Appeals',
    to: '/moderation?tab=appeals',
  },
  welcome_help: {
    tone: 'warning',
    tag: 'Welcome team',
    checking: 'calls for help from the welcome team',
    title: (count) => `${pluralize(count, 'newcomer')} the welcome team needs help with`,
    detail: 'A welcome host asked the moderators to step in, or they asked for help themselves in a check-in.',
    cta: 'See What They Wrote',
    to: '/welcome-wagon?show=escalated',
  },
  announcement: {
    tone: 'danger',
    tag: 'Announcements',
    checking: 'announcements',
    title: (count) => `${pluralize(count, 'announcement')} may not have been sent`,
    detail: 'Something went wrong when it was time to post. Check the channel before you reschedule.',
    cta: 'Check Announcements',
    to: '/announcements?show=failed',
  },
  privacy_request: {
    tone: 'accent',
    tag: 'Privacy',
    checking: 'privacy requests',
    title: (count) => `${pluralize(count, 'privacy request')} to answer`,
    detail: 'Members were promised an answer within 30 days.',
    cta: 'Open Requests',
    to: '/privacy-admin',
  },
  waiting_room: {
    tone: 'warning',
    tag: 'Waiting room',
    checking: 'the waiting room',
    title: (count) => `${pluralize(count, 'member')} waiting for approval`,
    detail: 'Review arrivals and let them in.',
    cta: 'Open Waiting Room',
    to: '/welcome-wagon?tab=waiting-room',
  },
  newcomer: {
    tone: 'info',
    tag: 'Welcome',
    checking: 'newcomers',
    title: (count) => `${pluralize(count, 'newcomer')} to welcome`,
    detail: 'They were let in, and nobody has marked them as welcomed yet.',
    cta: 'Open Welcome Queue',
    to: '/welcome-wagon?show=to_welcome',
    canBeClaimed: true,
  },
  question: {
    tone: 'accent',
    tag: 'Q&A',
    checking: 'questions',
    title: (count) => `${pluralize(count, 'question')} awaiting approval`,
    detail: 'Members see a question once it is approved.',
    cta: 'Check Questions',
    to: '/qa',
  },
  answer: {
    tone: 'accent',
    tag: 'Q&A',
    checking: 'answers',
    title: (count) => `${pluralize(count, 'answer')} awaiting approval`,
    detail: 'Members see an answer once it is approved.',
    cta: 'Check Answers',
    to: '/qa',
  },
  suggestion: {
    tone: 'accent',
    tag: 'Suggestions',
    checking: 'suggestions',
    title: (count) => `${pluralize(count, 'suggestion')} awaiting approval`,
    detail: 'Approve or respond to community ideas before posting them for voting.',
    cta: 'Review Queue',
    to: '/suggestions',
  },
  automod_suggestion: {
    tone: 'accent',
    tag: 'Automod',
    checking: 'automod proposals',
    title: (count) => `${pluralize(count, 'automod change')} suggested by staff`,
    detail: 'A rule only takes effect once an admin approves it.',
    cta: 'Review Proposals',
    to: '/automod?tab=proposals',
  },
  graduation: {
    tone: 'success',
    tag: 'Graduation',
    checking: 'graduations',
    title: (count) => `${pluralize(count, 'member')} ready to graduate`,
    detail: 'They reached the activity milestone for new members.',
    cta: 'Review Graduations',
    to: '/welcome-wagon?tab=ready',
    // Their date is when they joined, not since when they have been ready.
    hasNoWait: true,
  },
  lock: {
    tone: 'info',
    tag: 'Channel locks',
    checking: 'channel locks',
    title: (count) => `${pluralize(count, 'channel')} to unlock by hand`,
    detail: 'No end time is set, or the automatic unlock did not work. They stay locked until someone opens them.',
    cta: 'Manage Locks',
    to: '/moderation?tab=locks',
  },
};

/** For a kind that the server learned about after this page was opened. */
const NEW_KIND = {
  tone: 'accent',
  tag: 'New',
  checking: 'something new',
  title: (count) => `${pluralize(count, 'new job')} waiting`,
  detail: 'This page is older than the server. Reload it to see what this is.',
  cta: 'Reload This Page',
  to: '/',
  needsReload: true,
};

const wordsFor = (kind) => WAITING_KINDS[kind] ?? NEW_KIND;

/** What to say instead when the person looking can't do it themself. */
const SOMEONE_ELSE_CAN = {
  a_moderator: 'Only a moderator can approve them. Check who needs help joining.',
  another_moderator: 'Someone else has to decide: it is about you, it was your own decision, or it takes a higher role than yours.',
};

const ACCESS_LOST = [401, 403, 404];

/** In place of a number that couldn't be counted. */
const NOT_KNOWN = (
  <>
    <span aria-hidden="true">—</span>
    <span className="sr-only">Not known right now</span>
  </>
);

const list = new Intl.ListFormat('en-US', { type: 'conjunction' });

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

function claimedNote({ total, now }) {
  const claimed = total - now;
  if (claimed === 0) return '';
  if (total === 1) return ' Someone else has claimed it.';
  return claimed === total
    ? ' Other people have claimed all of them.'
    : ` ${formatNumber(claimed)} of them already claimed by someone else.`;
}

function waitingTime({ total, oldest, next_due: nextDue }, words) {
  if (nextDue) {
    const isOver = new Date(nextDue).getTime() < Date.now();
    return { label: isOver ? 'Deadline passed:' : 'Next deadline:', value: nextDue };
  }
  if (!oldest || words.hasNoWait) return null;
  return { label: total > 1 ? 'Oldest:' : '', value: oldest };
}

function buildAttentionItems({ waiting, activeGuild, isAdmin, gid }) {
  // What this person can do comes before what they can only see, and what can't wait before the rest.
  const urgency = (kind) => (kind.who_can === 'you' ? 0 : 2) + (kind.now > 0 ? 0 : 1);
  const items = (waiting?.kinds ?? [])
    .filter((kind) => kind.total > 0)
    .sort((a, b) => urgency(a) - urgency(b))
    .map((kind) => {
      const words = wordsFor(kind.kind);
      return {
        id: kind.kind,
        tone: words.tone,
        tag: words.tag,
        title: words.title(kind.total),
        detail: SOMEONE_ELSE_CAN[kind.who_can] ?? words.detail + (words.canBeClaimed ? claimedNote(kind) : ''),
        time: waitingTime(kind, words),
        cta: words.cta,
        to: guildPath(gid, words.to),
        needsReload: words.needsReload,
      };
    });

  if (activeGuild && !activeGuild.setup_completed && isAdmin) {
    items.push({
      id: 'setup',
      tone: 'accent',
      tag: 'Setup Required',
      title: 'Finish initial server setup',
      detail: 'Pick your moderation channels, onboarding roles, and optional bot modules.',
      time: null,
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
  const [snapshot, setSnapshot] = useState(null);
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

  const snapshotRef = useRef(null);
  const gid = guildId || user?.guild_id || activeGuild?.guild_id || null;
  const isCurrentGuild = snapshot?.overview.guild_id === gid;
  const overview = isCurrentGuild ? snapshot.overview : null;
  const waiting = isCurrentGuild ? snapshot.waiting : null;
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
      const hasData = snapshotRef.current?.overview.guild_id === gid;
      const show = (next) => {
        snapshotRef.current = next;
        setSnapshot(next);
        setUpdatedAt(next && new Date().toISOString());
      };
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const [nextOverview, nextWaiting] = await Promise.all([
          apiFetch('/api/overview', { signal, guildId: gid }),
          apiFetch('/api/waiting', { signal, guildId: gid }).catch((err) => {
            // A list from a moment ago is better than none, so then the whole refresh has failed.
            if (hasData || isAbortError(err) || ACCESS_LOST.includes(err.status)) throw err;
            // The rest of the page is still useful, and it says that this part is missing.
            return null;
          }),
        ]);
        if (!isCurrent()) return;
        const isOtherGuild = (data) => data?.guild_id !== gid;
        if (!gid || isOtherGuild(nextOverview) || (nextWaiting && isOtherGuild(nextWaiting))) {
          show(null);
          setError('Could not verify the selected server. Return to Your Discord Servers and choose it again.');
          return;
        }
        show({ overview: nextOverview, waiting: nextWaiting });
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        // A revoked permission must not leave a staff snapshot on screen.
        if (!hasData || ACCESS_LOST.includes(err.status)) show(null);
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
    loadOverview(Boolean(snapshotRef.current));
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
    () => buildAttentionItems({ waiting, activeGuild, isAdmin, gid }),
    [waiting, activeGuild, isAdmin, gid]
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
    if (canWelcome || canModerate) {
      list.unshift({
        id: 'ww',
        label: labels.welcomeTeamRole,
        hint: canWelcome
          ? 'Check waiting-room arrivals and graduate ready newcomers.'
          : 'Approve waiting-room arrivals and help the welcome team.',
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
  const counted = useMemo(
    () => new Map((waiting?.kinds ?? []).map((kind) => [kind.kind, kind])),
    [waiting]
  );
  const gaps = waiting?.incomplete ?? [];
  const isMissing = (section) => Boolean(overview?.unavailable_sections?.includes(section));
  const jobsUnavailable = isMissing('jobs');
  const peopleUncounted = isMissing('onboarding');
  const named = (list) => list.map((gap) => wordsFor(gap.kind).checking);
  const notSetUp = named(gaps.filter((gap) => gap.why === 'not_set_up'));
  // Whatever the other reasons are, they can be over the next time someone looks.
  const passing = gaps.filter((gap) => gap.why !== 'not_set_up');
  const partlyChecked = named(passing.filter((gap) => counted.has(gap.kind)));
  const unchecked = [
    ...named(passing.filter((gap) => !counted.has(gap.kind))),
    ...(peopleUncounted ? ['the onboarding numbers'] : []),
    ...(jobsUnavailable ? ['automation history'] : []),
  ];
  // Only then may this page say that nothing is waiting.
  const everythingChecked = Boolean(waiting && !error && gaps.length === 0);
  const showMembers = coverage !== 'unavailable';
  const canCheckAgain = Boolean(
    error || coverage !== 'complete' || !waiting || passing.length || jobsUnavailable || peopleUncounted || overview?.bot_error
  );
  const incomplete = canCheckAgain || notSetUp.length > 0;
  const recentFlags = overview?.recent_flags || [];
  const jobs = overview?.scheduled_jobs || [];

  const ribbonMetrics = useMemo(() => {
    if (!overview) return [];
    const list = [];
    const flags = counted.get('flag');
    if (flags) {
      list.push({
        id: 'flags',
        value: formatNumber(flags.total),
        label: 'Channel Flags',
        tone: flags.total > 0 ? 'warning' : 'success',
      });
    }
    const ready = counted.get('graduation');
    if (ready) {
      list.push({
        id: 'ready',
        value: formatNumber(ready.total),
        label: coverage === 'partial' ? 'Ready so far' : 'Ready',
        tone: ready.total > 0 ? 'success' : 'neutral',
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
  }, [overview, counted, coverage, showMembers]);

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
                {partlyChecked.length > 0 && <p>Some people may be missing from {list.format(partlyChecked)}.</p>}
                {!waiting && <p>Could not check what is waiting for you.</p>}
                {unchecked.length > 0 && <p>Could not check {list.format(unchecked)}.</p>}
                {notSetUp.length > 0 && (
                  <p>
                    A role or channel is not set, so people may be missing from {list.format(notSetUp)}.{' '}
                    {isAdmin ? (
                      <>
                        Choose it in{' '}
                        <Link to={guildPath(gid, '/configuration')} className="font-semibold underline">
                          Setup &amp; Settings
                        </Link>
                        .
                      </>
                    ) : (
                      'Ask an admin to choose it in Setup & Settings.'
                    )}
                  </p>
                )}
                {canCheckAgain && <p>Use Refresh to check again.</p>}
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
                  : everythingChecked ? 'No items' : 'Incomplete'}
              </span>
            </div>

            {attentionItems.length === 0 ? (
              <div className="px-5 sm:px-7 py-5 flex items-center gap-3">
                {everythingChecked && <CheckCircleIcon className="h-6 w-6 text-sage-ink shrink-0" aria-hidden="true" />}
                <p className="text-base text-ink-secondary">
                  {everythingChecked
                    ? 'Nothing is waiting for you right now.'
                    : 'Nothing found so far, but not everything could be checked.'}
                </p>
              </div>
            ) : (
              <ol className="divide-y divide-line">
                {attentionItems.map((item) => (
                  <li key={item.id}>
                    <Link
                      to={item.to}
                      reloadDocument={item.needsReload}
                      className="group flex flex-col sm:flex-row sm:items-center justify-between gap-2 sm:gap-4 px-5 sm:px-7 py-4 hover:bg-hover/65 transition-colors"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className={`inline-flex px-2 py-0.5 rounded-md border text-xs font-bold ${TONE_PILLS[item.tone]}`}>
                            {item.tag}
                          </span>
                          <p className="text-base font-bold text-ink group-hover:text-accent-ink">{item.title}</p>
                        </div>
                        <p className="text-sm text-ink-secondary max-w-[65ch]">
                          {item.detail}
                          {item.time && (
                            <span className="whitespace-nowrap text-ink-muted">
                              {' · '}
                              {item.time.label} <TimeDisplay value={item.time.value} />
                            </span>
                          )}
                        </p>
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
                          {peopleUncounted ? NOT_KNOWN : formatNumber(overview.new_in_town_count)}
                        </dd>
                      </div>
                      <div className="pl-3">
                        <dt className="text-sm text-ink-muted">{labels.waitingRoomRole}</dt>
                        <dd className="font-mono text-lg font-bold text-ink mt-0.5 tabular-nums">
                          {peopleUncounted ? NOT_KNOWN : formatNumber(overview.waiting_room_count)}
                        </dd>
                      </div>
                    </dl>
                    {coverage === 'partial' && <p className="text-sm text-ochre-ink">Role counts include loaded members only.</p>}
                  </>
                ) : (
                  <p className="text-sm text-ink-muted">Live membership and onboarding counts are unavailable.</p>
                )}
                {(canWelcome || canModerate) && (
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
              {jobsUnavailable || jobs.length === 0 ? (
                <p className="px-5 sm:px-7 pb-4 text-sm text-ink-muted">
                  {jobsUnavailable ? 'Automation history is unavailable.' : 'No automations to display.'}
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
