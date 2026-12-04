import React, { useEffect, useMemo, useState } from 'react';
import {
  ArrowDownIcon,
  ArrowsRightLeftIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  ShieldExclamationIcon,
  SparklesIcon,
  WrenchScrewdriverIcon,
  XCircleIcon,
} from '@heroicons/react/24/outline';
import { ROLE_KIND_META, channelKindIcon, roleColorHex } from './permissionDefs';
import { evaluateChannelCascade, evaluateDesiredOutcome } from './permissionCascade';

const DESIRED_GOALS = [
  { id: 'none', label: 'Inspect only' },
  { id: 'hidden', label: 'Should be Hidden' },
  { id: 'read_only', label: 'Should be Read-Only' },
  { id: 'read_write', label: 'Should Chat / Speak' },
];

function StageBadge({ active, overridden, blocked, adminBypass }) {
  if (adminBypass) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-semibold bg-purple-500/20 text-purple-200 border border-purple-500/40">
        Admin
      </span>
    );
  }
  if (blocked) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-semibold bg-amber-500/20 text-amber-200 border border-amber-500/40 line-through">
        Blocked
      </span>
    );
  }
  if (overridden) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-semibold bg-red-500/20 text-red-200 border border-red-500/40">
        ⚡ Allow Won
      </span>
    );
  }
  if (active) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-semibold bg-emerald-500/15 text-emerald-200 border border-emerald-500/35">
        ✓ ON
      </span>
    );
  }
  return (
    <span className="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-medium bg-gray-900 text-gray-500 border border-gray-800">
      ✕ OFF
    </span>
  );
}

function RoleChip({ role, compact = false }) {
  const hex = roleColorHex(role.color);
  return (
    <span
      className={`inline-flex items-center gap-1 rounded-full bg-gray-900 border border-gray-700 text-gray-100 font-medium ${
        compact ? 'px-2 py-0.5 text-[11px]' : 'px-2.5 py-1 text-xs'
      }`}
    >
      <span
        className="w-2 h-2 rounded-full shrink-0 border border-white/15"
        style={{ backgroundColor: hex || '#6b7280' }}
      />
      <span className="truncate max-w-[140px]">
        {role.is_everyone ? '@everyone' : `@${role.name}`}
      </span>
    </span>
  );
}

export default function RulesCascadeVisualizer({
  roles,
  channels,
  roleCombos = [],
  botTopPosition,
  botTopRoleId = null,
  botCanManageRoles,
  initialChannelId = null,
  initialRoleIds = null,
  initialPermKey = null,
  onApplyFixAction,
  onOpenPriorities,
}) {
  const contentChannels = useMemo(
    () => channels.filter((c) => c.kind !== 'category'),
    [channels]
  );
  const selectableRoles = useMemo(
    () => roles.filter((r) => !r.is_everyone),
    [roles]
  );
  const roleById = useMemo(() => new Map(roles.map((r) => [r.id, r])), [roles]);

  const [selectedChannelId, setSelectedChannelId] = useState(
    () => initialChannelId || contentChannels[0]?.id || channels[0]?.id || ''
  );
  const [selectedRoleIds, setSelectedRoleIds] = useState(() => {
    if (initialRoleIds && initialRoleIds.length > 0) return initialRoleIds;
    if (roleCombos.length > 0) return roleCombos[0].role_ids;
    const defaultRole =
      selectableRoles.find((r) => r.role_kind === 'onboarding') || selectableRoles[0];
    return defaultRole ? [defaultRole.id] : [];
  });
  const [desiredGoal, setDesiredGoal] = useState('none');
  const [focusedPermKey, setFocusedPermKey] = useState(initialPermKey || 'VIEW_CHANNEL');

  // Respond when navigated here from Conflict Check ("Inspect in Cascade")
  useEffect(() => {
    if (initialChannelId && channels.some((c) => c.id === initialChannelId)) {
      setSelectedChannelId(initialChannelId);
    }
  }, [initialChannelId, channels]);

  useEffect(() => {
    if (initialRoleIds && initialRoleIds.length > 0) {
      setSelectedRoleIds(initialRoleIds.filter((id) => roleById.has(id) && !roleById.get(id)?.is_everyone));
    }
  }, [initialRoleIds, roleById]);

  useEffect(() => {
    if (initialPermKey) setFocusedPermKey(initialPermKey);
  }, [initialPermKey]);

  const activeChannel = useMemo(
    () =>
      channels.find((c) => c.id === selectedChannelId) ||
      contentChannels[0] ||
      channels[0] ||
      null,
    [channels, contentChannels, selectedChannelId]
  );

  const cascade = useMemo(() => {
    if (!activeChannel) return null;
    return evaluateChannelCascade({
      channel: activeChannel,
      roles,
      selectedRoleIds,
      botTopPosition,
      botTopRoleId,
      botCanManageRoles,
    });
  }, [activeChannel, roles, selectedRoleIds, botTopPosition, botTopRoleId, botCanManageRoles]);

  const goalResult = useMemo(
    () => evaluateDesiredOutcome(cascade, desiredGoal),
    [cascade, desiredGoal]
  );

  const focusedTrace = useMemo(() => {
    if (!cascade) return null;
    return (
      cascade.perPermTrace.find((t) => t.key === focusedPermKey) ||
      cascade.perPermTrace[0] ||
      null
    );
  }, [cascade, focusedPermKey]);

  const toggleRole = (roleId) => {
    setSelectedRoleIds((prev) =>
      prev.includes(roleId) ? prev.filter((id) => id !== roleId) : [...prev, roleId]
    );
  };

  // Group channels by category for clean dropdown
  const channelGroups = useMemo(() => {
    const groups = new Map();
    for (const ch of channels) {
      if (ch.kind === 'category') continue;
      const key = ch.parent_name || 'Top-Level Channels';
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(ch);
    }
    return Array.from(groups.entries());
  }, [channels]);

  if (!activeChannel || !cascade) {
    return (
      <div className="bg-gray-800/70 border border-gray-700 rounded-xl p-10 text-center text-sm text-gray-400">
        No visible channels available to simulate yet.
      </div>
    );
  }

  const levelBanner =
    cascade.summary.level === 'admin'
      ? {
          label: 'Administrator Bypass (Full Access)',
          cls: 'bg-purple-500/20 text-purple-100 border-purple-500/45',
        }
      : cascade.summary.level === 'read_write'
      ? {
          label: cascade.isVoiceLike
            ? '✓ Full Voice (View, Connect & Speak)'
            : '✓ Full Chat (View & Send Messages)',
          cls: 'bg-emerald-500/15 text-emerald-100 border-emerald-500/40',
        }
      : cascade.summary.level === 'read_only'
      ? {
          label: cascade.isVoiceLike
            ? cascade.summary.canConnect
              ? '🎧 Listen-Only (Can Connect, Cannot Speak)'
              : '👁 View-Only (Cannot Connect)'
            : '👁 Read-Only (Can View, Cannot Send Messages)',
          cls: 'bg-amber-500/15 text-amber-100 border-amber-500/40',
        }
      : {
          label: '✕ Hidden (No Access — View Channel is OFF)',
          cls: 'bg-red-500/15 text-red-200 border-red-500/40',
        };

  return (
    <div className="space-y-5">
      {/* Controls Card: Channel + Role Mix + Desired Goal */}
      <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="space-y-1">
            <h2 className="text-sm font-semibold text-white flex items-center gap-2">
              <ArrowsRightLeftIcon className="h-4 w-4 text-indigo-400" />
              Rules Cascade Simulator
            </h2>
            <p className="text-xs text-gray-400">
              Combine any roles below to trace how Discord evaluates base permissions,{' '}
              <code>@everyone</code> overwrites, role denies, role allows, and prerequisites step
              by step.
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <label className="text-xs text-gray-400 font-medium" htmlFor="cascade-channel-select">
              Channel:
            </label>
            <select
              id="cascade-channel-select"
              value={activeChannel.id}
              onChange={(e) => setSelectedChannelId(e.target.value)}
              className="rounded-lg bg-gray-900 border border-gray-700 text-sm text-white px-3 py-1.5 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent min-w-[210px]"
            >
              {channelGroups.map(([groupName, items]) => (
                <optgroup key={groupName} label={groupName}>
                  {items.map((ch) => (
                    <option key={ch.id} value={ch.id}>
                      {channelKindIcon(ch.kind)} {ch.name}
                    </option>
                  ))}
                </optgroup>
              ))}
            </select>
          </div>
        </div>

        {/* Real Server Member Mix Presets */}
        {roleCombos.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 pt-2 border-t border-gray-700/70">
            <span className="text-[11px] font-semibold uppercase tracking-wider text-gray-400">
              Real Member Mixes:
            </span>
            {roleCombos.slice(0, 6).map((combo, idx) => {
              const names = combo.role_ids
                .map((id) => roleById.get(id)?.name)
                .filter(Boolean);
              if (names.length < 2) return null;
              const isSelected =
                combo.role_ids.length === selectedRoleIds.length &&
                combo.role_ids.every((id) => selectedRoleIds.includes(id));
              return (
                <button
                  key={`${combo.role_ids.join('-')}-${idx}`}
                  type="button"
                  onClick={() => setSelectedRoleIds(combo.role_ids)}
                  className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs border transition ${
                    isSelected
                      ? 'bg-indigo-600/30 border-indigo-400/60 text-indigo-100'
                      : 'bg-gray-900/90 border-gray-700 text-gray-300 hover:border-gray-500 hover:text-white'
                  }`}
                >
                  <span className="truncate max-w-[200px]">{names.join(' + ')}</span>
                  <span className="text-[10px] text-gray-400 font-mono">({combo.member_count})</span>
                </button>
              );
            })}
          </div>
        )}

        {/* Role Mix Multi-Selector */}
        <div className="space-y-2 pt-2 border-t border-gray-700/70">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-semibold text-gray-300">
              Simulated Member&apos;s Roles{' '}
              <span className="text-gray-400 font-normal">
                (@everyone is always included · {selectedRoleIds.length} additional selected)
              </span>
            </span>
            {selectedRoleIds.length > 0 && (
              <button
                type="button"
                onClick={() => setSelectedRoleIds([])}
                className="text-xs text-indigo-300 hover:text-indigo-200 underline"
              >
                Clear roles (@everyone only)
              </button>
            )}
          </div>
          <div className="flex flex-wrap gap-1.5 max-h-36 overflow-y-auto pr-1">
            {selectableRoles.map((role) => {
              const active = selectedRoleIds.includes(role.id);
              const hex = roleColorHex(role.color);
              const hasOw = activeChannel.access?.[role.id]?.has_explicit_overwrite;
              return (
                <button
                  key={role.id}
                  type="button"
                  onClick={() => toggleRole(role.id)}
                  aria-pressed={active}
                  title={`Position #${role.position} · ${role.member_count} members${
                    hasOw ? ' · Has explicit overwrite in this channel' : ''
                  }`}
                  className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium border transition ${
                    active
                      ? 'bg-indigo-600/30 border-indigo-400 text-white shadow-sm'
                      : 'bg-gray-900/80 border-gray-700/80 text-gray-300 hover:border-gray-500 hover:text-white'
                  }`}
                >
                  <span
                    className="w-2.5 h-2.5 rounded-full shrink-0 border border-white/20"
                    style={{ backgroundColor: hex || '#6b7280' }}
                  />
                  <span className="truncate max-w-[150px]">@{role.name}</span>
                  {hasOw && (
                    <span
                      className="w-1.5 h-1.5 rounded-full bg-indigo-400 shrink-0"
                      title="Has explicit overwrite on this channel"
                    />
                  )}
                </button>
              );
            })}
          </div>
        </div>

        {/* Desired Outcome Verifier */}
        <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-gray-700/70">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-xs text-gray-400 mr-1">Verify against desired result:</span>
            {DESIRED_GOALS.map((g) => (
              <button
                key={g.id}
                type="button"
                onClick={() => setDesiredGoal(g.id)}
                className={`px-2.5 py-1 rounded-lg text-xs font-medium border transition ${
                  desiredGoal === g.id
                    ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/60'
                    : 'bg-gray-900 text-gray-400 border-gray-700 hover:text-white'
                }`}
              >
                {g.label}
              </button>
            ))}
          </div>
          <div className={`px-3 py-1 rounded-lg border text-xs font-semibold ${levelBanner.cls}`}>
            Result: {levelBanner.label}
          </div>
        </div>
      </div>

      {/* Goal Verification Verdict Banner */}
      {goalResult && (
        <div
          className={`rounded-xl border p-4 space-y-2.5 ${
            goalResult.matches
              ? 'bg-emerald-950/35 border-emerald-600/50 text-emerald-100'
              : 'bg-red-950/45 border-red-600/60 text-red-100'
          }`}
        >
          <div className="flex items-start gap-2.5">
            {goalResult.matches ? (
              <CheckCircleIcon className="h-5 w-5 text-emerald-400 shrink-0 mt-0.5" />
            ) : (
              <XCircleIcon className="h-5 w-5 text-red-400 shrink-0 mt-0.5" />
            )}
            <div className="space-y-1 flex-1 min-w-0">
              <p className="text-sm font-semibold">{goalResult.headline}</p>
              <p className="text-xs opacity-90">{goalResult.diagnosis}</p>
            </div>
          </div>
          {goalResult.fixes.length > 0 && (
            <div className="flex flex-wrap gap-2 pl-7">
              {goalResult.fixes.map((fix, idx) => (
                <button
                  key={`${fix.label}-${idx}`}
                  type="button"
                  disabled={fix.action_kind === 'discord_manual'}
                  onClick={() => onApplyFixAction?.(fix)}
                  title={fix.detail}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-gray-900/90 border border-red-400/50 text-white hover:bg-gray-800 disabled:opacity-60 disabled:cursor-default"
                >
                  <WrenchScrewdriverIcon className="h-3.5 w-3.5 text-amber-300" />
                  {fix.label}
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Mix-Specific Conflict Alerts */}
      {cascade.mixIssues.length > 0 && (
        <div className="space-y-2.5">
          {cascade.mixIssues.map((issue) => (
            <div
              key={issue.id}
              className={`rounded-xl border p-3.5 flex flex-wrap items-start justify-between gap-3 ${
                issue.severity === 'error'
                  ? 'bg-red-950/35 border-red-600/50 text-red-100'
                  : 'bg-amber-950/35 border-amber-600/50 text-amber-100'
              }`}
            >
              <div className="flex items-start gap-2.5 flex-1 min-w-[240px]">
                <ExclamationTriangleIcon
                  className={`h-5 w-5 shrink-0 mt-0.5 ${
                    issue.severity === 'error' ? 'text-red-400' : 'text-amber-400'
                  }`}
                />
                <div className="space-y-1">
                  <p className="text-xs font-semibold">{issue.title}</p>
                  <p className="text-xs opacity-85">{issue.summary}</p>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2 shrink-0">
                {issue.permKey && (
                  <button
                    type="button"
                    onClick={() => setFocusedPermKey(issue.permKey)}
                    className="px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-900/80 border border-gray-600 text-gray-200 hover:text-white"
                  >
                    Highlight in Cascade
                  </button>
                )}
                {issue.fixes?.map((fix, idx) =>
                  fix.action_kind !== 'discord_manual' ? (
                    <button
                      key={idx}
                      type="button"
                      onClick={() => onApplyFixAction?.(fix)}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white"
                    >
                      <WrenchScrewdriverIcon className="h-3.5 w-3.5" />
                      {fix.label}
                    </button>
                  ) : null
                )}
              </div>
            </div>
          ))}
        </div>
      )}

      {/* Main Split: 5-Stage Visual Cascade Pipeline + Hierarchy & Single-Permission Spotlight */}
      <div className="grid grid-cols-1 xl:grid-cols-12 gap-5 items-start">
        {/* Left 7 cols: 5-Stage Vertical Cascade Flow */}
        <div className="xl:col-span-7 space-y-2">
          <div className="flex items-center justify-between px-1">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400">
              Discord Channel Permission Evaluation Order (Top → Bottom)
            </h3>
            {focusedTrace && (
              <span className="text-xs text-indigo-300 font-medium">
                Tracing: <strong>{focusedTrace.label}</strong>
              </span>
            )}
          </div>

          {/* Stage 1: Base Server Permissions */}
          <div className="rounded-xl bg-gray-900 border border-gray-700 p-4 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="w-6 h-6 rounded-full bg-indigo-600/30 border border-indigo-500/50 text-indigo-200 text-xs font-bold flex items-center justify-center">
                  1
                </span>
                <div>
                  <div className="text-sm font-semibold text-white">
                    Base Server Permissions (Union / OR)
                  </div>
                  <div className="text-[11px] text-gray-400">
                    Combines <code>@everyone</code> + all {cascade.selectedRoles.length} selected{' '}
                    {cascade.selectedRoles.length === 1 ? 'role' : 'roles'}. Role order does not
                    matter here.
                  </div>
                </div>
              </div>
              {focusedTrace && (
                <StageBadge active={focusedTrace.baseOn} adminBypass={cascade.adminBypass} />
              )}
            </div>

            {cascade.adminBypass ? (
              <div className="rounded-lg bg-purple-950/60 border border-purple-500/50 p-3 text-xs text-purple-100 flex items-start gap-2">
                <ShieldExclamationIcon className="h-4 w-4 text-purple-300 shrink-0 mt-0.5" />
                <div>
                  <strong>Administrator Short-Circuit:</strong>{' '}
                  {cascade.adminRoles.map((r) => `@${r.name}`).join(', ')} grants server-wide{' '}
                  <strong>Administrator</strong>. Discord skips Stages 2–5 completely and allows
                  everything.
                </div>
              </div>
            ) : (
              focusedTrace && (
                <div className="text-xs text-gray-300 bg-gray-950/70 rounded-lg px-3 py-2 border border-gray-800 flex flex-wrap items-center gap-1.5">
                  <span className="text-gray-400">{focusedTrace.label} granted by:</span>
                  {focusedTrace.baseSources.length > 0 ? (
                    focusedTrace.baseSources.map((r) => <RoleChip key={r.id} role={r} compact />)
                  ) : (
                    <span className="text-gray-500 italic">No role grants this globally</span>
                  )}
                </div>
              )
            )}
          </div>

          <div className="flex justify-center">
            <ArrowDownIcon className="h-4 w-4 text-gray-500" />
          </div>

          {/* Stage 2: @everyone Channel Overwrite */}
          <div
            className={`rounded-xl bg-gray-900 border p-4 space-y-2.5 ${
              cascade.adminBypass
                ? 'border-gray-800 opacity-55'
                : 'border-gray-700'
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="w-6 h-6 rounded-full bg-indigo-600/30 border border-indigo-500/50 text-indigo-200 text-xs font-bold flex items-center justify-center">
                  2
                </span>
                <div>
                  <div className="text-sm font-semibold text-white">
                    <code>@everyone</code> Overwrite on #{activeChannel.name}
                  </div>
                  <div className="text-[11px] text-gray-400">
                    Applies <code>@everyone</code> channel Denies first, then Allows.
                    {activeChannel.synced_with_parent === false && (
                      <span className="text-amber-300 ml-1">
                        · Custom (unsynced from 📁 {activeChannel.parent_name}; category rules are
                        NOT inherited at runtime)
                      </span>
                    )}
                  </div>
                </div>
              </div>
              {focusedTrace && (
                <StageBadge active={focusedTrace.afterEvOn} adminBypass={cascade.adminBypass} />
              )}
            </div>

            {!cascade.stages.everyoneOverwrite.hasOverwrite ? (
              <div className="text-xs text-gray-500 italic bg-gray-950/50 rounded-lg px-3 py-2 border border-gray-800">
                No explicit @everyone overwrite on this channel — base permissions pass straight
                through.
              </div>
            ) : (
              <div className="flex flex-wrap gap-1.5 bg-gray-950/70 rounded-lg px-3 py-2 border border-gray-800 text-xs">
                {cascade.perPermTrace
                  .filter((t) => t.evDeny)
                  .map((t) => (
                    <span
                      key={`ev-d-${t.key}`}
                      className="px-2 py-0.5 rounded bg-red-500/15 text-red-200 border border-red-500/35"
                    >
                      ✕ Deny {t.label}
                    </span>
                  ))}
                {cascade.perPermTrace
                  .filter((t) => t.evAllow)
                  .map((t) => (
                    <span
                      key={`ev-a-${t.key}`}
                      className="px-2 py-0.5 rounded bg-emerald-500/15 text-emerald-200 border border-emerald-500/35"
                    >
                      ✓ Allow {t.label}
                    </span>
                  ))}
              </div>
            )}
          </div>

          <div className="flex justify-center">
            <ArrowDownIcon className="h-4 w-4 text-gray-500" />
          </div>

          {/* Stage 3: Combined Role Denies */}
          <div
            className={`rounded-xl bg-gray-900 border p-4 space-y-2.5 ${
              cascade.adminBypass ? 'border-gray-800 opacity-55' : 'border-gray-700'
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="w-6 h-6 rounded-full bg-red-600/30 border border-red-500/50 text-red-200 text-xs font-bold flex items-center justify-center">
                  3
                </span>
                <div>
                  <div className="text-sm font-semibold text-white">
                    Combined Role Channel Denies (All Selected Roles)
                  </div>
                  <div className="text-[11px] text-gray-400">
                    Discord pools every explicit Deny across all selected roles and applies them
                    BEFORE any role Allows.
                  </div>
                </div>
              </div>
              {focusedTrace && (
                <StageBadge active={focusedTrace.afterDenyOn} adminBypass={cascade.adminBypass} />
              )}
            </div>

            {cascade.stages.roleDenies.deniedItems.length === 0 ? (
              <div className="text-xs text-gray-500 italic bg-gray-950/50 rounded-lg px-3 py-2 border border-gray-800">
                None of the selected roles explicitly Deny permissions in #{activeChannel.name}.
              </div>
            ) : (
              <div className="space-y-1.5 bg-gray-950/70 rounded-lg px-3 py-2 border border-gray-800 text-xs">
                {cascade.stages.roleDenies.deniedItems.map((item) => (
                  <div
                    key={`rd-${item.key}`}
                    className="flex flex-wrap items-center justify-between gap-2"
                  >
                    <span className="text-red-200 font-medium">✕ Deny {item.label}</span>
                    <div className="flex flex-wrap gap-1">
                      {item.denyRoles.map((r) => (
                        <RoleChip key={r.id} role={r} compact />
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="flex justify-center">
            <ArrowDownIcon className="h-4 w-4 text-gray-500" />
          </div>

          {/* Stage 4: Combined Role Allows (Beats Stage 3!) */}
          <div
            className={`rounded-xl bg-gray-900 border p-4 space-y-2.5 ${
              cascade.adminBypass
                ? 'border-gray-800 opacity-55'
                : cascade.stages.roleAllows.overriddenCount > 0
                ? 'border-red-500/60 bg-red-950/15'
                : 'border-gray-700'
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="w-6 h-6 rounded-full bg-emerald-600/30 border border-emerald-500/50 text-emerald-200 text-xs font-bold flex items-center justify-center">
                  4
                </span>
                <div>
                  <div className="text-sm font-semibold text-white">
                    Combined Role Channel Allows{' '}
                    <span className="text-xs font-normal text-amber-300">(Wins over Stage 3!)</span>
                  </div>
                  <div className="text-[11px] text-gray-400">
                    Applied AFTER Stage 3 — any explicit Allow on a peer role overrides any Deny on
                    another role, regardless of role hierarchy position.
                  </div>
                </div>
              </div>
              {focusedTrace && (
                <StageBadge
                  active={focusedTrace.afterAllowOn}
                  overridden={focusedTrace.overriddenDeny}
                  adminBypass={cascade.adminBypass}
                />
              )}
            </div>

            {cascade.stages.roleAllows.allowedItems.length === 0 ? (
              <div className="text-xs text-gray-500 italic bg-gray-950/50 rounded-lg px-3 py-2 border border-gray-800">
                None of the selected roles explicitly Allow permissions in #{activeChannel.name}.
              </div>
            ) : (
              <div className="space-y-1.5 bg-gray-950/70 rounded-lg px-3 py-2 border border-gray-800 text-xs">
                {cascade.stages.roleAllows.allowedItems.map((item) => (
                  <div
                    key={`ra-${item.key}`}
                    className={`flex flex-wrap items-center justify-between gap-2 rounded px-1.5 py-1 ${
                      item.overriddenDeny ? 'bg-red-500/15 border border-red-500/35' : ''
                    }`}
                  >
                    <div className="flex items-center gap-2">
                      <span className="text-emerald-200 font-medium">✓ Allow {item.label}</span>
                      {item.overriddenDeny && (
                        <span className="text-[10px] font-bold px-1.5 py-0.5 rounded bg-red-600/40 text-red-100">
                          Overrides Deny from {item.denyRoles.map((r) => `@${r.name}`).join(', ')}!
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap gap-1">
                      {item.allowRoles.map((r) => (
                        <RoleChip key={r.id} role={r} compact />
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="flex justify-center">
            <ArrowDownIcon className="h-4 w-4 text-gray-500" />
          </div>

          {/* Stage 5: Prerequisites & Final Result */}
          <div className="rounded-xl bg-gray-900 border border-indigo-500/45 p-4 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="w-6 h-6 rounded-full bg-indigo-500/40 border border-indigo-400 text-white text-xs font-bold flex items-center justify-center">
                  5
                </span>
                <div>
                  <div className="text-sm font-semibold text-white">
                    Implicit Prerequisites &amp; Final Effective Access
                  </div>
                  <div className="text-[11px] text-gray-400">
                    Missing <strong>View Channel</strong> blocks all channel actions; missing{' '}
                    <strong>{cascade.isVoiceLike ? 'Connect' : 'Send Messages'}</strong> blocks
                    dependent actions.
                  </div>
                </div>
              </div>
              {focusedTrace && (
                <StageBadge
                  active={focusedTrace.finalGranted}
                  blocked={Boolean(focusedTrace.prereqBlock)}
                  adminBypass={cascade.adminBypass}
                />
              )}
            </div>

            {cascade.stages.prerequisites.blockedItems.length > 0 && (
              <div className="rounded-lg bg-amber-950/40 border border-amber-600/40 px-3 py-2 text-xs text-amber-200 space-y-1">
                <div className="font-semibold">Nullified by missing prerequisites:</div>
                <div className="flex flex-wrap gap-1.5">
                  {cascade.stages.prerequisites.blockedItems.map((item) => (
                    <span
                      key={`blk-${item.key}`}
                      className="px-2 py-0.5 rounded bg-amber-500/15 border border-amber-500/35"
                    >
                      {item.label} ({item.prereqBlock.reason})
                    </span>
                  ))}
                </div>
              </div>
            )}

            {cascade.stages.prerequisites.memberOverwriteCount > 0 && (
              <div className="text-[11px] text-indigo-200/90 bg-indigo-950/40 border border-indigo-500/35 rounded-lg px-3 py-2">
                Note: #{activeChannel.name} also has{' '}
                <strong>{cascade.stages.prerequisites.memberOverwriteCount}</strong> per-member{' '}
                {cascade.stages.prerequisites.memberOverwriteCount === 1
                  ? 'overwrite'
                  : 'overwrites'}
                , which Discord evaluates after Stage 4 for those specific individuals.
              </div>
            )}

            {focusedTrace && (
              <div className="text-xs text-gray-200 bg-gray-950/70 rounded-lg px-3 py-2 border border-gray-800">
                <span className="text-gray-400">Deciding rule for {focusedTrace.label}:</span>{' '}
                <strong className="text-white">{focusedTrace.decidingFactor}</strong>
              </div>
            )}
          </div>
        </div>

        {/* Right 5 cols: Permission Trace Table + Role Hierarchy/Color Cascade */}
        <div className="xl:col-span-5 space-y-5">
          {/* Per-Permission Stage Matrix */}
          <div className="bg-gray-900 border border-gray-700 rounded-xl overflow-hidden">
            <div className="px-4 py-3 bg-gray-800/90 border-b border-gray-700 flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-300">
                Permission-by-Permission Trace
              </h3>
              <span className="text-[11px] text-gray-400">Click a row to spotlight</span>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full text-left border-collapse text-xs">
                <thead>
                  <tr className="bg-gray-800/60 border-b border-gray-800 text-[10px] uppercase tracking-wider text-gray-400">
                    <th className="px-3 py-2">Permission</th>
                    <th className="px-2 py-2 text-center" title="Stage 1: Base server permissions">
                      1.Base
                    </th>
                    <th className="px-2 py-2 text-center" title="Stage 2: @everyone overwrite">
                      2.@ev
                    </th>
                    <th className="px-2 py-2 text-center" title="Stage 3: Role denies">
                      3.Deny
                    </th>
                    <th className="px-2 py-2 text-center" title="Stage 4: Role allows">
                      4.Allow
                    </th>
                    <th className="px-2 py-2 text-center" title="Stage 5: Final effective">
                      Final
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-gray-800/80">
                  {cascade.perPermTrace.map((t) => {
                    const isFocused = focusedTrace?.key === t.key;
                    return (
                      <tr
                        key={t.key}
                        tabIndex={0}
                        onClick={() => setFocusedPermKey(t.key)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' || e.key === ' ') {
                            e.preventDefault();
                            setFocusedPermKey(t.key);
                          }
                        }}
                        className={`cursor-pointer transition focus:outline-none focus:ring-2 focus:ring-inset focus:ring-indigo-400 ${
                          isFocused
                            ? 'bg-indigo-600/20'
                            : t.overriddenDeny
                            ? 'bg-red-950/25 hover:bg-red-950/35'
                            : 'hover:bg-gray-800/50'
                        }`}
                      >
                        <td className="px-3 py-2 font-medium text-gray-100">
                          <div className="flex items-center gap-1.5">
                            <span>{t.label}</span>
                            {t.overriddenDeny && (
                              <span
                                title="Role Allow overrode Role Deny!"
                                className="text-[10px] text-red-300 font-bold"
                              >
                                ⚡
                              </span>
                            )}
                            {t.prereqBlock && (
                              <span
                                title={t.prereqBlock.reason}
                                className="text-[10px] text-amber-300 font-bold"
                              >
                                ⚠
                              </span>
                            )}
                          </div>
                        </td>
                        <td className="px-2 py-2 text-center">
                          <span className={t.baseOn ? 'text-emerald-400' : 'text-gray-600'}>
                            {t.baseOn ? '✓' : '·'}
                          </span>
                        </td>
                        <td className="px-2 py-2 text-center">
                          {t.evAllow ? (
                            <span className="text-emerald-400 font-bold">+✓</span>
                          ) : t.evDeny ? (
                            <span className="text-red-400 font-bold">-✕</span>
                          ) : (
                            <span className="text-gray-600">/</span>
                          )}
                        </td>
                        <td className="px-2 py-2 text-center">
                          {t.denyRoles.length > 0 ? (
                            <span className="text-red-400 font-bold">-✕</span>
                          ) : (
                            <span className="text-gray-600">/</span>
                          )}
                        </td>
                        <td className="px-2 py-2 text-center">
                          {t.allowRoles.length > 0 ? (
                            <span
                              className={
                                t.overriddenDeny
                                  ? 'text-amber-300 font-bold'
                                  : 'text-emerald-400 font-bold'
                              }
                            >
                              +✓
                            </span>
                          ) : (
                            <span className="text-gray-600">/</span>
                          )}
                        </td>
                        <td className="px-2 py-2 text-center">
                          <StageBadge
                            active={t.finalGranted}
                            blocked={Boolean(t.prereqBlock)}
                            adminBypass={cascade.adminBypass}
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>

          {/* Parallel Card: Role Position / Color / Moderation Hierarchy Cascade */}
          <div className="bg-gray-900 border border-gray-700 rounded-xl p-4 space-y-3">
            <div className="flex items-start justify-between gap-2">
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-300 flex items-center gap-1.5">
                  <SparklesIcon className="h-4 w-4 text-amber-400" />
                  Hierarchy, Color &amp; Moderation Cascade
                </h3>
                <p className="text-[11px] text-gray-400 mt-0.5">
                  Role order controls <strong>username color, hoisting, &amp; moderation</strong> —
                  it does <em>not</em> change channel permission priority.
                </p>
              </div>
              {onOpenPriorities && (
                <button
                  type="button"
                  onClick={onOpenPriorities}
                  className="text-[11px] px-2 py-1 rounded-lg bg-gray-800 border border-gray-700 text-indigo-300 hover:text-white shrink-0"
                >
                  Edit Order
                </button>
              )}
            </div>

            {cascade.hierarchyCascade.orderedRoles.length === 0 ? (
              <div className="text-xs text-gray-500 italic">
                Select one or more roles above to see which role wins color, hoisting, and
                moderation rank.
              </div>
            ) : (
              <div className="space-y-2.5">
                {/* Ordered stack */}
                <div className="space-y-1">
                  {cascade.hierarchyCascade.orderedRoles.map((role, idx) => {
                    const hex = roleColorHex(role.color);
                    const isColorWinner = cascade.hierarchyCascade.colorWinner?.id === role.id;
                    const isShadowed = cascade.hierarchyCascade.shadowedColoredRoles.some(
                      (r) => r.id === role.id
                    );
                    const isHoistWinner = cascade.hierarchyCascade.hoistWinner?.id === role.id;
                    const isBotBlocked = cascade.hierarchyCascade.unmanageableRoles.some(
                      (r) => r.id === role.id
                    );
                    const kindMeta = ROLE_KIND_META[role.role_kind] || ROLE_KIND_META.cosmetic;
                    return (
                      <div
                        key={role.id}
                        className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 rounded-lg bg-gray-950/70 border border-gray-800 text-xs"
                      >
                        <div className="flex items-center gap-2 min-w-0">
                          <span className="font-mono text-[10px] text-gray-500 w-9 shrink-0">
                            pos {role.position}
                          </span>
                          <span
                            className="w-3 h-3 rounded-full shrink-0 border border-white/20"
                            style={{ backgroundColor: hex || 'transparent' }}
                          />
                          <span
                            className="font-semibold truncate"
                            style={{ color: hex || '#e5e7eb' }}
                          >
                            @{role.name}
                          </span>
                          <span
                            className={`text-[9px] px-1.5 py-0.2 rounded border ${kindMeta.badgeClass}`}
                          >
                            {kindMeta.label}
                          </span>
                        </div>
                        <div className="flex flex-wrap items-center gap-1">
                          {idx === 0 && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-indigo-500/20 text-indigo-200 border border-indigo-500/40">
                              Top Rank
                            </span>
                          )}
                          {isColorWinner && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-emerald-500/15 text-emerald-200 border border-emerald-500/35">
                              🎨 Wins Color
                            </span>
                          )}
                          {isShadowed && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-200 border border-amber-500/35">
                              Color Shadowed
                            </span>
                          )}
                          {isHoistWinner && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-sky-500/15 text-sky-200 border border-sky-500/35">
                              Hoist Group
                            </span>
                          )}
                          {isBotBlocked && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-red-500/20 text-red-200 border border-red-500/40">
                              Above Bot Ceiling
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>

                {cascade.hierarchyCascade.shadowedColoredRoles.length > 0 && (
                  <div className="rounded-lg bg-amber-950/35 border border-amber-600/40 px-3 py-2 text-[11px] text-amber-200">
                    <strong>Display color only:</strong>{' '}
                    @{cascade.hierarchyCascade.colorWinner.name} overrides the username color of{' '}
                    {cascade.hierarchyCascade.shadowedColoredRoles
                      .map((r) => `@${r.name}`)
                      .join(', ')}{' '}
                    (channel visibility and permissions are unaffected). If you want a lower colored
                    role to win color, drag it higher in{' '}
                    <strong>Role Priority &amp; Hierarchy</strong>.
                  </div>
                )}

                {cascade.hierarchyCascade.unmanageableRoles.length > 0 && (
                  <div className="rounded-lg bg-red-950/35 border border-red-600/40 px-3 py-2 text-[11px] text-red-200">
                    <strong>Bot ceiling:</strong> The bot cannot assign or remove{' '}
                    {cascade.hierarchyCascade.unmanageableRoles
                      .map((r) => `@${r.name}`)
                      .join(', ')}{' '}
                    because it sits at or above the bot&apos;s top role.
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
