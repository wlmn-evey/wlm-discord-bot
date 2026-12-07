import React, { useState } from 'react';
import { ChevronDownIcon } from '@heroicons/react/24/outline';
import { formatNumber, roleColorHex } from '../../utils/format';

function JoinTimelineChart({ timeline }) {
  if (!timeline || timeline.length === 0) return null;
  const maxVal = Math.max(1, ...timeline.map((b) => b.count));
  const total12m = timeline.reduce((acc, b) => acc + b.count, 0);

  return (
    <div className="p-5 flex flex-col justify-between gap-3">
      <div>
        <h4 className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
          Member Joins (Last 12 Months)
        </h4>
        <p className="text-xs text-ink-muted mt-0.5 tabular-nums">
          {formatNumber(total12m)} current members joined in the last year
        </p>
      </div>

      <div className="h-32 flex items-end gap-1.5 pt-4 border-b border-line pb-1">
        {timeline.map((bucket) => {
          const pct = bucket.count === 0 ? 4 : Math.max(8, Math.round((bucket.count / maxVal) * 100));
          return (
            <div
              key={bucket.key}
              className="flex-1 flex flex-col items-center justify-end h-full group min-w-0"
              title={`${bucket.label}: ${formatNumber(bucket.count)} joined`}
            >
              <span className="font-mono text-[11px] font-semibold text-accent-ink opacity-0 group-hover:opacity-100 transition-opacity mb-1 tabular-nums">
                {bucket.count}
              </span>
              <div className="w-full flex items-end justify-center h-20">
                <div
                  className={`w-full max-w-[26px] rounded-t-xs transition-colors ${
                    bucket.count > 0 ? 'bg-accent group-hover:bg-accent-hover' : 'bg-inset'
                  }`}
                  style={{ height: `${pct}%` }}
                />
              </div>
              <span className="font-mono text-[10px] text-ink-muted mt-1.5 truncate w-full text-center">
                {bucket.label.split(' ')[0]}
              </span>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function BucketBars({ title, subtitle, buckets, barFill = 'bg-accent' }) {
  const total = Math.max(
    1,
    (buckets || []).reduce((acc, b) => acc + b.count, 0)
  );
  const maxVal = Math.max(1, ...(buckets || []).map((b) => b.count));

  return (
    <div className="p-5 space-y-3">
      <div>
        <h4 className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
          {title}
        </h4>
        {subtitle && <p className="text-xs text-ink-muted mt-0.5">{subtitle}</p>}
      </div>
      <div className="space-y-2.5">
        {(buckets || []).map((b) => {
          const widthPct = b.count === 0 ? 0 : Math.max(4, Math.round((b.count / maxVal) * 100));
          const sharePct = Math.round((b.count / total) * 100);
          return (
            <div key={b.key} className="space-y-1">
              <div className="flex items-center justify-between text-xs">
                <span className="text-ink-secondary truncate">{b.label}</span>
                <span className="font-mono text-ink-muted tabular-nums shrink-0 ml-2">
                  <strong className="text-ink">{formatNumber(b.count)}</strong> ({sharePct}%)
                </span>
              </div>
              <div className="h-1.5 w-full rounded-full bg-inset overflow-hidden">
                <div className={`h-full rounded-full ${barFill}`} style={{ width: `${widthPct}%` }} />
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
      return saved === null ? false : saved === 'true';
    } catch {
      return false;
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
  const onlineAny =
    (stats.presence?.online || 0) + (stats.presence?.idle || 0) + (stats.presence?.dnd || 0);
  const onlinePct = stats.human_members > 0 ? Math.round((onlineAny / stats.human_members) * 100) : 0;

  const pronounTotal =
    (stats.onboarding?.pronoun_compliant || 0) + (stats.onboarding?.pronoun_missing || 0);
  const pronounPct =
    pronounTotal > 0
      ? Math.round(((stats.onboarding?.pronoun_compliant || 0) / pronounTotal) * 100)
      : 100;

  const active30Pct =
    stats.human_members > 0
      ? Math.round(((stats.engagement?.active_30d || 0) / stats.human_members) * 100)
      : 0;

  const maxRoleCount = Math.max(1, ...(stats.top_roles || []).map((r) => r.member_count));

  return (
    <section id="members-stats" aria-label="Community member statistics" className="divide-y divide-line">
      {/* Hairline 4-Zone Telemetry Strip (zero nested cards) */}
      <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 divide-y sm:divide-y-0 xl:divide-x divide-line">
        {/* Zone 1: Population & Live Presence */}
        <div className="p-5 sm:border-r xl:border-r-0 sm:border-b xl:border-b-0 border-line flex flex-col justify-between gap-3">
          <div>
            <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted block">
              Server Population
            </span>
            <div className="flex items-baseline gap-2 mt-1.5">
              <p className="font-display text-3xl font-extrabold text-ink tabular-nums leading-none">
                {formatNumber(stats.human_members)}
              </p>
              <span className="text-xs text-ink-muted">
                humans ·{' '}
                <button
                  type="button"
                  onClick={() => onQuickFilter('bots')}
                  className="text-accent-ink hover:underline font-medium"
                >
                  {formatNumber(stats.bot_count)} bots
                </button>
              </span>
            </div>
          </div>

          <div className="space-y-1.5">
            <div className="flex h-1.5 w-full rounded-full overflow-hidden bg-inset">
              <div
                className="bg-sage-fill"
                style={{ width: `${((stats.presence?.online || 0) / humanTotal) * 100}%` }}
                title={`Online: ${stats.presence?.online || 0}`}
              />
              <div
                className="bg-ochre-fill"
                style={{ width: `${((stats.presence?.idle || 0) / humanTotal) * 100}%` }}
                title={`Idle: ${stats.presence?.idle || 0}`}
              />
              <div
                className="bg-clay-fill"
                style={{ width: `${((stats.presence?.dnd || 0) / humanTotal) * 100}%` }}
                title={`Do Not Disturb: ${stats.presence?.dnd || 0}`}
              />
            </div>
            <div className="flex flex-wrap items-center justify-between gap-1 text-xs text-ink-muted">
              <button
                type="button"
                onClick={() => onQuickFilter(activeStatus === 'online' ? 'all' : 'online')}
                className="text-sage-ink hover:underline font-semibold tabular-nums"
              >
                {formatNumber(onlineAny)} online ({onlinePct}%)
              </button>
              <span className="font-mono text-[11px] tabular-nums">
                {stats.presence?.online || 0} on · {stats.presence?.idle || 0} idle ·{' '}
                {stats.presence?.dnd || 0} dnd
              </span>
            </div>
          </div>
        </div>

        {/* Zone 2: Onboarding & Pronouns */}
        <div className="p-5 sm:border-b xl:border-b-0 border-line flex flex-col justify-between gap-3">
          <div>
            <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted block">
              Onboarding &amp; Pronouns
            </span>
            <div className="flex items-baseline gap-2 mt-1.5">
              <p className="font-display text-3xl font-extrabold text-ink tabular-nums leading-none">
                {pronounPct}%
              </p>
              <span className="text-xs text-ink-muted">pronoun compliance</span>
            </div>
          </div>

          <div className="flex flex-wrap gap-1.5 text-xs">
            <button
              type="button"
              onClick={() => onQuickFilter('ready_to_graduate')}
              className="px-2 py-0.5 rounded-md bg-sage-bg text-sage-ink border border-sage-border hover:opacity-90 font-semibold tabular-nums"
            >
              {formatNumber(stats.onboarding?.ready_for_graduation || 0)} ready
            </button>
            <button
              type="button"
              onClick={() => onQuickFilter('waiting_room')}
              className="px-2 py-0.5 rounded-md bg-sky-bg text-sky-ink border border-sky-border hover:opacity-90 font-semibold tabular-nums"
            >
              {formatNumber(stats.onboarding?.waiting_room || 0)} waiting
            </button>
            {(stats.onboarding?.pronoun_missing || 0) > 0 && (
              <button
                type="button"
                onClick={() => onQuickFilter('pronoun_missing')}
                className="px-2 py-0.5 rounded-md bg-ochre-bg text-ochre-ink border border-ochre-border hover:opacity-90 font-semibold tabular-nums"
              >
                {formatNumber(stats.onboarding.pronoun_missing)} missing
              </button>
            )}
          </div>
        </div>

        {/* Zone 3: Engagement & Growth */}
        <div className="p-5 sm:border-r xl:border-r-0 border-line flex flex-col justify-between gap-3">
          <div>
            <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted block">
              Engagement &amp; Growth
            </span>
            <div className="flex items-baseline gap-2 mt-1.5">
              <p className="font-display text-3xl font-extrabold text-ink tabular-nums leading-none">
                {formatNumber(stats.engagement?.active_30d || 0)}
              </p>
              <span className="text-xs text-ink-muted">active 30d ({active30Pct}%)</span>
            </div>
          </div>

          <div className="space-y-1 text-xs text-ink-muted tabular-nums">
            <div className="flex items-center justify-between gap-2">
              <span>
                <strong className="font-mono text-accent-ink">
                  {formatNumber(stats.engagement?.active_7d || 0)}
                </strong>{' '}
                active 7d · Avg Lv{' '}
                <strong className="font-mono text-ink">{stats.engagement?.avg_level ?? 0}</strong>
              </span>
              <button
                type="button"
                onClick={() => onQuickFilter('new_joins_7d')}
                className="font-mono text-accent-ink hover:underline font-semibold"
              >
                +{formatNumber(stats.engagement?.joined_7d || 0)} (7d)
              </button>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span>{formatNumber(stats.engagement?.total_messages || 0)} tracked msgs</span>
              {(stats.engagement?.new_accounts_14d || 0) > 0 ? (
                <button
                  type="button"
                  onClick={() => onQuickFilter('new_accounts_14d')}
                  className="text-ochre-ink hover:underline font-semibold"
                >
                  {formatNumber(stats.engagement.new_accounts_14d)} new &lt;14d
                </button>
              ) : (
                <span>+{formatNumber(stats.engagement?.joined_30d || 0)} joined 30d</span>
              )}
            </div>
          </div>
        </div>

        {/* Zone 4: Moderation & Staff */}
        {stats.moderation ? (
          <div className="p-5 flex flex-col justify-between gap-3">
            <div>
              <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted block">
                Safety &amp; Staff
              </span>
              <div className="flex items-baseline gap-2 mt-1.5">
                <p className="font-display text-3xl font-extrabold text-ink tabular-nums leading-none">
                  {formatNumber(stats.moderation.members_with_active_warnings)}
                </p>
                <span className="text-xs text-ink-muted tabular-nums">
                  warned ({formatNumber(stats.moderation.total_active_warnings)} open)
                </span>
              </div>
            </div>

            <div className="flex flex-wrap gap-1.5 text-xs">
              <button
                type="button"
                onClick={() => onQuickFilter('timed_out')}
                className="px-2 py-0.5 rounded-md bg-clay-bg text-clay-ink border border-clay-border hover:opacity-90 font-semibold tabular-nums"
              >
                {formatNumber(stats.moderation.timed_out)} timed out
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('noted')}
                className="px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border hover:opacity-90 font-semibold tabular-nums"
              >
                {formatNumber(stats.moderation.members_with_notes)} noted
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('staff')}
                className="px-2 py-0.5 rounded-md bg-canvas text-ink-secondary border border-line hover:text-ink font-semibold tabular-nums"
              >
                {formatNumber(stats.staff?.total || 0)} staff
              </button>
            </div>
          </div>
        ) : (
          <div className="p-5 flex flex-col justify-between gap-3">
            <div>
              <span className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted block">
                Staff &amp; Boosters
              </span>
              <div className="flex items-baseline gap-2 mt-1.5">
                <p className="font-display text-3xl font-extrabold text-ink tabular-nums leading-none">
                  {formatNumber(stats.staff?.total || 0)}
                </p>
                <span className="text-xs text-ink-muted">staff members</span>
              </div>
            </div>
            <div className="flex flex-wrap gap-1.5 text-xs">
              <button
                type="button"
                onClick={() => onQuickFilter('staff')}
                className="px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border font-semibold tabular-nums"
              >
                {stats.staff?.admins || 0} admin · {stats.staff?.moderators || 0} mod ·{' '}
                {stats.staff?.welcome_wagon || 0} WW
              </button>
              <button
                type="button"
                onClick={() => onQuickFilter('boosters')}
                className="px-2 py-0.5 rounded-md bg-canvas text-ink-secondary border border-line font-semibold tabular-nums"
              >
                {formatNumber(stats.onboarding?.boosters || 0)} boosters
              </button>
            </div>
          </div>
        )}
      </div>

      {/* Collapsible Community Analytics & Role Distribution */}
      <div id="members-analytics">
        <button
          type="button"
          onClick={toggleCharts}
          aria-expanded={chartsOpen}
          className="w-full px-5 sm:px-6 py-3 bg-canvas/70 hover:bg-hover/60 flex items-center justify-between gap-3 text-left transition-colors"
        >
          <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
            <span className="font-display text-xs font-extrabold uppercase tracking-[0.08em] text-ink">
              Community Analytics &amp; Role Distribution
            </span>
            <span className="text-xs text-ink-muted hidden sm:inline">
              Joins trend, clickable top roles, tenure, and level breakdown
            </span>
          </div>
          <ChevronDownIcon
            className={`h-4 w-4 text-ink-muted shrink-0 transition-transform duration-200 ${
              chartsOpen ? 'rotate-180' : ''
            }`}
            aria-hidden="true"
          />
        </button>

        <div
          className="wlm-accordion"
          data-open={chartsOpen ? 'true' : 'false'}
          aria-hidden={!chartsOpen}
          inert={!chartsOpen}
        >
          <div>
            <div className="border-t border-line divide-y divide-line">
              <div className="grid grid-cols-1 lg:grid-cols-2 divide-y lg:divide-y-0 lg:divide-x divide-line">
                <JoinTimelineChart timeline={stats.join_timeline} />

                {/* Top Roles Clickable Breakdown */}
                <div className="p-5 space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <div>
                      <h4 className="font-mono text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                        Top Server Roles
                      </h4>
                      <p className="text-xs text-ink-muted mt-0.5">
                        Click any role to filter the member directory below
                      </p>
                    </div>
                    {activeRoleId && (
                      <button
                        type="button"
                        onClick={() => onSelectRole('')}
                        className="text-xs font-semibold text-accent-ink hover:underline"
                      >
                        Clear role
                      </button>
                    )}
                  </div>

                  {!stats.top_roles || stats.top_roles.length === 0 ? (
                    <p className="text-xs text-ink-muted py-4 text-center">
                      No assigned roles found yet.
                    </p>
                  ) : (
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-4 gap-y-1.5 max-h-40 overflow-y-auto pr-1">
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
                            className={`text-left rounded-lg px-2 py-1.5 transition-colors border ${
                              isSelected
                                ? 'bg-accent-soft border-accent-border'
                                : 'bg-transparent border-transparent hover:bg-hover/65'
                            }`}
                          >
                            <div className="flex items-center justify-between gap-1.5 text-xs">
                              <span className="flex items-center gap-1.5 min-w-0">
                                <span
                                  className="h-2 w-2 rounded-full shrink-0"
                                  style={{ backgroundColor: hex }}
                                />
                                <span className="text-ink truncate font-medium">{role.name}</span>
                              </span>
                              <span className="font-mono text-[11px] text-ink-muted tabular-nums shrink-0">
                                {formatNumber(role.member_count)} ({role.percentage}%)
                              </span>
                            </div>
                            <div className="h-1 w-full rounded-full bg-inset mt-1 overflow-hidden">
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

              <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line">
                <BucketBars
                  title="Community Tenure"
                  subtitle="How long current human members have been in the server"
                  buckets={stats.tenure_buckets}
                  barFill="bg-sage-fill"
                />
                <BucketBars
                  title="XP & Level Distribution"
                  subtitle={`Median Lv ${stats.engagement?.median_level ?? 1} · ${formatNumber(
                    stats.engagement?.silent_members || 0
                  )} unranked or silent members`}
                  buckets={stats.level_buckets}
                  barFill="bg-accent"
                />
              </div>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}

export default MemberStatsSection;
