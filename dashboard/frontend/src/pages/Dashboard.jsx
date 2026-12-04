import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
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
import { apiFetch, guildPath } from '../api';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, formatUptime, pluralize } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import { OverviewSkeleton } from '../components/Skeleton';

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

  const loadOverview = useCallback(
    async (isRefresh = false) => {
      const hasData = Boolean(overviewRef.current);
      try {
        if (isRefresh && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const data = await apiFetch('/api/overview');
        overviewRef.current = data;
        setOverview(data);
        setError(null);
      } catch (err) {
        if (isRefresh && hasData) toast.error(err.message);
        else setError(err.message);
      } finally {
        setLoading(false);
        setRefreshing(false);
      }
    },
    [toast]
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

  return (
    <PageGuideLayout
      pageKey="dashboard"
      title={overview?.guild_name ? `${overview.guild_name}` : 'Server Overview'}
      subtitle="What needs attention right now, followed by community health and recent activity."
      actions={
        <button
          type="button"
          disabled={refreshing}
          onClick={() => loadOverview(true)}
          className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-xl text-sm font-medium bg-card hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
        >
          <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} aria-hidden="true" />
          {refreshing ? 'Refreshing...' : 'Refresh'}
        </button>
      }
    >
      {loading && !overview ? (
        <OverviewSkeleton />
      ) : error && !overview ? (
        <div className="rounded-2xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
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
          <section aria-labelledby="triage-heading" className="wlm-surface overflow-hidden">
            <div className="px-5 py-4 border-b border-line flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 id="triage-heading" className="text-base font-semibold text-ink">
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
                <div className="flex items-start gap-3">
                  <div className="p-2.5 rounded-xl bg-sage-bg border border-sage-border text-sage-ink shrink-0">
                    <CheckCircleIcon className="h-5 w-5" aria-hidden="true" />
                  </div>
                  <div>
                    <p className="text-sm font-semibold text-ink">All caught up</p>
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
                {attentionItems.map((item) => {
                  const Icon = item.icon;
                  const badgeCls = TONE_BADGES[item.tone] || TONE_BADGES.accent;
                  return (
                    <li key={item.id}>
                      <Link
                        to={item.to}
                        className="group flex flex-wrap sm:flex-nowrap items-center justify-between gap-4 px-5 py-4 hover:bg-hover/70 transition-colors"
                      >
                        <div className="flex items-start gap-3.5 min-w-0">
                          <span
                            className={`p-2 rounded-xl border shrink-0 mt-0.5 ${badgeCls}`}
                            aria-hidden="true"
                          >
                            <Icon className="h-5 w-5" />
                          </span>
                          <div className="min-w-0">
                            <p className="text-sm font-semibold text-ink group-hover:text-accent-ink transition-colors">
                              {item.title}
                            </p>
                            <p className="text-xs text-ink-muted mt-0.5 leading-relaxed max-w-[62ch]">
                              {item.detail}
                            </p>
                          </div>
                        </div>
                        <span className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-inset group-hover:bg-accent group-hover:text-on-accent text-ink border border-line group-hover:border-accent shrink-0 transition-colors">
                          {item.cta}
                          <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        </span>
                      </Link>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>

          {/* 2. REFERENCE LAYER: Community Snapshot (3 calm, purposeful columns) */}
          <section aria-label="Community snapshot" className="grid grid-cols-1 lg:grid-cols-3 gap-4">
            {/* People & Onboarding */}
            <div className="wlm-surface p-5 flex flex-col justify-between gap-4">
              <div className="space-y-3">
                <div className="flex items-center justify-between">
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                    People &amp; Onboarding
                  </h3>
                  <UsersIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                </div>
                <div className="flex items-baseline gap-2.5">
                  <span className="text-3xl font-bold text-ink tabular-nums tracking-tight">
                    {formatNumber(overview.total_members)}
                  </span>
                  <span className="text-xs text-ink-muted tabular-nums">
                    {formatNumber(overview.online_members)} online now
                  </span>
                </div>
                <dl className="grid grid-cols-2 gap-2 pt-1">
                  <div className="wlm-inset px-3 py-2">
                    <dt className="text-[11px] text-ink-muted">New In Town</dt>
                    <dd className="text-sm font-semibold text-ink tabular-nums mt-0.5">
                      {formatNumber(overview.new_in_town_count)}
                    </dd>
                  </div>
                  <div className="wlm-inset px-3 py-2">
                    <dt className="text-[11px] text-ink-muted">Waiting Room</dt>
                    <dd className="text-sm font-semibold text-ink tabular-nums mt-0.5">
                      {formatNumber(overview.waiting_room_count)}
                    </dd>
                  </div>
                </dl>
              </div>
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1 pt-2 border-t border-line text-xs font-medium">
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
            </div>

            {/* Channel Health (SAM) */}
            <div className="wlm-surface p-5 flex flex-col justify-between gap-4">
              <div className="space-y-3">
                <div className="flex items-center justify-between">
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                    Channel Health
                  </h3>
                  <ShieldCheckIcon className="h-4 w-4 text-sage-ink" aria-hidden="true" />
                </div>
                <div className="flex items-baseline gap-2">
                  <span className="text-3xl font-bold text-ink tabular-nums tracking-tight">
                    {healthScore !== null ? `${healthScore}` : 'N/A'}
                  </span>
                  <span className="text-xs text-ink-muted">
                    {healthScore !== null ? '/ 100 average score' : 'No check run yet'}
                  </span>
                </div>
                <div className="space-y-1.5">
                  <div
                    className="h-2 w-full rounded-full bg-inset overflow-hidden"
                    role="progressbar"
                    aria-valuenow={healthScore ?? 0}
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-label="Average channel health score"
                  >
                    <div
                      className="h-full rounded-full bg-accent transition-all duration-500"
                      style={{
                        width: `${healthScore ?? 0}%`,
                        transitionTimingFunction: 'var(--ease-out-quart)',
                      }}
                    />
                  </div>
                  <p className="text-xs text-ink-muted">
                    Tracking {pluralize(overview.sam_channels_count, 'text channel')}.
                  </p>
                </div>
              </div>
              <div className="pt-2 border-t border-line text-xs font-medium">
                <Link
                  to={guildPath(gid, '/sam-reports')}
                  className="inline-flex items-center gap-1 text-accent-ink hover:underline"
                >
                  Open channel breakdown
                  <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                </Link>
              </div>
            </div>

            {/* Bot & Background Automations */}
            <div className="wlm-surface p-5 flex flex-col justify-between gap-3">
              <div className="space-y-3">
                <div className="flex items-center justify-between">
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                    Bot &amp; Automations
                  </h3>
                  <ClockIcon className="h-4 w-4 text-ink-muted" aria-hidden="true" />
                </div>
                <p className="text-xs text-ink-secondary">
                  Bot uptime:{' '}
                  <span className="font-semibold text-sage-ink tabular-nums">
                    {formatUptime(overview.uptime_seconds)}
                  </span>
                </p>
                <ul className="space-y-2">
                  {(overview.scheduled_jobs || []).map((job) => (
                    <li
                      key={job.name}
                      className="flex items-center justify-between gap-2 text-xs wlm-inset px-3 py-2"
                    >
                      <div className="min-w-0">
                        <p className="font-medium text-ink truncate">{job.label}</p>
                        <p className="text-[11px] text-ink-muted">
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

          {/* 3. Recent Flags & Warnings (Moderators & Admins) */}
          {canModerate && (
            <section className="wlm-surface overflow-hidden">
              <div className="px-5 py-4 border-b border-line flex items-center justify-between gap-3">
                <div>
                  <h3 className="text-sm font-semibold text-ink">Recent Flags &amp; Warnings</h3>
                  <p className="text-xs text-ink-muted mt-0.5">
                    Click any member name to open their full staff dossier.
                  </p>
                </div>
                <Link
                  to={guildPath(gid, '/moderation')}
                  className="inline-flex items-center gap-1 text-xs font-semibold text-accent-ink hover:underline shrink-0"
                >
                  Manage all
                  <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
                      className="px-5 py-3.5 flex flex-wrap items-start justify-between gap-3 hover:bg-hover/60 transition-colors"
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
            </section>
          )}

          {/* 4. Quiet Collapsible Role Shortcuts */}
          <section className="wlm-surface overflow-hidden">
            <button
              type="button"
              onClick={toggleShortcuts}
              aria-expanded={shortcutsOpen}
              className="w-full px-5 py-3.5 flex items-center justify-between gap-3 text-left hover:bg-hover/50 transition-colors"
            >
              <div className="flex items-center gap-2.5">
                <UserGroupIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                <span className="text-sm font-semibold text-ink">Quick Shortcuts for Your Roles</span>
              </div>
              <ChevronDownIcon
                className={`h-4 w-4 text-ink-muted shrink-0 transition-transform duration-200 ${
                  shortcutsOpen ? 'rotate-180' : 'rotate-0'
                }`}
                style={{ transitionTimingFunction: 'var(--ease-out-quart)' }}
                aria-hidden="true"
              />
            </button>
            <div className="wlm-accordion" data-open={shortcutsOpen ? 'true' : 'false'}>
              <div>
                <div className="px-5 pb-5 pt-2 border-t border-line grid grid-cols-1 sm:grid-cols-2 gap-3">
                  {roleShortcuts.map((item) => (
                    <Link
                      key={item.id}
                      to={item.to}
                      className="wlm-card-interactive wlm-inset px-4 py-3 flex items-center justify-between gap-3 hover:bg-hover"
                    >
                      <div className="min-w-0">
                        <p className="text-sm font-semibold text-ink">{item.label}</p>
                        <p className="text-xs text-ink-muted mt-0.5 leading-snug">{item.hint}</p>
                      </div>
                      <ArrowRightIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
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
