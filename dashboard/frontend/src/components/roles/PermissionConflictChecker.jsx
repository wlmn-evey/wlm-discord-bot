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
    badgeClass: 'bg-red-500/20 text-red-200 border-red-500/45',
    cardBorder: 'border-red-500/45 bg-red-950/15',
    Icon: ExclamationCircleIcon,
    iconClass: 'text-red-400',
  },
  warning: {
    label: 'Likely Unintended',
    short: 'Warnings',
    badgeClass: 'bg-amber-500/20 text-amber-200 border-amber-500/45',
    cardBorder: 'border-amber-500/40 bg-amber-950/10',
    Icon: ExclamationTriangleIcon,
    iconClass: 'text-amber-400',
  },
  info: {
    label: 'Hygiene / Latent',
    short: 'Hygiene',
    badgeClass: 'bg-sky-500/15 text-sky-200 border-sky-500/35',
    cardBorder: 'border-gray-700 bg-gray-900',
    Icon: InformationCircleIcon,
    iconClass: 'text-sky-400',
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
        const haystack = `${c.title} ${c.summary} ${c.channel_name || ''} ${roleNames} ${(c.permission_names || []).join(' ')}`.toLowerCase();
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
          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-gray-800 border border-indigo-500/45 text-indigo-200 hover:bg-indigo-600/25 hover:text-white transition"
        >
          <ArrowsRightLeftIcon className="h-3.5 w-3.5" />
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
          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white transition"
        >
          <WrenchScrewdriverIcon className="h-3.5 w-3.5" />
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
          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white transition"
        >
          <BarsArrowUpIcon className="h-3.5 w-3.5" />
          {fix.label}
        </button>
      );
    }

    return null;
  };

  return (
    <div className="space-y-4">
      {/* Audit Overview + Filters */}
      <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="space-y-0.5">
            <h2 className="text-sm font-semibold text-white">
              Automated Permission &amp; Role Conflict Audit
            </h2>
            <p className="text-xs text-gray-400">
              Scans live roles, channel overwrites, hierarchy positions, and real member role mixes
              for combinations that silently cancel each other out or expose restricted channels.
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-xs">
            <button
              type="button"
              onClick={() => setSeverityFilter('all')}
              className={`px-2.5 py-1 rounded-lg border font-semibold transition ${
                severityFilter === 'all'
                  ? 'bg-indigo-600/30 border-indigo-500/60 text-white'
                  : 'bg-gray-900 border-gray-700 text-gray-300 hover:text-white'
              }`}
            >
              All ({counts.total})
            </button>
            <button
              type="button"
              onClick={() => setSeverityFilter('error')}
              className={`px-2.5 py-1 rounded-lg border font-semibold transition ${
                severityFilter === 'error'
                  ? 'bg-red-600/30 border-red-500/70 text-red-100'
                  : 'bg-gray-900 border-gray-700 text-red-300 hover:border-red-500/50'
              }`}
            >
              Errors ({counts.error})
            </button>
            <button
              type="button"
              onClick={() => setSeverityFilter('warning')}
              className={`px-2.5 py-1 rounded-lg border font-semibold transition ${
                severityFilter === 'warning'
                  ? 'bg-amber-600/30 border-amber-500/70 text-amber-100'
                  : 'bg-gray-900 border-gray-700 text-amber-300 hover:border-amber-500/50'
              }`}
            >
              Warnings ({counts.warning})
            </button>
            <button
              type="button"
              onClick={() => setSeverityFilter('info')}
              className={`px-2.5 py-1 rounded-lg border font-semibold transition ${
                severityFilter === 'info'
                  ? 'bg-sky-600/30 border-sky-500/70 text-sky-100'
                  : 'bg-gray-900 border-gray-700 text-sky-300 hover:border-sky-500/50'
              }`}
            >
              Hygiene ({counts.info})
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-gray-700/70">
          <div className="flex flex-wrap items-center gap-1.5">
            {CATEGORY_FILTERS.map((cat) => (
              <button
                key={cat.id}
                type="button"
                onClick={() => setCategoryFilter(cat.id)}
                className={`px-2.5 py-1 rounded-lg text-xs font-medium border transition ${
                  categoryFilter === cat.id
                    ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                    : 'bg-gray-900 text-gray-400 border-gray-700 hover:text-white'
                }`}
              >
                {cat.label}
              </button>
            ))}
          </div>

          <div className="relative min-w-[210px] flex-1 max-w-xs">
            <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter by role, channel, rule..."
              className="w-full pl-9 pr-3 py-1.5 rounded-lg bg-gray-900 border border-gray-700 text-xs text-white placeholder-gray-500 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
        </div>
      </div>

      {/* Results List */}
      {counts.total === 0 ? (
        <div className="rounded-xl bg-emerald-950/30 border border-emerald-600/50 p-10 text-center space-y-2">
          <CheckCircleIcon className="h-10 w-10 text-emerald-400 mx-auto" />
          <p className="text-base font-semibold text-emerald-100">
            No permission conflicts detected
          </p>
          <p className="text-xs text-emerald-200/80 max-w-lg mx-auto">
            All visible channels, role overwrites, onboarding gates, and role priorities look
            consistent. You can still test specific multi-role mixes in the{' '}
            <strong>Rules Cascade Visualizer</strong> tab.
          </p>
        </div>
      ) : filteredConflicts.length === 0 ? (
        <div className="bg-gray-800/70 border border-gray-700 rounded-xl p-8 text-center text-sm text-gray-400">
          No findings match your current severity or category filter.
        </div>
      ) : (
        <div className="space-y-3">
          {filteredConflicts.map((conflict) => {
            const sev = SEVERITY_META[conflict.severity] || SEVERITY_META.info;
            const SevIcon = sev.Icon;
            const involvedRoles = (conflict.role_ids || [])
              .map((id) => roleById.get(id))
              .filter(Boolean);

            return (
              <div
                key={conflict.id}
                className={`rounded-xl border p-4 space-y-3 transition ${sev.cardBorder}`}
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="flex items-start gap-2.5 min-w-0 flex-1">
                    <SevIcon className={`h-5 w-5 shrink-0 mt-0.5 ${sev.iconClass}`} />
                    <div className="space-y-1 min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h3 className="text-sm font-semibold text-white">{conflict.title}</h3>
                        <span
                          className={`text-[10px] px-2 py-0.5 rounded-full border font-semibold ${sev.badgeClass}`}
                        >
                          {sev.label}
                        </span>
                        <span className="text-[10px] px-2 py-0.5 rounded-full bg-gray-800 border border-gray-700 text-gray-300 font-medium">
                          {CATEGORY_LABELS[conflict.category] || conflict.category}
                        </span>
                        {conflict.affected_member_count != null &&
                          conflict.affected_member_count > 0 && (
                            <span className="text-[10px] px-2 py-0.5 rounded-full bg-gray-900 border border-gray-700 text-gray-200 font-mono">
                              {conflict.affected_member_count}{' '}
                              {conflict.affected_member_count === 1 ? 'member' : 'members'} affected
                            </span>
                          )}
                      </div>
                      <p className="text-xs text-gray-200 leading-relaxed">{conflict.summary}</p>
                    </div>
                  </div>
                </div>

                {/* Context chips: Channel, Roles, Permissions */}
                <div className="flex flex-wrap items-center gap-1.5 pl-7 text-[11px]">
                  {conflict.channel_name && (
                    <span className="px-2 py-0.5 rounded-md bg-gray-900 border border-gray-700 text-indigo-200 font-medium">
                      #{conflict.channel_name}
                    </span>
                  )}
                  {involvedRoles.map((role) => {
                    const hex = roleColorHex(role.color);
                    return (
                      <span
                        key={role.id}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-gray-900 border border-gray-700 text-gray-200"
                      >
                        <span
                          className="w-2 h-2 rounded-full"
                          style={{ backgroundColor: hex || '#6b7280' }}
                        />
                        {role.is_everyone ? '@everyone' : `@${role.name}`}
                      </span>
                    );
                  })}
                  {conflict.permission_names?.map((pname) => (
                    <span
                      key={pname}
                      className="px-2 py-0.5 rounded bg-gray-800/90 border border-gray-700/80 text-gray-300"
                    >
                      {pname}
                    </span>
                  ))}
                </div>

                {/* Why Discord does this + Actionable Fixes */}
                <div className="pl-7 space-y-2.5">
                  <div className="rounded-lg bg-gray-950/70 border border-gray-800 px-3 py-2 text-[11px] text-gray-300">
                    <span className="font-semibold text-gray-200">Why this happens: </span>
                    {conflict.why_discord_does_this}
                  </div>

                  {conflict.fixes?.length > 0 && (
                    <div className="space-y-2">
                      <div className="text-[11px] font-semibold uppercase tracking-wider text-gray-400">
                        How to Fix
                      </div>
                      <ul className="space-y-1 text-xs text-gray-300 list-disc list-inside">
                        {conflict.fixes.map((fix, idx) => (
                          <li key={idx}>
                            <strong className="text-gray-100">{fix.label}:</strong> {fix.detail}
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
