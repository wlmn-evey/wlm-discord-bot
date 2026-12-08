import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowsRightLeftIcon,
  ExclamationTriangleIcon,
  LockClosedIcon,
  ShieldExclamationIcon,
  WrenchScrewdriverIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import {
  TEXT_OVERWRITE_PERMS,
  VOICE_OVERWRITE_PERMS,
  channelKindIcon,
  parseBitfield,
  roleColorHex,
} from './permissionDefs';
import { evaluateChannelCascade } from './permissionCascade';
import ConfirmDialog from '../ConfirmDialog';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';

function stateForBit(allowBits, denyBits, bit) {
  if ((allowBits & bit) !== 0n) return 'allow';
  if ((denyBits & bit) !== 0n) return 'deny';
  return 'inherit';
}

export default function ChannelOverwriteModal({
  open,
  channel,
  role,
  roles = [],
  access,
  suggestedFix = null,
  lockStatus = null,
  canEdit,
  onClose,
  onSave,
  onReset,
  onInspectCascade,
}) {
  const dialogRef = useRef(null);
  const isVoiceLike = channel?.kind === 'voice' || channel?.kind === 'stage';
  const permList = isVoiceLike ? VOICE_OVERWRITE_PERMS : TEXT_OVERWRITE_PERMS;

  const initialAllow = useMemo(() => parseBitfield(access?.overwrite_allow), [access]);
  const initialDeny = useMemo(() => parseBitfield(access?.overwrite_deny), [access]);

  const [allowBits, setAllowBits] = useState(initialAllow);
  const [denyBits, setDenyBits] = useState(initialDeny);
  const [saving, setSaving] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);

  useEffect(() => {
    setAllowBits(initialAllow);
    setDenyBits(initialDeny);
    setConfirmReset(false);
  }, [initialAllow, initialDeny, channel?.id, role?.id]);

  useFocusTrap(dialogRef, open);
  useModalEscape(open, onClose, saving);

  // Live cascade evaluation for the current draft overwrite
  const liveCascade = useMemo(() => {
    if (!open || !channel || !role || roles.length === 0) return null;
    return evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: role.is_everyone ? [] : [role.id],
      draftOverwrite: { roleId: role.id, allowBits, denyBits },
    });
  }, [open, channel, role, roles, allowBits, denyBits]);

  // Detect live cross-role Allow-beats-Deny clashes introduced by this draft
  const draftClashes = useMemo(() => {
    if (!open || !channel || !role || role.is_everyone || roles.length === 0) return [];
    const warnings = [];
    for (const other of roles) {
      if (other.id === role.id || other.is_everyone) continue;
      const otherCell = channel.access?.[other.id];
      if (!otherCell?.has_explicit_overwrite) continue;
      const otherAllow = parseBitfield(otherCell.overwrite_allow);
      const otherDeny = parseBitfield(otherCell.overwrite_deny);

      const thisAllowVsOtherDeny = allowBits & otherDeny;
      if (thisAllowVsOtherDeny !== 0n) {
        const labels = permList
          .filter((p) => (thisAllowVsOtherDeny & p.bit) !== 0n)
          .map((p) => p.label);
        if (labels.length > 0) {
          warnings.push({
            id: `draft-allow-clash-${other.id}`,
            text: `Setting Allow for ${labels.join(', ')} will override @${other.name}'s explicit Deny in #${channel.name} for anyone holding both roles.`,
          });
        }
      }

      const thisDenyVsOtherAllow = denyBits & otherAllow;
      if (
        thisDenyVsOtherAllow !== 0n &&
        other.role_kind !== 'staff' &&
        other.role_kind !== 'bot'
      ) {
        const labels = permList
          .filter((p) => (thisDenyVsOtherAllow & p.bit) !== 0n)
          .map((p) => p.label);
        if (labels.length > 0) {
          warnings.push({
            id: `draft-deny-clash-${other.id}`,
            text: `Denying ${labels.join(', ')} here will be overridden by @${other.name}'s explicit Allow for anyone holding both roles.`,
          });
        }
      }
    }
    return warnings;
  }, [open, channel, role, roles, allowBits, denyBits, permList]);

  if (!open || !channel || !role || !access) return null;

  const hex = roleColorHex(role.color);
  const isAdminRole = access.level === 'admin';
  const activeLock = lockStatus || channel.lock_status || (channel.is_locked ? {} : null);
  const editable = Boolean(canEdit && channel.bot_can_manage && !isAdminRole && !activeLock);
  const isDirty = allowBits !== initialAllow || denyBits !== initialDeny;

  const effectiveSummary = liveCascade?.summary || {
    canView: access.can_view,
    canSend: access.can_send,
    canReadHistory: access.can_read_history,
    canReact: access.can_react,
    canConnect: access.can_connect,
    canSpeak: access.can_speak,
  };
  const liveEffectiveBits = liveCascade
    ? liveCascade.stages.prerequisites.effectiveBits
    : parseBitfield(access?.effective_permissions);

  const traceByKey = new Map((liveCascade?.perPermTrace || []).map((t) => [t.key, t]));

  const suggestedAllowBits =
    suggestedFix?.allow != null ? parseBitfield(suggestedFix.allow) : null;
  const suggestedDenyBits =
    suggestedFix?.deny != null ? parseBitfield(suggestedFix.deny) : null;
  const hasUnappliedSuggestion =
    editable &&
    suggestedAllowBits != null &&
    suggestedDenyBits != null &&
    (allowBits !== suggestedAllowBits || denyBits !== suggestedDenyBits);

  const setPermState = (bit, nextState) => {
    if (!editable) return;
    let nextAllow = allowBits & ~bit;
    let nextDeny = denyBits & ~bit;
    if (nextState === 'allow') {
      nextAllow |= bit;
    } else if (nextState === 'deny') {
      nextDeny |= bit;
    }
    setAllowBits(nextAllow);
    setDenyBits(nextDeny);
  };

  const handleLoadSuggestedFix = () => {
    if (!editable || suggestedAllowBits == null || suggestedDenyBits == null) return;
    setAllowBits(suggestedAllowBits);
    setDenyBits(suggestedDenyBits);
  };

  const handleSave = async () => {
    if (saving) return;
    try {
      setSaving(true);
      await onSave(channel.id, role.id, allowBits.toString(), denyBits.toString());
      onClose();
    } catch {
      // Parent handler surfaces toast; keep modal open so edits aren't lost.
    } finally {
      setSaving(false);
    }
  };

  const handleReset = async () => {
    if (saving) return;
    try {
      setSaving(true);
      await onReset(channel.id, role.id);
      setConfirmReset(false);
      onClose();
    } catch {
      // Parent handler surfaces toast; keep dialog open so user can retry or cancel.
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <ModalPortal>
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label={`Permissions for ${role.name} in ${channel.name}`}
        >
        <div
          className="fixed inset-0 backdrop-blur-[2px]"
          style={{ backgroundColor: 'var(--scrim)' }}
          onClick={() => !saving && onClose()}
          aria-hidden="true"
        />
        <div
          ref={dialogRef}
          tabIndex={-1}
          className="wlm-popover relative z-10 w-full max-w-2xl max-h-[90vh] flex flex-col rounded-2xl overflow-hidden focus:outline-none"
        >
          <div className="flex items-start justify-between gap-4 px-5 py-4 bg-inset/60 border-b border-line">
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-semibold bg-card border border-line-strong text-ink">
                  <span
                    className="w-2.5 h-2.5 rounded-full shrink-0 border border-line-strong"
                    style={{ backgroundColor: hex || 'var(--ink-muted)' }}
                  />
                  {role.is_everyone ? '@everyone' : `@${role.name}`}
                </span>
                <span className="text-xs text-ink-muted">in</span>
                <span className="inline-flex items-center gap-1 font-display text-sm font-bold text-accent-ink truncate">
                  <span>{channelKindIcon(channel.kind)}</span>
                  <span>{channel.name}</span>
                </span>
              </div>
              <p className="text-xs text-ink-muted mt-1">
                {channel.parent_name ? `Category: ${channel.parent_name} · ` : ''}
                Role priority position{' '}
                <span className="font-mono tabular-nums text-ink-secondary">
                  #{role.position}
                </span>
                {access.has_explicit_overwrite
                  ? ' · Has explicit channel overwrite'
                  : ' · Currently inheriting'}
              </p>
            </div>
            <div className="flex items-center gap-1.5 shrink-0">
              {onInspectCascade && (
                <button
                  type="button"
                  onClick={() => {
                    onClose();
                    onInspectCascade({
                      channelId: channel.id,
                      roleIds: role.is_everyone ? [] : [role.id],
                    });
                  }}
                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card border border-line-strong text-accent-ink hover:bg-accent-soft"
                  title="Open this role and channel in the Rules Cascade Visualizer"
                >
                  <ArrowsRightLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Cascade
                </button>
              )}
              <button
                type="button"
                disabled={saving}
                onClick={() => !saving && onClose()}
                className="wlm-pressable text-ink-muted hover:text-ink hover:bg-hover p-1 rounded-lg disabled:opacity-50"
                aria-label="Close permission inspector"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>
          </div>

          <div className="flex-1 overflow-y-auto bg-card p-5 space-y-4">
            {/* Suggested Fix Helper Banner */}
            {suggestedFix && editable && (
              <div className="rounded-xl bg-accent-soft border border-accent-border p-3.5 flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-start gap-2 min-w-0 flex-1">
                  <WrenchScrewdriverIcon
                    className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                    aria-hidden="true"
                  />
                  <div className="text-xs space-y-0.5">
                    <p className="font-semibold text-ink">
                      Suggested Fix: {suggestedFix.label}
                    </p>
                    {suggestedFix.detail && (
                      <p className="text-ink-secondary">{suggestedFix.detail}</p>
                    )}
                  </div>
                </div>
                {hasUnappliedSuggestion ? (
                  <button
                    type="button"
                    onClick={handleLoadSuggestedFix}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent shrink-0"
                  >
                    Load Suggested Changes
                  </button>
                ) : (
                  <span className="text-[11px] font-semibold text-sage-ink shrink-0">
                    ✓ Loaded in draft. Click Save Overwrite.
                  </span>
                )}
              </div>
            )}

            {/* Effective Access Summary (Live Draft Preview) */}
            <div className="rounded-xl bg-canvas border border-line p-3.5 space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  {isDirty ? 'Live Preview (Unsaved Draft)' : 'Effective Access Right Now'}
                </div>
                <div className="flex items-center gap-2">
                  <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                    bits {liveEffectiveBits.toString()}
                  </span>
                  {isDirty && (
                    <span className="font-mono text-[11px] px-2 py-0.5 rounded-full bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                      Previewing changes
                    </span>
                  )}
                </div>
              </div>
              <div className="flex flex-wrap gap-2 text-xs">
                <span
                  className={`px-2.5 py-1 rounded-lg border font-semibold ${
                    effectiveSummary.canView
                      ? 'bg-sage-bg text-sage-ink border-sage-border'
                      : 'bg-clay-bg text-clay-ink border-clay-border'
                  }`}
                >
                  {effectiveSummary.canView ? '✓ Can View Channel' : '✕ Hidden (Cannot View)'}
                </span>
                {isVoiceLike ? (
                  <>
                    <span
                      className={`px-2.5 py-1 rounded-lg border font-semibold ${
                        effectiveSummary.canConnect
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-inset text-ink-muted border-line'
                      }`}
                    >
                      {effectiveSummary.canConnect ? '✓ Can Connect' : '✕ Cannot Connect'}
                    </span>
                    <span
                      className={`px-2.5 py-1 rounded-lg border font-semibold ${
                        effectiveSummary.canSpeak
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-inset text-ink-muted border-line'
                      }`}
                    >
                      {effectiveSummary.canSpeak ? '✓ Can Speak' : '✕ Cannot Speak'}
                    </span>
                  </>
                ) : (
                  <>
                    <span
                      className={`px-2.5 py-1 rounded-lg border font-semibold ${
                        effectiveSummary.canSend
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                      }`}
                    >
                      {effectiveSummary.canSend ? '✓ Can Send Messages' : '✕ Read-Only / No Send'}
                    </span>
                    <span
                      className={`px-2.5 py-1 rounded-lg border font-semibold ${
                        effectiveSummary.canReadHistory
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-inset text-ink-muted border-line'
                      }`}
                    >
                      {effectiveSummary.canReadHistory ? '✓ Read History' : '✕ No History'}
                    </span>
                    <span
                      className={`px-2.5 py-1 rounded-lg border font-semibold ${
                        effectiveSummary.canReact
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-inset text-ink-muted border-line'
                      }`}
                    >
                      {effectiveSummary.canReact ? '✓ Reactions' : '✕ No Reactions'}
                    </span>
                  </>
                )}
              </div>
            </div>

            {/* Live Conflict & Prerequisite Warnings */}
            {!isAdminRole &&
              ((liveCascade?.mixIssues?.length || 0) > 0 || draftClashes.length > 0) && (
                <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 space-y-1.5 text-xs text-ochre-ink">
                  <div className="flex items-center gap-1.5 font-semibold">
                    <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                    Cascade Warnings for This Overwrite
                  </div>
                  <ul className="space-y-1 list-disc list-inside text-ink-secondary">
                    {liveCascade?.mixIssues?.map((issue) => (
                      <li key={issue.id}>{issue.summary}</li>
                    ))}
                    {draftClashes.map((w) => (
                      <li key={w.id}>{w.text}</li>
                    ))}
                  </ul>
                </div>
              )}

            {activeLock && (
              <div
                role="alert"
                className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 text-xs text-ochre-ink flex items-start gap-2.5"
              >
                <LockClosedIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
                <div>
                  <p className="font-semibold">Channel Locked via /lock</p>
                  <p className="mt-0.5 opacity-95">
                    This channel currently has an active moderation lock
                    {activeLock.locked_by_name ? ` by ${activeLock.locked_by_name}` : ''}
                    {activeLock.reason ? ` (${activeLock.reason})` : ''}. Overwrite edits are
                    disabled until the channel is unlocked so the saved /lock snapshot is preserved.
                  </p>
                </div>
              </div>
            )}

            {isAdminRole && (
              <div className="rounded-xl bg-accent-soft border border-accent-border p-3.5 text-xs text-ink flex items-start gap-2.5">
                <ShieldExclamationIcon
                  className="h-5 w-5 text-accent-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
                <div>
                  <p className="font-semibold text-accent-ink">Administrator Bypass</p>
                  <p className="text-ink-secondary mt-0.5">
                    This role has Discord&apos;s <strong>Administrator</strong> permission, so it
                    automatically has full access to every channel regardless of channel overwrites.
                  </p>
                </div>
              </div>
            )}

            {!isAdminRole && canEdit && !channel.bot_can_manage && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 text-xs text-ochre-ink">
                The bot needs <strong>View Channel + Manage Roles</strong> in this channel before
                you can edit overwrites from the dashboard.
              </div>
            )}

            {!isAdminRole && !canEdit && (
              <div className="rounded-xl bg-inset border border-line p-3 text-xs text-ink-secondary">
                Viewing in read-only mode. Server Admins can modify channel overwrites here.
              </div>
            )}

            {/* 3-Way Overwrite Controls */}
            <div className="space-y-2">
              <div className="flex items-center justify-between font-mono text-[11px] text-ink-muted px-1">
                <span className="font-semibold uppercase tracking-[0.08em]">
                  Channel Overwrite Rules
                </span>
                <span className="tabular-nums">
                  Deny / Inherit / Allow · allow {allowBits.toString()} / deny{' '}
                  {denyBits.toString()}
                </span>
              </div>
              <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                {permList.map((perm) => {
                  const state = stateForBit(allowBits, denyBits, perm.bit);
                  const trace = traceByKey.get(perm.key);
                  const currentlyGranted = isAdminRole || (liveEffectiveBits & perm.bit) !== 0n;
                  return (
                    <div
                      key={perm.key}
                      className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-2.5 bg-card hover:bg-hover/40 transition-colors"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-sm font-semibold text-ink">{perm.label}</span>
                          <span
                            className={`font-mono text-[11px] px-1.5 py-0.5 rounded border font-semibold ${
                              trace?.prereqBlock
                                ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                                : currentlyGranted
                                  ? 'bg-sage-bg text-sage-ink border-sage-border'
                                  : 'bg-inset text-ink-muted border-line'
                            }`}
                          >
                            {trace?.prereqBlock
                              ? `Blocked (${trace.prereqBlock.missingLabel})`
                              : currentlyGranted
                                ? 'Active'
                                : 'Off'}
                          </span>
                        </div>
                        <p className="text-xs text-ink-secondary mt-0.5">
                          {perm.desc}
                          {trace?.decidingFactor && (
                            <span className="text-ink-muted"> · {trace.decidingFactor}</span>
                          )}
                        </p>
                      </div>
                      <div className="inline-flex rounded-lg border border-line-strong bg-inset p-0.5 shrink-0">
                        {[
                          {
                            val: 'deny',
                            label: '✕',
                            title: 'Explicitly Deny',
                            active: 'bg-clay-fill text-on-accent',
                          },
                          {
                            val: 'inherit',
                            label: '/',
                            title: 'Inherit from role / @everyone',
                            active: 'bg-card text-ink border border-line-strong',
                          },
                          {
                            val: 'allow',
                            label: '✓',
                            title: 'Explicitly Allow',
                            active: 'bg-sage-fill text-on-accent',
                          },
                        ].map((opt) => (
                          <button
                            key={opt.val}
                            type="button"
                            disabled={!editable || saving}
                            onClick={() => setPermState(perm.bit, opt.val)}
                            title={`${opt.title}: ${perm.label}`}
                            aria-label={`${opt.title} ${perm.label}`}
                            aria-pressed={state === opt.val}
                            className={`w-8 h-7 rounded-md font-mono text-xs font-bold transition-colors ${
                              state === opt.val
                                ? opt.active
                                : 'text-ink-muted hover:text-ink hover:bg-hover'
                            } ${!editable ? 'opacity-50 cursor-not-allowed' : ''}`}
                          >
                            {opt.label}
                          </button>
                        ))}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 bg-inset/60 border-t border-line">
            <div>
              {editable && access.has_explicit_overwrite && (
                <button
                  type="button"
                  disabled={saving}
                  onClick={() => setConfirmReset(true)}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card border border-line-strong text-ink-secondary hover:bg-hover hover:text-ink disabled:opacity-50"
                >
                  <ArrowPathIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Reset Overwrite to Inherit
                </button>
              )}
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={saving}
                onClick={() => !saving && onClose()}
                className="wlm-pressable px-3.5 py-2 rounded-lg text-sm font-medium bg-card border border-line-strong text-ink hover:bg-hover disabled:opacity-50"
              >
                Close
              </button>
              {editable && (
                <button
                  type="button"
                  disabled={!isDirty || saving}
                  onClick={handleSave}
                  className="wlm-pressable px-4 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50 disabled:cursor-not-allowed"
                >
                  {saving ? 'Saving...' : 'Save Overwrite'}
                </button>
              )}
            </div>
          </div>
        </div>
        </div>
      </ModalPortal>

      <ConfirmDialog
        open={confirmReset}
        variant="warning"
        title={`Reset overwrite for ${role.is_everyone ? '@everyone' : `@${role.name}`} in #${channel.name}?`}
        description="This removes the explicit channel overwrite in Discord so this role inherits permissions from server defaults."
        confirmLabel="Reset to Inherit"
        busy={saving}
        onConfirm={handleReset}
        onCancel={() => setConfirmReset(false)}
      />
    </>
  );
}
