import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowPathIcon,
  CheckCircleIcon,
  ClockIcon,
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

function buildChecklist(caps, overview, guildId) {
  const items = [];
  if (caps && caps.is_admin) {
    items.push({
      id: 'setup',
      title: 'Walk through the 6-Step Setup Configurator',
      desc: 'Verify channels, test your pronoun format against live members, and check bot permissions.',
      to: guildPath(guildId, '/configuration'),
      cta: 'Open Setup',
    });
  }
  if (caps && (caps.is_admin || caps.is_welcome_wagon)) {
    items.push({
      id: 'ww',
      title:
        (overview?.ready_for_graduation_count || 0) > 0
          ? `Review ${pluralize(overview.ready_for_graduation_count, 'member')} ready to graduate`
          : 'Check in on New In Town members',
      desc: 'Welcome new folks, check waiting-room arrivals, or graduate ready members in one click.',
      to: guildPath(guildId, '/welcome-wagon'),
      cta: 'Welcome Wagon',
    });
  }
  if (caps && (caps.is_admin || caps.is_moderator)) {
    items.push({
      id: 'mod',
      title:
        (overview?.open_flags_count || 0) > 0
          ? `Review ${pluralize(overview.open_flags_count, 'open flag or warning', 'open flags or warnings')}`
          : 'Explore Flags, Dossiers & Channel Locks',
      desc: 'Click any member name to inspect notes, warnings, and timeout controls in one drawer.',
      to: guildPath(guildId, '/moderation'),
      cta: 'Moderation',
    });
  }
  items.push({
    id: 'sam',
    title: 'Check Channel Health trends',
    desc: 'See which channels need a topic, pinned message, or permission check.',
    to: guildPath(guildId, '/sam-reports'),
    cta: 'Channel Health',
  });
  return items;
}

function Dashboard({ user }) {
  const toast = useToast();
  const { openDossier, refreshTick } = useDossier();
  const { guildId } = useGuildMetadata();
  const [overview, setOverview] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [checklistHidden, setChecklistHidden] = useState(() => {
    try {
      return window.localStorage.getItem('wlm_overview_checklist_hidden') === 'true';
    } catch {
      return false;
    }
  });

  const overviewRef = useRef(null);
  const caps = user?.capabilities;
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canWelcome = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));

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

  const toggleChecklist = (hidden) => {
    setChecklistHidden(hidden);
    try {
      window.localStorage.setItem('wlm_overview_checklist_hidden', String(hidden));
    } catch {
      // ignore
    }
  };

  const checklist = buildChecklist(caps, overview, guildId);

  return (
    <PageGuideLayout
      pageKey="dashboard"
      title={overview?.guild_name ? `${overview.guild_name} Overview` : 'Server Overview'}
      subtitle="Live community stats, waiting-room pulse, and background automation health."
      actions={
        <div className="flex items-center gap-2">
          {checklistHidden && (
            <button
              type="button"
              onClick={() => toggleChecklist(false)}
              className="px-3 py-2 rounded-lg text-xs font-medium bg-gray-800 hover:bg-gray-700 text-indigo-300 border border-gray-700"
            >
              Show Getting Started
            </button>
          )}
          <button
            type="button"
            disabled={refreshing}
            onClick={() => loadOverview(true)}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-50"
          >
            <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
            {refreshing ? 'Refreshing...' : 'Refresh'}
          </button>
        </div>
      }
    >
      {loading && !overview ? (
        <div className="text-sm text-gray-400 py-8">Loading server overview...</div>
      ) : error && !overview ? (
        <div className="rounded-xl bg-red-950/60 border border-red-700 p-5 text-sm text-red-200">
          Couldn&apos;t load the overview: {error}
        </div>
      ) : overview ? (
        <div className="space-y-6">
          {overview.bot_error && (
            <div className="rounded-xl bg-red-950/60 border border-red-600/80 p-4 text-sm text-red-200">
              <strong>Discord notice:</strong> {overview.bot_error}
            </div>
          )}

          {/* Role-Aware Getting Started Checklist */}
          {!checklistHidden && (
            <section className="rounded-xl bg-indigo-950/35 border border-indigo-500/35 p-5">
              <div className="flex items-start justify-between gap-3 mb-3">
                <div className="flex items-center gap-2">
                  <SparklesIcon className="h-5 w-5 text-indigo-300 shrink-0" />
                  <div>
                    <h3 className="text-sm font-semibold text-white">Getting Started</h3>
                    <p className="text-xs text-indigo-200/80">
                      Quick shortcuts tailored to your Discord staff roles.
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => toggleChecklist(true)}
                  className="text-xs text-gray-400 hover:text-white"
                >
                  Dismiss
                </button>
              </div>
              <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                {checklist.map((item) => (
                  <Link
                    key={item.id}
                    to={item.to}
                    className="rounded-lg bg-gray-900/75 hover:bg-gray-900 border border-gray-700/80 hover:border-indigo-500/60 p-3.5 flex items-center justify-between gap-3 transition"
                  >
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-white">{item.title}</p>
                      <p className="text-xs text-gray-400 mt-0.5 leading-snug">{item.desc}</p>
                    </div>
                    <span className="shrink-0 text-xs font-semibold text-indigo-300">{item.cta} →</span>
                  </Link>
                ))}
              </div>
            </section>
          )}

          {/* Primary KPI Cards */}
          <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
            <Link
              to={guildPath(guildId, '/members')}
              className="rounded-xl bg-gray-800 hover:bg-gray-800/80 border border-gray-700 hover:border-indigo-500/50 p-5 transition block"
            >
              <div className="flex items-center justify-between text-gray-400 text-xs font-medium">
                <span>Community Members</span>
                <UsersIcon className="h-5 w-5 text-indigo-400" />
              </div>
              <p className="text-2xl font-bold text-white mt-2">
                {formatNumber(overview.total_members)}
              </p>
              <p className="text-xs text-gray-400 mt-1">
                {formatNumber(overview.online_members)} online now · Bot uptime{' '}
                <span className="text-emerald-300 font-medium">
                  {formatUptime(overview.uptime_seconds)}
                </span>
              </p>
            </Link>

            {(() => {
              const Wrapper = canWelcome ? Link : 'div';
              const props = canWelcome
                ? {
                    to: guildPath(guildId, '/welcome-wagon'),
                    className:
                      'rounded-xl bg-gray-800 hover:bg-gray-800/80 border border-gray-700 hover:border-emerald-500/50 p-5 transition block',
                  }
                : { className: 'rounded-xl bg-gray-800 border border-gray-700 p-5' };
              return (
                <Wrapper {...props}>
                  <div className="flex items-center justify-between text-gray-400 text-xs font-medium">
                    <span>New In Town &amp; Waiting Room</span>
                    <UserGroupIcon className="h-5 w-5 text-emerald-400" />
                  </div>
                  <p className="text-2xl font-bold text-white mt-2">
                    {formatNumber(overview.new_in_town_count)}
                  </p>
                  <p className="text-xs text-gray-400 mt-1">
                    <span className="text-emerald-300 font-semibold">
                      {formatNumber(overview.ready_for_graduation_count)} ready to graduate
                    </span>{' '}
                    · {formatNumber(overview.waiting_room_count)} in waiting room
                  </p>
                </Wrapper>
              );
            })()}

            {(() => {
              const Wrapper = canModerate ? Link : 'div';
              const props = canModerate
                ? {
                    to: guildPath(guildId, '/moderation'),
                    className:
                      'rounded-xl bg-gray-800 hover:bg-gray-800/80 border border-gray-700 hover:border-amber-500/50 p-5 transition block',
                  }
                : { className: 'rounded-xl bg-gray-800 border border-gray-700 p-5' };
              return (
                <Wrapper {...props}>
                  <div className="flex items-center justify-between text-gray-400 text-xs font-medium">
                    <span>Open Flags &amp; Channel Locks</span>
                    <FlagIcon className="h-5 w-5 text-amber-400" />
                  </div>
                  <p className="text-2xl font-bold text-white mt-2">
                    {formatNumber(overview.open_flags_count)}
                  </p>
                  <p className="text-xs text-gray-400 mt-1 flex items-center gap-1.5">
                    <LockClosedIcon className="h-3.5 w-3.5 text-gray-400" />
                    {overview.active_locks_count === 0
                      ? 'No channels locked'
                      : `${pluralize(overview.active_locks_count, 'channel')} currently locked`}
                  </p>
                </Wrapper>
              );
            })()}

            <Link
              to={guildPath(guildId, '/suggestions')}
              className="rounded-xl bg-gray-800 hover:bg-gray-800/80 border border-gray-700 hover:border-indigo-500/50 p-5 transition block"
            >
              <div className="flex items-center justify-between text-gray-400 text-xs font-medium">
                <span>Suggestion Box Queue</span>
                <LightBulbIcon className="h-5 w-5 text-indigo-400" />
              </div>
              <p className="text-2xl font-bold text-white mt-2">
                {formatNumber(overview.pending_suggestions_count ?? 0)}
              </p>
              <p className="text-xs text-gray-400 mt-1">
                {(overview.pending_suggestions_count ?? 0) === 0
                  ? 'No suggestions waiting for review'
                  : `${pluralize(overview.pending_suggestions_count, 'suggestion')} awaiting approval`}
              </p>
            </Link>

            {canModerate && (
              <Link
                to={guildPath(guildId, '/ask-a-mod')}
                className="rounded-xl bg-gray-800 hover:bg-gray-800/80 border border-gray-700 hover:border-sky-500/50 p-5 transition block"
              >
                <div className="flex items-center justify-between text-gray-400 text-xs font-medium">
                  <span>Active Ask a Mod Threads</span>
                  <InboxStackIcon className="h-5 w-5 text-sky-400" />
                </div>
                <p className="text-2xl font-bold text-white mt-2">
                  {formatNumber(overview.active_ask_mod_count ?? 0)}
                </p>
                <p className="text-xs text-gray-400 mt-1">
                  {(overview.active_ask_mod_count ?? 0) === 0
                    ? 'All private member questions resolved'
                    : `${pluralize(overview.active_ask_mod_count, 'active thread')} open with moderators`}
                </p>
              </Link>
            )}

            <Link
              to={guildPath(guildId, '/sam-reports')}
              className={`rounded-xl bg-gray-800 hover:bg-gray-800/80 border border-gray-700 hover:border-teal-500/50 p-5 transition block ${
                canModerate ? '' : 'sm:col-span-2'
              }`}
            >
              <div className="flex items-center justify-between text-gray-400 text-xs font-medium">
                <span>Average Channel Health</span>
                <ShieldCheckIcon className="h-5 w-5 text-teal-400 shrink-0" />
              </div>
              <p className="text-2xl font-bold text-white mt-2">
                {overview.avg_sam_health_score !== null && overview.avg_sam_health_score !== undefined
                  ? `${overview.avg_sam_health_score} / 100`
                  : 'No check run yet'}
              </p>
              <p className="text-xs text-gray-400 mt-1">
                Tracking {pluralize(overview.sam_channels_count, 'text channel')} · View breakdown →
              </p>
            </Link>
          </div>

          {/* Background Automations Health Strip */}
          <section className="rounded-xl bg-gray-800 border border-gray-700 p-5">
            <div className="flex items-center gap-2 mb-3">
              <ClockIcon className="h-5 w-5 text-indigo-400" />
              <h3 className="text-sm font-semibold text-white">Background Automations</h3>
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
              {(overview.scheduled_jobs || []).map((job) => (
                <div
                  key={job.name}
                  className="rounded-lg bg-gray-900/75 border border-gray-700/80 px-3.5 py-3 flex items-center justify-between gap-2"
                >
                  <div className="min-w-0">
                    <p className="text-xs font-medium text-white truncate">{job.label}</p>
                    <p className="text-[11px] text-gray-400 mt-0.5">
                      Last ran: <TimeDisplay value={job.last_run_at} fallback="Waiting for first run" />
                    </p>
                  </div>
                  <CheckCircleIcon
                    className={`h-4 w-4 shrink-0 ${
                      job.last_run_at ? 'text-emerald-400' : 'text-gray-600'
                    }`}
                  />
                </div>
              ))}
            </div>
          </section>

          {/* Recent Flags & Warnings (Moderators & Admins) */}
          {canModerate && (
            <section className="rounded-xl bg-gray-800 border border-gray-700 overflow-hidden">
              <div className="px-5 py-4 border-b border-gray-700 flex items-center justify-between">
                <h3 className="text-sm font-semibold text-white">Recent Flags &amp; Warnings</h3>
                <Link
                  to={guildPath(guildId, '/moderation')}
                  className="text-xs font-medium text-indigo-300 hover:text-indigo-200"
                >
                  Manage all →
                </Link>
              </div>
              {overview.recent_flags.length === 0 ? (
                <div className="p-6 text-center text-sm text-gray-400">
                  All quiet! No recent warnings or channel flags.
                </div>
              ) : (
                <div className="divide-y divide-gray-700/70">
                  {overview.recent_flags.map((flag) => (
                    <div
                      key={flag.id}
                      className="px-5 py-3.5 flex flex-wrap items-start justify-between gap-3 hover:bg-gray-700/40"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2 text-xs">
                          <span
                            className={`px-2 py-0.5 rounded-full font-semibold ${
                              flag.warning_type === 'red'
                                ? 'bg-red-900/70 text-red-200 border border-red-700'
                                : 'bg-amber-900/70 text-amber-200 border border-amber-700'
                            }`}
                          >
                            {flag.warning_type === 'red' ? 'Red' : 'Yellow'} #{flag.id}
                          </span>
                          {flag.user_id ? (
                            <button
                              type="button"
                              onClick={() => openDossier(flag.user_id, flag.user_name)}
                              className="font-semibold text-indigo-300 hover:text-indigo-200 hover:underline"
                            >
                              {flag.user_name || 'Member'}
                            </button>
                          ) : (
                            <span className="font-semibold text-gray-200">
                              {flag.channel_name || 'Channel'}
                            </span>
                          )}
                          <span className="text-gray-500">
                            · {flag.is_active ? 'Open' : 'Resolved'} · By {flag.moderator_name}
                          </span>
                        </div>
                        <p className="text-sm text-gray-200 break-words">{flag.reason}</p>
                      </div>
                      <TimeDisplay value={flag.created_at} className="text-xs text-gray-400 shrink-0" />
                    </div>
                  ))}
                </div>
              )}
            </section>
          )}
        </div>
      ) : null}
    </PageGuideLayout>
  );
}

export default Dashboard;
