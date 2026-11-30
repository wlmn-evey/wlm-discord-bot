import React, { useEffect, useMemo, useState } from 'react';
import { XMarkIcon, ArrowPathIcon, ShieldExclamationIcon } from '@heroicons/react/24/outline';
import {
  TEXT_OVERWRITE_PERMS,
  VOICE_OVERWRITE_PERMS,
  channelKindIcon,
  parseBitfield,
  roleColorHex,
} from './permissionDefs';

function stateForBit(allowBits, denyBits, bit) {
  if ((allowBits & bit) !== 0n) return 'allow';
  if ((denyBits & bit) !== 0n) return 'deny';
  return 'inherit';
}

export default function ChannelOverwriteModal({
  open,
  channel,
  role,
  access,
  canEdit,
  onClose,
  onSave,
  onReset,
}) {
  const isVoiceLike = channel?.kind === 'voice' || channel?.kind === 'stage';
  const permList = isVoiceLike ? VOICE_OVERWRITE_PERMS : TEXT_OVERWRITE_PERMS;

  const initialAllow = useMemo(() => parseBitfield(access?.overwrite_allow), [access]);
  const initialDeny = useMemo(() => parseBitfield(access?.overwrite_deny), [access]);
  const effectiveBits = useMemo(() => parseBitfield(access?.effective_permissions), [access]);

  const [allowBits, setAllowBits] = useState(initialAllow);
  const [denyBits, setDenyBits] = useState(initialDeny);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setAllowBits(initialAllow);
    setDenyBits(initialDeny);
  }, [initialAllow, initialDeny, channel?.id, role?.id]);

  useEffect(() => {
    if (!open) return undefined;
    const onKey = (e) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, onClose]);

  if (!open || !channel || !role || !access) return null;

  const hex = roleColorHex(role.color);
  const isAdminRole = access.level === 'admin';
  const editable = Boolean(canEdit && channel.bot_can_manage && !isAdminRole);
  const isDirty = allowBits !== initialAllow || denyBits !== initialDeny;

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

  const handleSave = async () => {
    try {
      setSaving(true);
      await onSave(channel.id, role.id, allowBits.toString(), denyBits.toString());
      onClose();
    } finally {
      setSaving(false);
    }
  };

  const handleReset = async () => {
    try {
      setSaving(true);
      await onReset(channel.id, role.id);
      onClose();
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      aria-label={`Permissions for ${role.name} in ${channel.name}`}
    >
      <div className="fixed inset-0 bg-black/70" onClick={onClose} aria-hidden="true" />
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
              {access.has_explicit_overwrite ? ' · Has explicit channel overwrite' : ' · Currently inheriting'}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="text-gray-400 hover:text-white p-1 rounded-lg"
            aria-label="Close permission inspector"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-5 space-y-4">
          {/* Effective Access Summary */}
          <div className="rounded-xl bg-gray-800/70 border border-gray-700 p-3.5">
            <div className="text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2">
              Effective Access Right Now
            </div>
            <div className="flex flex-wrap gap-2 text-xs">
              <span
                className={`px-2.5 py-1 rounded-lg border font-medium ${
                  access.can_view
                    ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                    : 'bg-red-500/15 text-red-200 border-red-500/40'
                }`}
              >
                {access.can_view ? '✓ Can View Channel' : '✕ Hidden (Cannot View)'}
              </span>
              {isVoiceLike ? (
                <>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      access.can_connect
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {access.can_connect ? '✓ Can Connect' : '✕ Cannot Connect'}
                  </span>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      access.can_speak
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {access.can_speak ? '✓ Can Speak' : '✕ Cannot Speak'}
                  </span>
                </>
              ) : (
                <>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      access.can_send
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-amber-500/15 text-amber-200 border-amber-500/40'
                    }`}
                  >
                    {access.can_send ? '✓ Can Send Messages' : '✕ Read-Only / No Send'}
                  </span>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      access.can_read_history
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {access.can_read_history ? '✓ Read History' : '✕ No History'}
                  </span>
                  <span
                    className={`px-2.5 py-1 rounded-lg border font-medium ${
                      access.can_react
                        ? 'bg-emerald-500/15 text-emerald-200 border-emerald-500/40'
                        : 'bg-gray-800 text-gray-400 border-gray-700'
                    }`}
                  >
                    {access.can_react ? '✓ Reactions' : '✕ No Reactions'}
                  </span>
                </>
              )}
            </div>
          </div>

          {isAdminRole && (
            <div className="rounded-xl bg-purple-950/50 border border-purple-500/40 p-3.5 text-xs text-purple-200 flex items-start gap-2.5">
              <ShieldExclamationIcon className="h-5 w-5 text-purple-300 shrink-0 mt-0.5" />
              <div>
                <p className="font-semibold">Administrator Bypass</p>
                <p className="text-purple-200/80 mt-0.5">
                  This role has Discord&apos;s <strong>Administrator</strong> permission, so it automatically
                  has full access to every channel regardless of channel overwrites.
                </p>
              </div>
            </div>
          )}

          {!isAdminRole && canEdit && !channel.bot_can_manage && (
            <div className="rounded-xl bg-amber-950/50 border border-amber-600/40 p-3.5 text-xs text-amber-200">
              The bot needs <strong>View Channel + Manage Roles</strong> in this channel before you can
              edit overwrites from the dashboard.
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
                const currentlyGranted = isAdminRole || (effectiveBits & perm.bit) !== 0n;
                return (
                  <div
                    key={perm.key}
                    className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="text-sm font-medium text-gray-100">{perm.label}</span>
                        <span
                          className={`text-[10px] px-1.5 py-0.5 rounded font-medium ${
                            currentlyGranted
                              ? 'bg-emerald-500/15 text-emerald-300'
                              : 'bg-gray-800 text-gray-400'
                          }`}
                        >
                          {currentlyGranted ? 'Active' : 'Off'}
                        </span>
                      </div>
                      <p className="text-xs text-gray-400 mt-0.5">{perm.desc}</p>
                    </div>
                    <div className="inline-flex rounded-lg border border-gray-700 bg-gray-900 p-0.5 shrink-0">
                      {[
                        { val: 'deny', label: '✕', title: 'Explicitly Deny', active: 'bg-red-600 text-white' },
                        { val: 'inherit', label: '/', title: 'Inherit from role / @everyone', active: 'bg-gray-600 text-white' },
                        { val: 'allow', label: '✓', title: 'Explicitly Allow', active: 'bg-emerald-600 text-white' },
                      ].map((opt) => (
                        <button
                          key={opt.val}
                          type="button"
                          disabled={!editable || saving}
                          onClick={() => setPermState(perm.bit, opt.val)}
                          title={opt.title}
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
                onClick={handleReset}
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
              onClick={onClose}
              className="px-3.5 py-2 rounded-lg text-sm font-medium bg-gray-700 text-gray-200 hover:bg-gray-600"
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
  );
}
