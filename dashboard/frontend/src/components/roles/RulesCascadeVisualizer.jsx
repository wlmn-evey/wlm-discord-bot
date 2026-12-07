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

const ROLE_KIND_BADGE = {
  staff: 'bg-accent-soft text-accent-ink border-accent-border',
  bot: 'bg-sky-bg text-sky-ink border-sky-border',
  splatted: 'bg-clay-bg text-clay-ink border-clay-border',
  onboarding: 'bg-sky-bg text-sky-ink border-sky-border',
  reward: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  booster: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border',
  cosmetic: 'bg-sage-bg text-sage-ink border-sage-border',
  everyone: 'bg-inset text-ink-muted border-line',
};

function StageBadge({ active, overridden, blocked, adminBypass }) {
  if (adminBypass) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-accent-soft text-accent-ink border border-accent-border">
        Admin
      </span>
    );
  }
  if (blocked) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border line-through">
        Blocked
      </span>
    );
  }
  if (overridden) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
        ⚡ Allow Won
      </span>
    );
  }
  if (active) {
    return (
      <span className="inline-flex items-center px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
        ✓ ON
      </span>
    );
  }
  return (
    <span className="inline-flex items-center px-1.5 py-0.5 rounded font-mono text-[10px] font-medium bg-inset text-ink-muted border border-line">
      ✕ OFF
    </span>
  );
}

function RoleChip({ role, compact = false }) {
  const hex = roleColorHex(role.color);
  return (
    <span
      className={`inline-flex items-center gap-1 rounded-full bg-card border border-line text-ink font-medium ${
        compact ? 'px-2 py-0.5 text-[11px]' : 'px-2.5 py-1 text-xs'
      }`}
    >
      <span
        className="w-2 h-2 rounded-full shrink-0 border border-line-strong"
        style={{ backgroundColor: hex || 'var(--ink-muted)' }}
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
      setSelectedRoleIds(
        initialRoleIds.filter((id) => roleById.has(id) && !roleById.get(id)?.is_everyone)
      );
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
      <div className="wlm-ledger rounded-xl p-10 text-center text-sm text-ink-muted">
        No visible channels available to simulate yet.
      </div>
    );
  }

  const levelBanner =
    cascade.summary.level === 'admin'
      ? {
          label: 'Administrator Bypass (Full Access)',
          cls: 'bg-accent-soft text-accent-ink border-accent-border',
        }
      : cascade.summary.level === 'read_write'
        ? {
            label: cascade.isVoiceLike
              ? '✓ Full Voice (View, Connect & Speak)'
              : '✓ Full Chat (View & Send Messages)',
            cls: 'bg-sage-bg text-sage-ink border-sage-border',
          }
        : cascade.summary.level === 'read_only'
          ? {
              label: cascade.isVoiceLike
                ? cascade.summary.canConnect
                  ? '🎧 Listen-Only (Can Connect, Cannot Speak)'
                  : '👁 View-Only (Cannot Connect)'
                : '👁 Read-Only (Can View, Cannot Send Messages)',
              cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
            }
          : {
              label: '✕ Hidden (No Access: View Channel is OFF)',
              cls: 'bg-clay-bg text-clay-ink border-clay-border',
            };

  return (
    <div className="space-y-5">
      {/* Controls Ledger: Channel + Role Mix + Desired Goal */}
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-4 sm:px-5 py-4 flex flex-wrap items-start justify-between gap-4">
          <div className="space-y-0.5">
            <h2 className="font-display text-base font-bold text-ink flex items-center gap-2">
              <ArrowsRightLeftIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
              Rules Cascade Simulator
            </h2>
            <p className="text-xs text-ink-secondary">
              Combine any roles below to trace how Discord evaluates base permissions,{' '}
              <code className="font-mono text-ink">@everyone</code> overwrites, role denies, role
              allows, and prerequisites step by step.
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <label
              className="font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted font-semibold"
              htmlFor="cascade-channel-select"
            >
              Channel
            </label>
            <select
              id="cascade-channel-select"
              value={activeChannel.id}
              onChange={(e) => setSelectedChannelId(e.target.value)}
              className="rounded-lg bg-card border border-line-strong text-sm text-ink px-3 py-1.5 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent min-w-[210px]"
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
          <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center gap-2">
            <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Real Member Mixes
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
                  className={`wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs border transition-colors ${
                    isSelected
                      ? 'bg-accent-soft border-accent-border text-accent-ink font-semibold'
                      : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                  }`}
                >
                  <span className="truncate max-w-[200px]">{names.join(' + ')}</span>
                  <span className="text-[10px] text-ink-muted font-mono tabular-nums">
                    ({combo.member_count})
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {/* Role Mix Multi-Selector */}
        <div className="bg-card px-4 sm:px-5 py-3.5 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-semibold text-ink">
              Simulated Member&apos;s Roles{' '}
              <span className="text-ink-muted font-normal">
                (@everyone is always included ·{' '}
                <span className="font-mono tabular-nums">{selectedRoleIds.length}</span> additional
                selected)
              </span>
            </span>
            {selectedRoleIds.length > 0 && (
              <button
                type="button"
                onClick={() => setSelectedRoleIds([])}
                className="text-xs font-semibold text-accent-ink hover:underline"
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
                  className={`wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium border transition-colors ${
                    active
                      ? 'bg-accent-soft border-accent-border text-accent-ink font-semibold'
                      : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                  }`}
                >
                  <span
                    className="w-2.5 h-2.5 rounded-full shrink-0 border border-line-strong"
                    style={{ backgroundColor: hex || 'var(--ink-muted)' }}
                  />
                  <span className="truncate max-w-[150px]">@{role.name}</span>
                  {hasOw && (
                    <span
                      className="w-1.5 h-1.5 rounded-full bg-accent shrink-0"
                      title="Has explicit overwrite on this channel"
                    />
                  )}
                </button>
              );
            })}
          </div>
        </div>

        {/* Desired Outcome Verifier */}
        <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-xs text-ink-muted mr-1">Verify against desired result:</span>
            {DESIRED_GOALS.map((g) => (
              <button
                key={g.id}
                type="button"
                onClick={() => setDesiredGoal(g.id)}
                className={`wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold border transition-colors ${
                  desiredGoal === g.id
                    ? 'bg-accent-soft text-accent-ink border-accent-border'
                    : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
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
              ? 'bg-sage-bg border-sage-border text-sage-ink'
              : 'bg-clay-bg border-clay-border text-clay-ink'
          }`}
        >
          <div className="flex items-start gap-2.5">
            {goalResult.matches ? (
              <CheckCircleIcon className="h-5 w-5 text-sage-ink shrink-0 mt-0.5" aria-hidden="true" />
            ) : (
              <XCircleIcon className="h-5 w-5 text-clay-ink shrink-0 mt-0.5" aria-hidden="true" />
            )}
            <div className="space-y-1 flex-1 min-w-0">
              <p className="font-display text-sm font-bold">{goalResult.headline}</p>
              <p className="text-xs text-ink-secondary">{goalResult.diagnosis}</p>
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
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card border border-clay-border text-ink hover:bg-hover disabled:opacity-60 disabled:cursor-default"
                >
                  <WrenchScrewdriverIcon
                    className="h-3.5 w-3.5 text-ochre-ink"
                    aria-hidden="true"
                  />
                  {fix.label}
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Mix-Specific Conflict Alerts */}
      {cascade.mixIssues.length > 0 && (
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          {cascade.mixIssues.map((issue) => (
            <div
              key={issue.id}
              className={`px-4 py-3.5 flex flex-wrap items-start justify-between gap-3 ${
                issue.severity === 'error' ? 'bg-clay-bg/40' : 'bg-ochre-bg/40'
              }`}
            >
              <div className="flex items-start gap-2.5 flex-1 min-w-[240px]">
                <ExclamationTriangleIcon
                  className={`h-5 w-5 shrink-0 mt-0.5 ${
                    issue.severity === 'error' ? 'text-clay-ink' : 'text-ochre-ink'
                  }`}
                  aria-hidden="true"
                />
                <div className="space-y-1">
                  <p className="text-xs font-bold text-ink">{issue.title}</p>
                  <p className="text-xs text-ink-secondary">{issue.summary}</p>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2 shrink-0">
                {issue.permKey && (
                  <button
                    type="button"
                    onClick={() => setFocusedPermKey(issue.permKey)}
                    className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card border border-line-strong text-ink hover:bg-hover"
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
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                    >
                      <WrenchScrewdriverIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
        <div className="xl:col-span-7 wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <div className="px-4 py-3 bg-inset/55 flex flex-wrap items-center justify-between gap-2">
            <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Discord Channel Permission Evaluation Order (Top → Bottom)
            </h3>
            {focusedTrace && (
              <span className="text-xs text-accent-ink font-semibold">
                Tracing: <strong>{focusedTrace.label}</strong>
              </span>
            )}
          </div>

          {/* Stage 1: Base Server Permissions */}
          <div className="bg-card p-4 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2.5">
                <span className="w-6 h-6 rounded-full bg-accent-soft border border-accent-border text-accent-ink font-mono text-xs font-bold tabular-nums flex items-center justify-center shrink-0">
                  1
                </span>
                <div>
                  <div className="text-sm font-semibold text-ink">
                    Base Server Permissions (Union / OR)
                  </div>
                  <div className="text-[11px] text-ink-muted">
                    Combines <code className="font-mono text-ink">@everyone</code> + all{' '}
                    <span className="font-mono tabular-nums">{cascade.selectedRoles.length}</span>{' '}
                    selected {cascade.selectedRoles.length === 1 ? 'role' : 'roles'}. Role order
                    does not matter here.
                  </div>
                </div>
              </div>
              {focusedTrace && (
                <StageBadge active={focusedTrace.baseOn} adminBypass={cascade.adminBypass} />
              )}
            </div>

            {cascade.adminBypass ? (
              <div className="rounded-lg bg-accent-soft border border-accent-border p-3 text-xs text-ink flex items-start gap-2">
                <ShieldExclamationIcon
                  className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
                <div>
                  <strong className="text-accent-ink">Administrator Short-Circuit:</strong>{' '}
                  {cascade.adminRoles.map((r) => `@${r.name}`).join(', ')} grants server-wide{' '}
                  <strong>Administrator</strong>. Discord skips Stages 2 to 5 completely and allows
                  everything.
                </div>
              </div>
            ) : (
              focusedTrace && (
                <div className="text-xs text-ink-secondary bg-canvas rounded-lg px-3 py-2 border border-line flex flex-wrap items-center gap-1.5">
                  <span className="text-ink-muted">{focusedTrace.label} granted by:</span>
                  {focusedTrace.baseSources.length > 0 ? (
                    focusedTrace.baseSources.map((r) => <RoleChip key={r.id} role={r} compact />)
                  ) : (
                    <span className="text-ink-muted italic">No role grants this globally</span>
                  )}
                </div>
              )
            )}
          </div>

          <div className="bg-inset/35 py-1 flex justify-center">
            <ArrowDownIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
          </div>

          {/* Stage 2: @everyone Channel Overwrite */}
          <div className={`bg-card p-4 space-y-2.5 ${cascade.adminBypass ? 'opacity-55' : ''}`}>
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2.5">
                <span className="w-6 h-6 rounded-full bg-accent-soft border border-accent-border text-accent-ink font-mono text-xs font-bold tabular-nums flex items-center justify-center shrink-0">
                  2
                </span>
                <div>
                  <div className="text-sm font-semibold text-ink">
                    <code className="font-mono">@everyone</code> Overwrite on #{activeChannel.name}
                  </div>
                  <div className="text-[11px] text-ink-muted">
                    Applies <code className="font-mono text-ink">@everyone</code> channel Denies
                    first, then Allows.
                    {activeChannel.synced_with_parent === false && (
                      <span className="text-ochre-ink font-medium ml-1">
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
              <div className="text-xs text-ink-muted italic bg-canvas rounded-lg px-3 py-2 border border-line">
                No explicit @everyone overwrite on this channel; base permissions pass straight
                through.
              </div>
            ) : (
              <div className="flex flex-wrap gap-1.5 bg-canvas rounded-lg px-3 py-2 border border-line text-xs">
                {cascade.perPermTrace
                  .filter((t) => t.evDeny)
                  .map((t) => (
                    <span
                      key={`ev-d-${t.key}`}
                      className="px-2 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border font-medium"
                    >
                      ✕ Deny {t.label}
                    </span>
                  ))}
                {cascade.perPermTrace
                  .filter((t) => t.evAllow)
                  .map((t) => (
                    <span
                      key={`ev-a-${t.key}`}
                      className="px-2 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border font-medium"
                    >
                      ✓ Allow {t.label}
                    </span>
                  ))}
              </div>
            )}
          </div>

          <div className="bg-inset/35 py-1 flex justify-center">
            <ArrowDownIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
          </div>

          {/* Stage 3: Combined Role Denies */}
          <div className={`bg-card p-4 space-y-2.5 ${cascade.adminBypass ? 'opacity-55' : ''}`}>
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2.5">
                <span className="w-6 h-6 rounded-full bg-clay-bg border border-clay-border text-clay-ink font-mono text-xs font-bold tabular-nums flex items-center justify-center shrink-0">
                  3
                </span>
                <div>
                  <div className="text-sm font-semibold text-ink">
                    Combined Role Channel Denies (All Selected Roles)
                  </div>
                  <div className="text-[11px] text-ink-muted">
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
              <div className="text-xs text-ink-muted italic bg-canvas rounded-lg px-3 py-2 border border-line">
                None of the selected roles explicitly Deny permissions in #{activeChannel.name}.
              </div>
            ) : (
              <div className="space-y-1.5 bg-canvas rounded-lg px-3 py-2 border border-line text-xs">
                {cascade.stages.roleDenies.deniedItems.map((item) => (
                  <div
                    key={`rd-${item.key}`}
                    className="flex flex-wrap items-center justify-between gap-2"
                  >
                    <span className="text-clay-ink font-semibold">✕ Deny {item.label}</span>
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

          <div className="bg-inset/35 py-1 flex justify-center">
            <ArrowDownIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
          </div>

          {/* Stage 4: Combined Role Allows (Beats Stage 3!) */}
          <div
            className={`p-4 space-y-2.5 ${
              cascade.adminBypass
                ? 'bg-card opacity-55'
                : cascade.stages.roleAllows.overriddenCount > 0
                  ? 'bg-clay-bg/25'
                  : 'bg-card'
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2.5">
                <span className="w-6 h-6 rounded-full bg-sage-bg border border-sage-border text-sage-ink font-mono text-xs font-bold tabular-nums flex items-center justify-center shrink-0">
                  4
                </span>
                <div>
                  <div className="text-sm font-semibold text-ink">
                    Combined Role Channel Allows{' '}
                    <span className="text-xs font-semibold text-ochre-ink">
                      (Wins over Stage 3!)
                    </span>
                  </div>
                  <div className="text-[11px] text-ink-muted">
                    Applied AFTER Stage 3: any explicit Allow on a peer role overrides any Deny on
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
              <div className="text-xs text-ink-muted italic bg-canvas rounded-lg px-3 py-2 border border-line">
                None of the selected roles explicitly Allow permissions in #{activeChannel.name}.
              </div>
            ) : (
              <div className="space-y-1.5 bg-canvas rounded-lg px-3 py-2 border border-line text-xs">
                {cascade.stages.roleAllows.allowedItems.map((item) => (
                  <div
                    key={`ra-${item.key}`}
                    className={`flex flex-wrap items-center justify-between gap-2 rounded px-1.5 py-1 ${
                      item.overriddenDeny ? 'bg-clay-bg border border-clay-border' : ''
                    }`}
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-sage-ink font-semibold">✓ Allow {item.label}</span>
                      {item.overriddenDeny && (
                        <span className="font-mono text-[10px] font-bold px-1.5 py-0.5 rounded bg-clay-fill text-on-accent">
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

          <div className="bg-inset/35 py-1 flex justify-center">
            <ArrowDownIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
          </div>

          {/* Stage 5: Prerequisites & Final Result */}
          <div className="bg-accent-soft/25 p-4 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2.5">
                <span className="w-6 h-6 rounded-full bg-accent text-on-accent font-mono text-xs font-bold tabular-nums flex items-center justify-center shrink-0">
                  5
                </span>
                <div>
                  <div className="text-sm font-semibold text-ink">
                    Implicit Prerequisites &amp; Final Effective Access
                  </div>
                  <div className="text-[11px] text-ink-muted">
                    Missing <strong className="text-ink">View Channel</strong> blocks all channel
                    actions; missing{' '}
                    <strong className="text-ink">
                      {cascade.isVoiceLike ? 'Connect' : 'Send Messages'}
                    </strong>{' '}
                    blocks dependent actions.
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
              <div className="rounded-lg bg-ochre-bg border border-ochre-border px-3 py-2 text-xs text-ochre-ink space-y-1">
                <div className="font-semibold">Nullified by missing prerequisites:</div>
                <div className="flex flex-wrap gap-1.5">
                  {cascade.stages.prerequisites.blockedItems.map((item) => (
                    <span
                      key={`blk-${item.key}`}
                      className="px-2 py-0.5 rounded bg-card border border-ochre-border text-ink"
                    >
                      {item.label} ({item.prereqBlock.reason})
                    </span>
                  ))}
                </div>
              </div>
            )}

            {cascade.stages.prerequisites.memberOverwriteCount > 0 && (
              <div className="text-[11px] text-accent-ink bg-accent-soft border border-accent-border rounded-lg px-3 py-2">
                Note: #{activeChannel.name} also has{' '}
                <strong className="font-mono tabular-nums">
                  {cascade.stages.prerequisites.memberOverwriteCount}
                </strong>{' '}
                per-member{' '}
                {cascade.stages.prerequisites.memberOverwriteCount === 1
                  ? 'overwrite'
                  : 'overwrites'}
                , which Discord evaluates after Stage 4 for those specific individuals.
              </div>
            )}

            {focusedTrace && (
              <div className="text-xs text-ink-secondary bg-card rounded-lg px-3 py-2 border border-line">
                <span className="text-ink-muted">Deciding rule for {focusedTrace.label}:</span>{' '}
                <strong className="text-ink">{focusedTrace.decidingFactor}</strong>
              </div>
            )}
          </div>
        </div>

        {/* Right 5 cols: Permission Trace Table + Role Hierarchy/Color Cascade */}
        <div className="xl:col-span-5 space-y-5">
          {/* Per-Permission Stage Matrix */}
          <div className="wlm-ledger rounded-xl overflow-hidden">
            <div className="px-4 py-3 bg-inset/55 border-b border-line flex items-center justify-between gap-2">
              <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                Permission-by-Permission Trace
              </h3>
              <span className="text-[11px] text-ink-muted">Click a row to spotlight</span>
            </div>
            <div className="overflow-x-auto bg-card">
              <table className="w-full text-left border-collapse text-xs">
                <thead>
                  <tr className="bg-canvas/80 border-b border-line font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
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
                <tbody className="divide-y divide-line">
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
                        className={`cursor-pointer transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-accent ${
                          isFocused
                            ? 'bg-accent-soft/65'
                            : t.overriddenDeny
                              ? 'bg-clay-bg/35 hover:bg-clay-bg/50'
                              : 'hover:bg-hover/55'
                        }`}
                      >
                        <td className="px-3 py-2 font-medium text-ink">
                          <div className="flex items-center gap-1.5">
                            <span>{t.label}</span>
                            {t.overriddenDeny && (
                              <span
                                title="Role Allow overrode Role Deny!"
                                className="text-[10px] text-clay-ink font-bold"
                              >
                                ⚡
                              </span>
                            )}
                            {t.prereqBlock && (
                              <span
                                title={t.prereqBlock.reason}
                                className="text-[10px] text-ochre-ink font-bold"
                              >
                                ⚠
                              </span>
                            )}
                          </div>
                        </td>
                        <td className="px-2 py-2 text-center font-mono">
                          <span className={t.baseOn ? 'text-sage-ink font-bold' : 'text-ink-muted'}>
                            {t.baseOn ? '✓' : '·'}
                          </span>
                        </td>
                        <td className="px-2 py-2 text-center font-mono">
                          {t.evAllow ? (
                            <span className="text-sage-ink font-bold">+✓</span>
                          ) : t.evDeny ? (
                            <span className="text-clay-ink font-bold">-✕</span>
                          ) : (
                            <span className="text-ink-muted">/</span>
                          )}
                        </td>
                        <td className="px-2 py-2 text-center font-mono">
                          {t.denyRoles.length > 0 ? (
                            <span className="text-clay-ink font-bold">-✕</span>
                          ) : (
                            <span className="text-ink-muted">/</span>
                          )}
                        </td>
                        <td className="px-2 py-2 text-center font-mono">
                          {t.allowRoles.length > 0 ? (
                            <span
                              className={
                                t.overriddenDeny
                                  ? 'text-ochre-ink font-bold'
                                  : 'text-sage-ink font-bold'
                              }
                            >
                              +✓
                            </span>
                          ) : (
                            <span className="text-ink-muted">/</span>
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

          {/* Parallel Ledger: Role Position / Color / Moderation Hierarchy Cascade */}
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <div className="px-4 py-3 bg-inset/55 flex items-start justify-between gap-2">
              <div>
                <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted flex items-center gap-1.5">
                  <SparklesIcon className="h-4 w-4 text-ochre-ink" aria-hidden="true" />
                  Hierarchy, Color &amp; Moderation Cascade
                </h3>
                <p className="text-[11px] text-ink-secondary mt-0.5">
                  Role order controls{' '}
                  <strong className="text-ink">username color, hoisting, and moderation</strong>. It
                  does <em>not</em> change channel permission priority.
                </p>
              </div>
              {onOpenPriorities && (
                <button
                  type="button"
                  onClick={onOpenPriorities}
                  className="wlm-pressable text-[11px] font-semibold px-2.5 py-1 rounded-lg bg-card border border-line-strong text-accent-ink hover:bg-accent-soft shrink-0"
                >
                  Edit Order
                </button>
              )}
            </div>

            {cascade.hierarchyCascade.orderedRoles.length === 0 ? (
              <div className="bg-card px-4 py-5 text-xs text-ink-muted italic">
                Select one or more roles above to see which role wins color, hoisting, and
                moderation rank.
              </div>
            ) : (
              <>
                <div className="divide-y divide-line bg-card">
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
                    const kindBadge =
                      ROLE_KIND_BADGE[role.role_kind] || ROLE_KIND_BADGE.cosmetic;
                    return (
                      <div
                        key={role.id}
                        className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-xs hover:bg-hover/40 transition-colors"
                      >
                        <div className="flex items-center gap-2 min-w-0">
                          <span className="font-mono tabular-nums text-[10px] text-ink-muted w-10 shrink-0">
                            pos {role.position}
                          </span>
                          <span
                            className="w-3 h-3 rounded-full shrink-0 border border-line-strong"
                            style={{ backgroundColor: hex || 'transparent' }}
                          />
                          <span className="font-semibold text-ink truncate">@{role.name}</span>
                          <span
                            className={`font-mono text-[9px] px-1.5 py-0.5 rounded border font-semibold leading-none ${kindBadge}`}
                          >
                            {kindMeta.label}
                          </span>
                        </div>
                        <div className="flex flex-wrap items-center gap-1">
                          {idx === 0 && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-accent-soft text-accent-ink border border-accent-border font-semibold">
                              Top Rank
                            </span>
                          )}
                          {isColorWinner && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border font-semibold">
                              🎨 Wins Color
                            </span>
                          )}
                          {isShadowed && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                              Color Shadowed
                            </span>
                          )}
                          {isHoistWinner && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-sky-bg text-sky-ink border border-sky-border font-semibold">
                              Hoist Group
                            </span>
                          )}
                          {isBotBlocked && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border font-semibold">
                              Above Bot Ceiling
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>

                {cascade.hierarchyCascade.shadowedColoredRoles.length > 0 && (
                  <div className="bg-ochre-bg/55 px-4 py-2.5 text-[11px] text-ochre-ink">
                    <strong>Display color only:</strong> @
                    {cascade.hierarchyCascade.colorWinner.name} overrides the username color of{' '}
                    {cascade.hierarchyCascade.shadowedColoredRoles
                      .map((r) => `@${r.name}`)
                      .join(', ')}{' '}
                    (channel visibility and permissions are unaffected). If you want a lower colored
                    role to win color, drag it higher in{' '}
                    <strong>Role Priority &amp; Hierarchy</strong>.
                  </div>
                )}

                {cascade.hierarchyCascade.unmanageableRoles.length > 0 && (
                  <div className="bg-clay-bg/55 px-4 py-2.5 text-[11px] text-clay-ink">
                    <strong>Bot ceiling:</strong> The bot cannot assign or remove{' '}
                    {cascade.hierarchyCascade.unmanageableRoles
                      .map((r) => `@${r.name}`)
                      .join(', ')}{' '}
                    because it sits at or above the bot&apos;s top role.
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
