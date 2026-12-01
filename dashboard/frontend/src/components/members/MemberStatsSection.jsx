import React, { useState } from 'react';
import {
  ChartBarIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  ExclamationTriangleIcon,
  ShieldCheckIcon,
  SparklesIcon,
  UserGroupIcon,
  UsersIcon,
} from '@heroicons/react/24/outline';
import { formatNumber, roleColorHex } from '../../utils/format';

function JoinTimelineChart({ timeline }) {
  if (!timeline || timeline.length === 0) return null;
  const maxVal = Math.max(1, ...timeline.map((b) => b.count));
  const total12m = timeline.reduce((acc, b) => acc + b.count, 0);

  return (
    <div className="rounded-xl bg-gray-900/70 border border-gray-700/80 p-4 flex flex-col justify-between">
      <div className="flex items-center justify-between gap-2 mb-3">
        <div>
          <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-300">
            Member Joins (Last 12 Months)
          </h4>
          <p className="text-[11px] text-gray-400 mt-0.5">
            {formatNumber(total12m)} current members joined in the last year
          </p>
        </div>
      </div>

      <div className="h-32 flex items-end gap-1.5 pt-4">
        {timeline.map((bucket) => {
          const pct = bucket.count === 0 ? 4 : Math.max(8, Math.round((bucket.count / maxVal) * 100));
          return (
            <div
              key={bucket.key}
              className="flex-1 flex flex-col items-center justify-end h-full group min-w-0"
              title={`${bucket.label}: ${formatNumber(bucket.count)} joined`}
            >
              <span className="text-[10px] font-medium text-indigo-200 opacity-0 group-hover:opacity-100 transition mb-1 tabular-nums">
                {bucket.count}
              </span>
              <div className="w-full flex items-end justify-center h-20">
                <div
                  className={`w-full max-w-[26px] rounded-t transition-all ${
                    bucket.count > 0
                      ? 'bg-indigo-500/80 group-hover:bg-indigo-400'
                      : 'bg-gray-700/60'
                  }`}
                  style={{ height: `${pct}%` }}
                />
              </div>
              <span className="text-[9px] text-gray-400 mt-1.5 truncate w-full text-center">
                {bucket.label.split(' ')[0]}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function BucketBars({ title, subtitle, buckets, barClass = 'bg-teal-500/80' }) {
  const total = Math.max(
    1,
    (buckets || []).reduce((acc, b) => acc + b.count, 0)
  );
  const maxVal = Math.max(1, ...(buckets || []).map((b) => b.count));

  return (
    <div className="rounded-xl bg-gray-900/70 border border-gray-700/80 p-4 space-y-2.5">
      <div>
        <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-300">{title}</h4>
        {subtitle && <p className="text-[11px] text-gray-400 mt-0.5">{subtitle}</p>}
      </div>
      <div className="space-y-2">
        {(buckets || []).map((b) => {
          const widthPct = b.count === 0 ? 0 : Math.max(4, Math.round((b.count / maxVal) * 100));
          const sharePct = Math.round((b.count / total) * 100);
          return (
            <div key={b.key} className="space-y-1">
              <div className="flex items-center justify-between text-xs">
                <span className="text-gray-300 truncate">{b.label}</span>
                <span className="text-gray-400 tabular-nums shrink-0 ml-2">
                  <strong className="text-white">{formatNumber(b.count)}</strong> ({sharePct}%)
                </span>
              </div>
              <div className="h-1.5 w-full rounded-full bg-gray-800 overflow-hidden">
                <div className={`h-full rounded-full ${barClass}`} style={{ width: `${widthPct}%` }} />
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function MemberStatsSection({ stats, activeStatus, activeRoleId, onQuickFilter, onSelectRole }) {
  const [chartsOpen, setChartsOpen] = useState(() => {
    try {
      const saved = window.localStorage.getItem('wlm_members_charts_open');
      return saved === null ? true : saved === 'true';
    } catch {
      return true;
    }
  });

  if (!stats) return null;

  const toggleCharts = () => {
    setChartsOpen((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem('wlm_members_charts_open', String(next));
      } catch {
        // ignore storage errors
      }
      return next;
    });
  };

  const humanTotal = Math.max(1, stats.human_members);
  const onlineAny = (stats.presence?.online || 0) + (stats.presence?.idle || 0) + (stats.presence?.dnd || 0);
  const onlinePct = stats.human_members > 0 ? Math.round((onlineAny / stats.human_members) * 100) : 0;

  const pronounTotal = (stats.onboarding?.pronoun_compliant || 0) + (stats.onboarding?.pronoun_missing || 0);
  const pronounPct =
    pronounTotal > 0 ? Math.round(((stats.onboarding?.pronoun_compliant || 0) / pronounTotal) * 100) : 100;

  const active30Pct =
    stats.human_members > 0
      ? Math.round(((stats.engagement?.active_30d || 0) / stats.human_members) * 100)
      : 0;

  const maxRoleCount = Math.max(1, ...(stats.top_roles || []).map((r) => r.member_count));

  return (
    <section className="space-y-4" aria-label="Community member statistics">
      {/* Top 4 KPI Cards */}
      <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-3.5">
        {/* Card 1: Population & Live Presence */}
        <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-col justify-between gap-3">
          <div>
            <div className="flex items-center justify-between text-xs font-medium text-gray-400">
              <span>Server Population</span>
              <UsersIcon className="h-4 w-4 text-indigo-400" />
            </div>
            <div className="flex items-baseline gap-2 mt-1.5">
              <p className="text-2xl font-bold text-white tabular-nums">
                {formatNumber(stats.human_members)}
              </p>
              <span className="text-xs text-gray-400">
                humans ·{' '}
                <button
                  type="button"
                  onClick={() => onQuickFilter('bots')}
                  className="text-indigo-300 hover:underline"
                >
                  {formatNumber(stats.bot_count)} bots
                </button>
              </span>
            </div>
          </div>

          <div className="space-y-1.5">
            <div className="flex h-2 w-full rounded-full overflow-hidden bg-gray-900">
              <div
                className="bg-emerald-500"
                style={{ width: `${((stats.presence?.online || 0) / humanTotal) * 100}%` }}
                title={`Online: ${stats.presence?.online || 0}`}
              />
              <div
                className="bg-amber-400"
                style={{ width: `${((stats.presence?.idle || 0) / humanTotal) * 100}%` }}
                title={`Idle: ${stats.presence?.idle || 0}`}
              />
              <div
                className="bg-red-500"
                style={{ width: `${((stats.presence?.dnd || 0) / humanTotal) * 100}%` }}
                title={`Do Not Disturb: ${stats.presence?.dnd || 0}`}
              />
              <div
                className="bg-gray-600/80"
                style={{ width: `${((stats.presence?.offline || 0) / humanTotal) * 100}%` }}
                title={`Offline: ${stats.presence?.offline || 0}`}
              />
            </div>
            <div className="flex flex-wrap items-center justify-between gap-1 text-[11px] text-gray-400">
              <button
                type="button"
                onClick={() => onQuickFilter(activeStatus === 'online' ? 'all' : 'online')}
                className="text-emerald-300 hover:underline font-medium"
              >
                {formatNumber(onlineAny)} online ({onlinePct}%)
              </button>
              <span className="tabular-nums">
                🟢 {stats.presence?.online || 0} · 🟠 {stats.presence?.idle || 0} · 🔴{' '}
                {stats.presence?.dnd || 0}
              </span>
            </div>
          </div>
        </div>

        {/* Card 2: Onboarding & Pronoun Health */}
        <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-col justify-between gap-3">
          <div>
            <div className="flex items-center justify-between text-xs font-medium text-gray-400">
              <span>Onboarding &amp; Pronouns</span>
              <UserGroupIcon className="h-4 w-4 text-emerald-400" />
            </div>
            <div className="flex items-baseline gap-2 mt-1.5">
              <p className="text-2xl font-bold text-white tabular-nums">{pronounPct}%</p>
              <span className="text-xs text-gray-400">pronoun compliance</span>
            </div>
          </div>

          <div className="flex flex-wrap gap-1.5 text-[11px]">
            <button
              type="button"
              onClick={() => onQuickFilter('ready_to_graduate')}
              className="px-2 py-0.5 rounded-full bg-emerald-900/50 text-emerald-200 border border-emerald-700/60 hover:bg-emerald-900/80 transition"
            >
              {formatNumber(stats.onboarding?.ready_for_graduation || 0)} ready to graduate
            </button>
            <button
              type="button"
              onClick={() => onQuickFilter('waiting_room')}
              className="px-2 py-0.5 rounded-full bg-sky-900/50 text-sky-200 border border-sky-700/60 hover:bg-sky-900/80 transition"
            >
              {formatNumber(stats.onboarding?.waiting_room || 0)} waiting room
            </button>
            {(stats.onboarding?.pronoun_missing || 0) > 0 && (
              <button
                type="button"
                onClick={() => onQuickFilter('pronoun_missing')}
                className="px-2 py-0.5 rounded-full bg-amber-900/50 text-amber-200 border border-amber-700/60 hover:bg-amber-900/80 transition"
              >
                {formatNumber(stats.onboarding.pronoun_missing)} missing pronouns
              </button>
            )}
          </div>
        </div>

        {/* Card 3: Engagement & Growth */}
        <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-col justify-between gap-3">
          <div>
            <div className="flex items-center justify-between text-xs font-medium text-gray-400">
              <span>Engagement &amp; Growth</span>
              <SparklesIcon className="h-4 w-4 text-teal-400" />
            </div>
            <div className="flex items-baseline gap-2 mt-1.5">
              <p className="text-2xl font-bold text-white tabular-nums">
                {formatNumber(stats.engagement?.active_30d || 0)}
              </p>
              <span className="text-xs text-gray-400">active 30d ({active30Pct}%)</span>
            </div>
          </div>

          <div className="space-y-1 text-[11px] text-gray-400">
            <div className="flex items-center justify-between">
              <span>
                <strong className="text-teal-300">{formatNumber(stats.engagement?.active_7d || 0)}</strong>{' '}
                active 7d · Avg Lv{' '}
                <strong className="text-white">{stats.engagement?.avg_level ?? 0}</strong>
              </span>
              <button
                type="button"
                onClick={() => onQuickFilter('new_joins_7d')}
                className="text-indigo-300 hover:underline font-medium"
              >
                +{formatNumber(stats.engagement?.joined_7d || 0)} (7d)
              </button>
            </div>
            <div className="flex items-center justify-between">
              <span>{formatNumber(stats.engagement?.total_messages || 0)} tracked msgs</span>
              {(stats.engagement?.new_accounts_14d || 0) > 0 ? (
                <button
                  type="button"
                  onClick={() => onQuickFilter('new_accounts_14d')}
                  className="text-amber-300 hover:underline font-medium"
                >
                  {formatNumber(stats.engagement.new_accounts_14d)} new accts &lt;14d
                </button>
              ) : (
                <span>+{formatNumber(stats.engagement?.joined_30d || 0)} joined 30d</span>
              )}
            </div>
          </div>
        </div>

        {/* Card 4: Moderation & Staff Snapshot */}
        {stats.moderation ? (
          <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-col justify-between gap-3">
            <div>
              <div className="flex items-center justify-between text-xs font-medium text-gray-400">
                <span>Safety &amp; Staff</span>
                <ExclamationTriangleIcon className="h-4 w-4 text-amber-400" />
              </div>
              <div className="flex items-baseline gap-2 mt-1.5">
                <p className="text-2xl font-bold text-white tabular-nums">
                  {formatNumber(stats.moderation.members_with_active_warnings)}
                </p>
                <span className="text-xs text-gray-400">
                  warned ({formatNumber(stats.moderation.total_active_warnings)} open)
                </span>
              </div>
            </div>

            <div className="flex flex-wrap gap-1.5 text-[11px]">
              <button
                type="button"
                onClick={() => onQuickFilter('timed_out')}
                className="px-2 py-0.5 rounded-full bg-orange-900/50 text-orange-200 border border-orange-700/60 hover:bg-orange-900/80 transition"
              >
                {formatNumber(stats.moderation.timed_out)} timed out
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('noted')}
                className="px-2 py-0.5 rounded-full bg-indigo-900/50 text-indigo-200 border border-indigo-700/60 hover:bg-indigo-900/80 transition"
              >
                {formatNumber(stats.moderation.members_with_notes)} w/ notes
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('staff')}
                className="px-2 py-0.5 rounded-full bg-gray-900 text-gray-200 border border-gray-600 hover:bg-gray-700 transition"
              >
                {formatNumber(stats.staff?.total || 0)} staff
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('boosters')}
                className="px-2 py-0.5 rounded-full bg-pink-900/40 text-pink-200 border border-pink-700/60 hover:bg-pink-900/70 transition"
              >
                💎 {formatNumber(stats.onboarding?.boosters || 0)}
              </button>
            </div>
          </div>
        ) : (
          <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-col justify-between gap-3">
            <div>
              <div className="flex items-center justify-between text-xs font-medium text-gray-400">
                <span>Staff &amp; Boosters</span>
                <ShieldCheckIcon className="h-4 w-4 text-indigo-400" />
              </div>
              <div className="flex items-baseline gap-2 mt-1.5">
                <p className="text-2xl font-bold text-white tabular-nums">
                  {formatNumber(stats.staff?.total || 0)}
                </p>
                <span className="text-xs text-gray-400">staff members</span>
              </div>
            </div>
            <div className="flex flex-wrap gap-1.5 text-[11px]">
              <button
                type="button"
                onClick={() => onQuickFilter('staff')}
                className="px-2 py-0.5 rounded-full bg-indigo-900/50 text-indigo-200 border border-indigo-700/60 hover:bg-indigo-900/80 transition"
              >
                {stats.staff?.admins || 0} admin · {stats.staff?.moderators || 0} mod ·{' '}
                {stats.staff?.welcome_wagon || 0} WW
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('boosters')}
                className="px-2 py-0.5 rounded-full bg-pink-900/40 text-pink-200 border border-pink-700/60 hover:bg-pink-900/70 transition"
              >
                💎 {formatNumber(stats.onboarding?.boosters || 0)} boosters
              </button>
            </div>
          </div>
        )}
      </div>

      {/* Collapsible Charts & Role Distribution */}
      <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-hidden">
        <button
          type="button"
          onClick={toggleCharts}
          aria-expanded={chartsOpen}
          className="w-full px-4 py-3 flex items-center justify-between text-left hover:bg-gray-700/40 transition"
        >
          <div className="flex items-center gap-2">
            <ChartBarIcon className="h-4 w-4 text-indigo-400" />
            <span className="text-sm font-semibold text-white">
              Community Analytics &amp; Role Distribution
            </span>
            <span className="text-xs text-gray-400 hidden sm:inline">
              — joins trend, top roles (click to filter), tenure &amp; level breakdown
            </span>
          </div>
          {chartsOpen ? (
            <ChevronUpIcon className="h-4 w-4 text-gray-400" />
          ) : (
            <ChevronDownIcon className="h-4 w-4 text-gray-400" />
          )}
        </button>

        {chartsOpen && (
          <div className="p-4 pt-1 border-t border-gray-700/70 space-y-4">
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
              <JoinTimelineChart timeline={stats.join_timeline} />

              {/* Top Roles Clickable Breakdown */}
              <div className="rounded-xl bg-gray-900/70 border border-gray-700/80 p-4 space-y-2.5">
                <div className="flex items-center justify-between gap-2">
                  <div>
                    <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-300">
                      Top Server Roles
                    </h4>
                    <p className="text-[11px] text-gray-400 mt-0.5">
                      Click any role to filter the directory below
                    </p>
                  </div>
                  {activeRoleId && (
                    <button
                      type="button"
                      onClick={() => onSelectRole('')}
                      className="text-[11px] text-indigo-300 hover:underline"
                    >
                      Clear role filter
                    </button>
                  )}
                </div>

                {!stats.top_roles || stats.top_roles.length === 0 ? (
                  <p className="text-xs text-gray-500 py-4 text-center">
                    No assigned roles found yet.
                  </p>
                ) : (
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-4 gap-y-2 max-h-40 overflow-y-auto pr-1">
                    {stats.top_roles.map((role) => {
                      const hex = roleColorHex(role.color);
                      const isSelected = activeRoleId === role.id;
                      const widthPct = Math.max(
                        4,
                        Math.round((role.member_count / maxRoleCount) * 100)
                      );
                      return (
                        <button
                          key={role.id}
                          type="button"
                          onClick={() => onSelectRole(isSelected ? '' : role.id)}
                          className={`text-left rounded-lg px-2 py-1.5 transition border ${
                            isSelected
                              ? 'bg-indigo-600/20 border-indigo-500/60'
                              : 'bg-transparent border-transparent hover:bg-gray-800'
                          }`}
                        >
                          <div className="flex items-center justify-between gap-1.5 text-xs">
                            <span className="flex items-center gap-1.5 min-w-0">
                              <span
                                className="h-2 w-2 rounded-full shrink-0"
                                style={{ backgroundColor: hex }}
                              />
                              <span className="text-gray-200 truncate font-medium">
                                {role.name}
                              </span>
                            </span>
                            <span className="text-[11px] text-gray-400 tabular-nums shrink-0">
                              {formatNumber(role.member_count)} ({role.percentage}%)
                            </span>
                          </div>
                          <div className="h-1 w-full rounded-full bg-gray-800 mt-1 overflow-hidden">
                            <div
                              className="h-full rounded-full"
                              style={{ width: `${widthPct}%`, backgroundColor: hex }}
                            />
                          </div>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>

            <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
              <BucketBars
                title="Community Tenure"
                subtitle="How long current human members have been in the server"
                buckets={stats.tenure_buckets}
                barClass="bg-emerald-500/80"
              />
              <BucketBars
                title="XP & Level Distribution"
                subtitle={`Median Lv ${stats.engagement?.median_level ?? 1} · ${formatNumber(
                  stats.engagement?.silent_members || 0
                )} unranked/silent members`}
                buckets={stats.level_buckets}
                barClass="bg-indigo-500/80"
              />
            </div>
          </div>
        )}
      </div>
    </section>
  );
}

export default MemberStatsSection;
