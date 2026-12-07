import React, { useMemo, useState } from 'react';
import {
  ArrowsRightLeftIcon,
  BarsArrowUpIcon,
  CheckCircleIcon,
  ExclamationCircleIcon,
  ExclamationTriangleIcon,
  InformationCircleIcon,
  MagnifyingGlassIcon,
  WrenchScrewdriverIcon,
} from '@heroicons/react/24/outline';
import { roleColorHex } from './permissionDefs';

const SEVERITY_META = {
  error: {
    label: 'Conflict / Broken',
    short: 'Errors',
    badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
    rowTint: 'bg-clay-bg/25',
    Icon: ExclamationCircleIcon,
    iconClass: 'text-clay-ink',
  },
  warning: {
    label: 'Likely Unintended',
    short: 'Warnings',
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    rowTint: 'bg-ochre-bg/20',
    Icon: ExclamationTriangleIcon,
    iconClass: 'text-ochre-ink',
  },
  info: {
    label: 'Hygiene / Latent',
    short: 'Hygiene',
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
    rowTint: 'bg-card',
    Icon: InformationCircleIcon,
    iconClass: 'text-sky-ink',
  },
};

const CATEGORY_LABELS = {
  overwrite_clash: 'Allow vs Deny Clash',
  hierarchy: 'Role Hierarchy',
  waiting_room_leak: 'Waiting Room',
  sensitive_channel_exposure: 'Private Staff Channel',
  prerequisite_blocked: 'Missing Prerequisite',
  admin_bypass: 'Admin Bypass',
  category_drift: 'Category Sync Drift',
  redundant_overwrite: 'Redundant Allow',
};

const CATEGORY_FILTERS = [
  { id: 'all', label: 'All Categories' },
  { id: 'clashes', label: 'Allow vs Deny Clashes', cats: ['overwrite_clash'] },
  { id: 'hierarchy', label: 'Hierarchy & Bot Ceiling', cats: ['hierarchy'] },
  {
    id: 'privacy',
    label: 'Waiting Room & Staff Privacy',
    cats: ['waiting_room_leak', 'sensitive_channel_exposure', 'category_drift'],
  },
  {
    id: 'ineffective',
    label: 'Prerequisites & Admin Bypass',
    cats: ['prerequisite_blocked', 'admin_bypass'],
  },
  { id: 'hygiene', label: 'Redundant Allows', cats: ['redundant_overwrite'] },
];

export default function PermissionConflictChecker({
  conflicts = [],
  roles = [],
  actorCanEdit = false,
  onApplyFixAction,
  onInspectInCascade,
  onOpenPriorities,
}) {
  const [severityFilter, setSeverityFilter] = useState('all');
  const [categoryFilter, setCategoryFilter] = useState('all');
  const [search, setSearch] = useState('');

  const roleById = useMemo(() => new Map(roles.map((r) => [r.id, r])), [roles]);

  const counts = useMemo(() => {
    let error = 0;
    let warning = 0;
    let info = 0;
    for (const c of conflicts) {
      if (c.severity === 'error') error += 1;
      else if (c.severity === 'warning') warning += 1;
      else info += 1;
    }
    return { total: conflicts.length, error, warning, info };
  }, [conflicts]);

  const filteredConflicts = useMemo(() => {
    const q = search.trim().toLowerCase();
    const activeCatDef = CATEGORY_FILTERS.find((f) => f.id === categoryFilter);
    return conflicts.filter((c) => {
      if (severityFilter !== 'all' && c.severity !== severityFilter) return false;
      if (activeCatDef?.cats && !activeCatDef.cats.includes(c.category)) return false;
      if (q) {
        const roleNames = (c.role_ids || [])
          .map((id) => roleById.get(id)?.name || '')
          .join(' ');
        const haystack =
          `${c.title} ${c.summary} ${c.channel_name || ''} ${roleNames} ${(c.permission_names || []).join(' ')}`.toLowerCase();
        if (!haystack.includes(q)) return false;
      }
      return true;
    });
  }, [conflicts, severityFilter, categoryFilter, search, roleById]);

  const renderFixButton = (conflict, fix, idx) => {
    if (fix.action_kind === 'open_cascade') {
      return (
        <button
          key={idx}
          type="button"
          onClick={() =>
            onInspectInCascade?.({
              channelId: fix.channel_id || conflict.channel_id,
              roleIds: conflict.role_ids || [],
              permName: conflict.permission_names?.[0] || null,
            })
          }
          className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card border border-accent-border text-accent-ink hover:bg-accent-soft transition-colors"
        >
          <ArrowsRightLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
          {fix.label}
        </button>
      );
    }

    if (fix.action_kind === 'open_overwrite') {
      return (
        <button
          key={idx}
          type="button"
          onClick={() => onApplyFixAction?.(fix)}
          className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent transition-colors"
        >
          <WrenchScrewdriverIcon className="h-3.5 w-3.5" aria-hidden="true" />
          {actorCanEdit ? fix.label : `Inspect Overwrite (${fix.label})`}
        </button>
      );
    }

    if (fix.action_kind === 'open_priorities') {
      return (
        <button
          key={idx}
          type="button"
          onClick={() => onOpenPriorities?.()}
          className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent transition-colors"
        >
          <BarsArrowUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
          {fix.label}
        </button>
      );
    }

    return null;
  };

  return (
    <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
      {/* Audit Overview + Severity Filters */}
      <div className="bg-card px-4 sm:px-5 py-4 flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-0.5">
          <h2 className="font-display text-base font-bold text-ink">
            Automated Permission &amp; Role Conflict Audit
          </h2>
          <p className="text-xs text-ink-secondary">
            Scans live roles, channel overwrites, hierarchy positions, and real member role mixes
            for combinations that silently cancel each other out or expose restricted channels.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <button
            type="button"
            onClick={() => setSeverityFilter('all')}
            className={`wlm-pressable px-2.5 py-1 rounded-lg border font-semibold transition-colors ${
              severityFilter === 'all'
                ? 'bg-accent-soft border-accent-border text-accent-ink'
                : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
            }`}
          >
            All <span className="font-mono tabular-nums">({counts.total})</span>
          </button>
          <button
            type="button"
            onClick={() => setSeverityFilter('error')}
            className={`wlm-pressable px-2.5 py-1 rounded-lg border font-semibold transition-colors ${
              severityFilter === 'error'
                ? 'bg-clay-bg border-clay-border text-clay-ink'
                : 'bg-canvas border-line text-clay-ink hover:bg-clay-bg/60'
            }`}
          >
            Errors <span className="font-mono tabular-nums">({counts.error})</span>
          </button>
          <button
            type="button"
            onClick={() => setSeverityFilter('warning')}
            className={`wlm-pressable px-2.5 py-1 rounded-lg border font-semibold transition-colors ${
              severityFilter === 'warning'
                ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                : 'bg-canvas border-line text-ochre-ink hover:bg-ochre-bg/60'
            }`}
          >
            Warnings <span className="font-mono tabular-nums">({counts.warning})</span>
          </button>
          <button
            type="button"
            onClick={() => setSeverityFilter('info')}
            className={`wlm-pressable px-2.5 py-1 rounded-lg border font-semibold transition-colors ${
              severityFilter === 'info'
                ? 'bg-sky-bg border-sky-border text-sky-ink'
                : 'bg-canvas border-line text-sky-ink hover:bg-sky-bg/60'
            }`}
          >
            Hygiene <span className="font-mono tabular-nums">({counts.info})</span>
          </button>
        </div>
      </div>

      {/* Category Filter Strip + Search */}
      <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-1.5">
          {CATEGORY_FILTERS.map((cat) => (
            <button
              key={cat.id}
              type="button"
              onClick={() => setCategoryFilter(cat.id)}
              className={`wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold border transition-colors ${
                categoryFilter === cat.id
                  ? 'bg-accent-soft text-accent-ink border-accent-border'
                  : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
              }`}
            >
              {cat.label}
            </button>
          ))}
        </div>

        <div className="relative min-w-[210px] flex-1 max-w-xs">
          <MagnifyingGlassIcon
            className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
            aria-hidden="true"
          />
          <input
            type="text"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            aria-label="Filter conflicts by role, channel, or rule"
            placeholder="Filter by role, channel, rule..."
            className="w-full pl-9 pr-3 py-1.5 rounded-lg bg-card border border-line-strong text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
          />
        </div>
      </div>

      {/* Results List */}
      {counts.total === 0 ? (
        <div className="bg-sage-bg/50 p-10 text-center space-y-2">
          <CheckCircleIcon className="h-10 w-10 text-sage-ink mx-auto" aria-hidden="true" />
          <p className="font-display text-base font-bold text-sage-ink">
            No permission conflicts detected
          </p>
          <p className="text-xs text-ink-secondary max-w-lg mx-auto">
            All visible channels, role overwrites, onboarding gates, and role priorities look
            consistent. You can still test specific multi-role mixes in the{' '}
            <strong className="text-ink">Rules Cascade Visualizer</strong> tab.
          </p>
        </div>
      ) : filteredConflicts.length === 0 ? (
        <div className="bg-card p-8 text-center text-sm text-ink-muted">
          No findings match your current severity or category filter.
        </div>
      ) : (
        <div className="divide-y divide-line">
          {filteredConflicts.map((conflict) => {
            const sev = SEVERITY_META[conflict.severity] || SEVERITY_META.info;
            const SevIcon = sev.Icon;
            const involvedRoles = (conflict.role_ids || [])
              .map((id) => roleById.get(id))
              .filter(Boolean);

            return (
              <div
                key={conflict.id}
                className={`px-4 sm:px-5 py-4 space-y-3 transition-colors ${sev.rowTint}`}
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="flex items-start gap-2.5 min-w-0 flex-1">
                    <SevIcon
                      className={`h-5 w-5 shrink-0 mt-0.5 ${sev.iconClass}`}
                      aria-hidden="true"
                    />
                    <div className="space-y-1 min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h3 className="font-display text-sm font-bold text-ink">
                          {conflict.title}
                        </h3>
                        <span
                          className={`font-mono text-[10px] px-2 py-0.5 rounded-full border font-semibold ${sev.badgeClass}`}
                        >
                          {sev.label}
                        </span>
                        <span className="font-mono text-[10px] px-2 py-0.5 rounded-full bg-inset border border-line text-ink-secondary font-semibold">
                          {CATEGORY_LABELS[conflict.category] || conflict.category}
                        </span>
                        {conflict.affected_member_count != null &&
                          conflict.affected_member_count > 0 && (
                            <span className="font-mono tabular-nums text-[10px] px-2 py-0.5 rounded-full bg-canvas border border-line text-ink font-semibold">
                              {conflict.affected_member_count}{' '}
                              {conflict.affected_member_count === 1 ? 'member' : 'members'} affected
                            </span>
                          )}
                      </div>
                      <p className="text-xs text-ink-secondary leading-relaxed">
                        {conflict.summary}
                      </p>
                    </div>
                  </div>
                </div>

                {/* Context chips: Channel, Roles, Permissions */}
                <div className="flex flex-wrap items-center gap-1.5 pl-7 text-[11px]">
                  {conflict.channel_name && (
                    <span className="font-mono px-2 py-0.5 rounded-md bg-accent-soft border border-accent-border text-accent-ink font-semibold">
                      #{conflict.channel_name}
                    </span>
                  )}
                  {involvedRoles.map((role) => {
                    const hex = roleColorHex(role.color);
                    return (
                      <span
                        key={role.id}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-card border border-line text-ink font-medium"
                      >
                        <span
                          className="w-2 h-2 rounded-full border border-line-strong"
                          style={{ backgroundColor: hex || 'var(--ink-muted)' }}
                        />
                        {role.is_everyone ? '@everyone' : `@${role.name}`}
                      </span>
                    );
                  })}
                  {conflict.permission_names?.map((pname) => (
                    <span
                      key={pname}
                      className="font-mono px-2 py-0.5 rounded bg-inset border border-line text-ink-secondary"
                    >
                      {pname}
                    </span>
                  ))}
                </div>

                {/* Why Discord does this + Actionable Fixes */}
                <div className="pl-7 space-y-2.5">
                  <div className="rounded-lg bg-canvas border border-line px-3 py-2 text-[11px] text-ink-secondary">
                    <span className="font-semibold text-ink">Why this happens: </span>
                    {conflict.why_discord_does_this}
                  </div>

                  {conflict.fixes?.length > 0 && (
                    <div className="space-y-2">
                      <div className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                        How to Fix
                      </div>
                      <ul className="space-y-1 text-xs text-ink-secondary list-disc list-inside">
                        {conflict.fixes.map((fix, idx) => (
                          <li key={idx}>
                            <strong className="text-ink">{fix.label}:</strong> {fix.detail}
                          </li>
                        ))}
                      </ul>
                      <div className="flex flex-wrap items-center gap-2 pt-1">
                        {conflict.fixes.map((fix, idx) => renderFixButton(conflict, fix, idx))}
                      </div>
                    </div>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
