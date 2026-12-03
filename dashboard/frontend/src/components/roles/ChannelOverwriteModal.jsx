import React, { useEffect, useMemo, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowsRightLeftIcon,
  ExclamationTriangleIcon,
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
import { useModalEscape } from '../modalStack';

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
  canEdit,
  onClose,
  onSave,
  onReset,
  onInspectCascade,
}) {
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
      if (thisDenyVsOtherAllow !== 0n && other.role_kind !== 'staff' && other.role_kind !== 'bot') {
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
  const editable = Boolean(canEdit && channel.bot_can_manage && !isAdminRole);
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
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-label={`Permissions for ${role.name} in ${channel.name}`}
      >
        <div
          className="fixed inset-0 bg-black/70"
          onClick={() => !saving && onClose()}
          aria-hidden="true"
        />
      <div className="relative z-10 w-full max-w-2xl max-h-[90vh] flex flex-col bg-gray-900 border border-gray-700 rounded-2xl shadow-2xl overflow-hidden">
        <div className="flex items-start justify-between gap-4 px-5 py-4 bg-gray-800/90 border-b border-gray-700">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-semibold bg-gray-900 border border-gray-700 text-white">
                <span
                  className="w-2.5 h-2.5 rounded-full shrink-0"
                  style={{ backgroundColor: hex || '#6b7280' }}
                />
                {role.is_everyone ? '@everyone' : `@${role.name}`}
              </span>
              <span className="text-xs text-gray-500">in</span>
              <span className="inline-flex items-center gap-1 text-sm font-semibold text-indigo-200 truncate">
                <span>{channelKindIcon(channel.kind)}</span>
                <span>{channel.name}</span>
              </span>
            </div>
            <p className="text-xs text-gray-400 mt-1">
              {channel.parent_name ? `Category: ${channel.parent_name} · ` : ''}
              Role priority position #{role.position}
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
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-900 border border-gray-700 text-indigo-200 hover:bg-indigo-600/25 hover:text-white"
                title="Open this role and channel in the Rules Cascade Visualizer"
              >
                <ArrowsRightLeftIcon className="h-3.5 w-3.5" />
                Cascade
              </button>
            )}
            <button
              type="button"
              disabled={saving}
              onClick={() => !saving && onClose()}
              className="text-gray-400 hover:text-white p-1 rounded-lg disabled:opacity-50"
              aria-label="Close permission inspector"
            >
              <XMarkIcon className="h-5 w-5" />
            </button>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-5 space-y-4">
          {/* Suggested Fix Helper Banner */}
          {suggestedFix && editable && (
            <div className="rounded-xl bg-indigo-950/50 border border-indigo-500/50 p-3.5 flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-start gap-2 min-w-0 flex-1">
                <WrenchScrewdriverIcon className="h-4 w-4 text-indigo-300 shrink-0 mt-0.5" />
                <div className="text-xs space-y-0.5">
                  <p className="font-semibold text-indigo-100">
                    Suggested Fix: {suggestedFix.label}
                  </p>
                  {suggestedFix.detail && (
                    <p className="text-indigo-200/80">{suggestedFix.detail}</p>
                  )}
                </div>
              </div>
              {hasUnappliedSuggestion ? (
                <button
                  type="button"
                  onClick={handleLoadSuggestedFix}
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white shrink-0"
                >
                  Load Suggested Changes
                </button>
              ) : (
                <span className="text-[11px] font-semibold text-emerald-300 shrink-0">
                  ✓ Loaded in draft — click Save Overwrite
                </span>
              )}
            </div>
          )}

          {/* Effective Access Summary (Live Draft Preview) */}
          <div className="rounded-xl bg-gray-800/70 border border-gray-700 p-3.5 space-y-2">
            <div className="flex items-center justify-between gap-2">
              <div className="text-xs font-semibold uppercase tracking-wider text-gray-400">
                {isDirty ? 'Live Preview (Unsaved Draft)' : 'Effective Access Right Now'}
              </div>
              {isDirty && (
                <span className="text-[10px] px-2 py-0.5 rounded-full bg-amber-500/20 text-amber-200 border border-amber-500/40 font-semibold">
                  Previewing changes
                </span>
              )}
            </div>
            <div className="flex flex-wrap gap-2 text-xs">
              <span
                className={`px-2.5 py-1 rounded-lg border font-medium ${
                  effectiveSummary.canView
                    ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                    : 'bg-red-500/15 text-red-200 border-red-500/40'
                }`}
              >
                {effectiveSummary.canView ? '✓ Can View Channel' : '✕ Hidden (Cannot View)'}
              </span>
              {isVoiceLike ? (
                <>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      effectiveSummary.canConnect
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {effectiveSummary.canConnect ? '✓ Can Connect' : '✕ Cannot Connect'}
                  </span>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      effectiveSummary.canSpeak
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {effectiveSummary.canSpeak ? '✓ Can Speak' : '✕ Cannot Speak'}
                  </span>
                </>
              ) : (
                <>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      effectiveSummary.canSend
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-amber-500/15 text-amber-200 border-amber-500/40'
                    }`}
                  >
                    {effectiveSummary.canSend ? '✓ Can Send Messages' : '✕ Read-Only / No Send'}
                  </span>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      effectiveSummary.canReadHistory
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {effectiveSummary.canReadHistory ? '✓ Read History' : '✕ No History'}
                  </span>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      effectiveSummary.canReact
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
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
              <div className="rounded-xl bg-amber-950/45 border border-amber-500/50 p-3.5 space-y-1.5 text-xs text-amber-100">
                <div className="flex items-center gap-1.5 font-semibold text-amber-200">
                  <ExclamationTriangleIcon className="h-4 w-4 text-amber-400 shrink-0" />
                  Cascade Warnings for This Overwrite
                </div>
                <ul className="space-y-1 list-disc list-inside text-amber-100/90">
                  {liveCascade?.mixIssues?.map((issue) => (
                    <li key={issue.id}>{issue.summary}</li>
                  ))}
                  {draftClashes.map((w) => (
                    <li key={w.id}>{w.text}</li>
                  ))}
                </ul>
              </div>
            )}

          {isAdminRole && (
            <div className="rounded-xl bg-purple-950/50 border border-purple-500/40 p-3.5 text-xs text-purple-200 flex items-start gap-2.5">
              <ShieldExclamationIcon className="h-5 w-5 text-purple-300 shrink-0 mt-0.5" />
              <div>
                <p className="font-semibold">Administrator Bypass</p>
                <p className="text-purple-200/80 mt-0.5">
                  This role has Discord&apos;s <strong>Administrator</strong> permission, so it
                  automatically has full access to every channel regardless of channel overwrites.
                </p>
              </div>
            </div>
          )}

          {!isAdminRole && canEdit && !channel.bot_can_manage && (
            <div className="rounded-xl bg-amber-950/50 border border-amber-600/40 p-3.5 text-xs text-amber-200">
              The bot needs <strong>View Channel + Manage Roles</strong> in this channel before you
              can edit overwrites from the dashboard.
            </div>
          )}

          {!isAdminRole && !canEdit && (
            <div className="rounded-xl bg-gray-800/80 border border-gray-700 p-3 text-xs text-gray-300">
              Viewing in read-only mode. Server Admins can modify channel overwrites here.
            </div>
          )}

          {/* 3-Way Overwrite Controls */}
          <div className="space-y-2">
            <div className="flex items-center justify-between text-xs text-gray-400 px-1">
              <span className="font-semibold uppercase tracking-wider">Channel Overwrite Rules</span>
              <span>Deny / Inherit / Allow</span>
            </div>
            <div className="divide-y divide-gray-800 rounded-xl border border-gray-800 bg-gray-950/50 overflow-hidden">
              {permList.map((perm) => {
                const state = stateForBit(allowBits, denyBits, perm.bit);
                const trace = traceByKey.get(perm.key);
                const currentlyGranted = isAdminRole || (liveEffectiveBits & perm.bit) !== 0n;
                return (
                  <div
                    key={perm.key}
                    className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-medium text-gray-100">{perm.label}</span>
                        <span
                          className={`text-[10px] px-1.5 py-0.5 rounded font-medium ${
                            trace?.prereqBlock
                              ? 'bg-amber-500/20 text-amber-200'
                              : currentlyGranted
                              ? 'bg-emerald-500/15 text-emerald-300'
                              : 'bg-gray-800 text-gray-400'
                          }`}
                        >
                          {trace?.prereqBlock
                            ? `Blocked (${trace.prereqBlock.missingLabel})`
                            : currentlyGranted
                            ? 'Active'
                            : 'Off'}
                        </span>
                      </div>
                      <p className="text-xs text-gray-400 mt-0.5">
                        {perm.desc}
                        {trace?.decidingFactor && (
                          <span className="text-gray-500"> · {trace.decidingFactor}</span>
                        )}
                      </p>
                    </div>
                    <div className="inline-flex rounded-lg border border-gray-700 bg-gray-900 p-0.5 shrink-0">
                      {[
                        {
                          val: 'deny',
                          label: '✕',
                          title: 'Explicitly Deny',
                          active: 'bg-red-600 text-white',
                        },
                        {
                          val: 'inherit',
                          label: '/',
                          title: 'Inherit from role / @everyone',
                          active: 'bg-gray-600 text-white',
                        },
                        {
                          val: 'allow',
                          label: '✓',
                          title: 'Explicitly Allow',
                          active: 'bg-emerald-600 text-white',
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
                          className={`w-8 h-7 rounded-md text-xs font-bold transition ${
                            state === opt.val
                              ? opt.active
                              : 'text-gray-400 hover:text-white hover:bg-gray-800'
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

        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 bg-gray-800/90 border-t border-gray-700">
          <div>
            {editable && access.has_explicit_overwrite && (
              <button
                type="button"
                disabled={saving}
                onClick={() => setConfirmReset(true)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-900 border border-gray-600 text-gray-200 hover:bg-gray-700 disabled:opacity-50"
              >
                <ArrowPathIcon className="h-3.5 w-3.5" />
                Reset Overwrite to Inherit
              </button>
            )}
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={saving}
              onClick={() => !saving && onClose()}
              className="px-3.5 py-2 rounded-lg text-sm font-medium bg-gray-700 text-gray-200 hover:bg-gray-600 disabled:opacity-50"
            >
              Close
            </button>
            {editable && (
              <button
                type="button"
                disabled={!isDirty || saving}
                onClick={handleSave}
                className="px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 text-white hover:bg-indigo-500 disabled:opacity-50 disabled:cursor-not-allowed"
              >
                {saving ? 'Saving...' : 'Save Overwrite'}
              </button>
            )}
          </div>
        </div>
      </div>
      </div>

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
