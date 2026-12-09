import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  CheckCircleIcon,
  DocumentDuplicateIcon,
  ExclamationTriangleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import StepUpConfirmModal from '../StepUpConfirmModal';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import {
  DISCORD_PERMS,
  parseBitfield,
  parseRoleColorHex,
  roleColorHex,
} from './permissionDefs';

const MODAL_SPRING = { type: 'spring', stiffness: 480, damping: 35, mass: 0.75 };

function defaultCloneRoleName(sourceName) {
  const clean = String(sourceName || '').trim();
  if (!clean) return 'Role (Copy)';
  const suffix = ' (Copy)';
  const maxBase = 100 - suffix.length;
  return `${Array.from(clean).slice(0, maxBase).join('').trimEnd()}${suffix}`;
}

function buildPositionOptions(roles, botTopPosition, actorTopPosition, actorUnrestricted) {
  const ceilingCandidates = [];
  if (typeof botTopPosition === 'number') ceilingCandidates.push(botTopPosition);
  if (!actorUnrestricted && typeof actorTopPosition === 'number') {
    ceilingCandidates.push(actorTopPosition);
  }
  if (ceilingCandidates.length === 0) return [];
  const maxPos = Math.min(...ceilingCandidates) - 1;
  if (maxPos < 1) return [];

  const roleByPos = new Map();
  for (const r of roles) {
    if (!r.is_everyone && !roleByPos.has(r.position)) {
      roleByPos.set(r.position, r.name);
    }
  }

  const options = [];
  for (let pos = maxPos; pos >= 1; pos -= 1) {
    const neighbor = roleByPos.get(pos);
    options.push({
      value: pos,
      label: neighbor ? `Position #${pos} (near @${neighbor})` : `Position #${pos}`,
    });
  }
  return options;
}

export default function RoleCloneModal({
  open,
  sourceRole = null,
  roles = [],
  botTopPosition = null,
  actorTopPosition = null,
  actorUnrestricted = false,
  onClose,
  onClone,
}) {
  const dialogRef = useRef(null);
  const titleId = useId();

  const [name, setName] = useState('');
  const [colorInt, setColorInt] = useState(0);
  const [colorInput, setColorInput] = useState('');
  const [hoist, setHoist] = useState(false);
  const [mentionable, setMentionable] = useState(false);
  const [position, setPosition] = useState('');
  const [copyOverwrites, setCopyOverwrites] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(null);
  const [confirmAdminOpen, setConfirmAdminOpen] = useState(false);
  const [resultReport, setResultReport] = useState(null);

  useEffect(() => {
    if (!open || !sourceRole) return;
    setName(defaultCloneRoleName(sourceRole.name));
    const col = Number(sourceRole.color || 0);
    setColorInt(col);
    setColorInput(roleColorHex(col) || '');
    setHoist(Boolean(sourceRole.hoist));
    setMentionable(Boolean(sourceRole.mentionable));
    setPosition('');
    setCopyOverwrites(false);
    setSaving(false);
    setError(null);
    setConfirmAdminOpen(false);
    setResultReport(null);
  }, [open, sourceRole]);

  useFocusTrap(dialogRef, open);
  useModalEscape(open, onClose, saving);

  const positionOptions = useMemo(
    () => buildPositionOptions(roles, botTopPosition, actorTopPosition, actorUnrestricted),
    [roles, botTopPosition, actorTopPosition, actorUnrestricted]
  );

  const sourceHasAdmin = useMemo(() => {
    if (!sourceRole) return false;
    return (parseBitfield(sourceRole.permissions) & DISCORD_PERMS.ADMINISTRATOR) !== 0n;
  }, [sourceRole]);

  const overwriteCount = Number(sourceRole?.channel_overwrite_count || 0);
  const activeHex = colorInt ? roleColorHex(colorInt) : null;

  const validateAndBuildPayload = () => {
    const trimmed = name.trim();
    if (!trimmed) {
      setError('Enter a name for the cloned role.');
      return null;
    }
    if (Array.from(trimmed).length > 100) {
      setError('Role name must be 100 characters or fewer.');
      return null;
    }
    if (trimmed.toLowerCase() === '@everyone') {
      setError('Role name cannot be @everyone.');
      return null;
    }
    if (colorInput.trim() && parseRoleColorHex(colorInput) === null) {
      setError('Enter a valid 6-digit hex color like #1f7a82 or click Clear.');
      return null;
    }
    const payload = {
      name: trimmed,
      color: colorInt,
      hoist,
      mentionable,
      copy_overwrites: copyOverwrites,
    };
    if (position !== '') {
      payload.position = Number(position);
    }
    return payload;
  };

  const executeClone = async (confirmAdministrator, stepUpToken = null) => {
    const payload = validateAndBuildPayload();
    if (!payload || !sourceRole) return;
    if (confirmAdministrator) {
      payload.confirm_administrator = true;
    }
    try {
      setSaving(true);
      setError(null);
      const res = stepUpToken
        ? await onClone?.(sourceRole.id, payload, { stepUpToken })
        : await onClone?.(sourceRole.id, payload);
      setConfirmAdminOpen(false);
      const hasWarnings =
        Boolean(res?.position_warning) ||
        (Array.isArray(res?.overwrite_failures) && res.overwrite_failures.length > 0);
      if (hasWarnings) {
        setResultReport(res);
      } else {
        onClose?.();
      }
    } catch (err) {
      if (err?.code === 'step_up_invalid' || err?.code === 'step_up_required') {
        throw err;
      }
      setConfirmAdminOpen(false);
      setError(err?.message || 'Could not clone role.');
    } finally {
      setSaving(false);
    }
  };

  const handleSubmit = (e) => {
    e.preventDefault();
    const payload = validateAndBuildPayload();
    if (!payload) return;
    if (sourceHasAdmin) {
      setConfirmAdminOpen(true);
      return;
    }
    executeClone(false);
  };

  return (
    <>
      <ModalPortal>
        <AnimatePresence>
          {open && sourceRole && (
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-4"
            role="dialog"
            aria-modal="true"
            aria-labelledby={titleId}
          >
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              className="fixed inset-0 backdrop-blur-[2px]"
              style={{ backgroundColor: 'var(--scrim)' }}
              onClick={() => !saving && onClose?.()}
              aria-hidden="true"
            />
            <motion.div
              ref={dialogRef}
              tabIndex={-1}
              initial={{ opacity: 0, scale: 0.96, y: 8 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.97, y: 6 }}
              transition={MODAL_SPRING}
              className="wlm-popover relative z-10 w-full max-w-lg rounded-2xl overflow-hidden focus:outline-none"
            >
              <div className="px-6 py-4 border-b border-line bg-inset/50 flex items-start justify-between gap-3">
                <div className="flex items-center gap-2.5 min-w-0">
                  <span className="p-2 rounded-xl bg-accent-soft text-accent-ink border border-accent-border shrink-0">
                    <DocumentDuplicateIcon className="h-5 w-5" aria-hidden="true" />
                  </span>
                  <div className="min-w-0">
                    <h2 id={titleId} className="font-display text-base font-bold text-ink truncate">
                      Clone @{sourceRole.name}
                    </h2>
                    <p className="text-xs text-ink-muted">
                      Copies all {sourceRole.permission_count ?? 0} base permissions into a new
                      Discord role.
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  disabled={saving}
                  onClick={() => !saving && onClose?.()}
                  aria-label="Close clone dialog"
                  className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
                >
                  <XMarkIcon className="h-5 w-5" aria-hidden="true" />
                </button>
              </div>

              {resultReport ? (
                <div className="p-6 space-y-4">
                  <div className="rounded-xl bg-sage-bg border border-sage-border px-4 py-3 text-xs text-sage-ink flex items-start gap-2.5">
                    <CheckCircleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    <div>
                      <p className="font-semibold">
                        Cloned role @{resultReport.role?.name} was created
                      </p>
                      <p className="mt-0.5">
                        Copied <strong>{resultReport.overwrites_copied}</strong> channel overwrite(s)
                        {resultReport.overwrites_skipped > 0
                          ? `, skipped ${resultReport.overwrites_skipped}`
                          : ''}
                        .
                      </p>
                    </div>
                  </div>

                  {resultReport.position_warning && (
                    <div className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-xs text-ochre-ink">
                      {resultReport.position_warning}
                    </div>
                  )}

                  {resultReport.overwrite_failures?.length > 0 && (
                    <div className="space-y-2">
                      <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ochre-ink">
                        Skipped or Failed Channel Overwrites ({resultReport.overwrite_failures.length})
                      </p>
                      <div className="wlm-ledger rounded-xl max-h-48 overflow-y-auto divide-y divide-line bg-card">
                        {resultReport.overwrite_failures.map((item) => (
                          <div
                            key={`${item.channel_id}-${item.reason}`}
                            className="px-3.5 py-2 text-xs"
                          >
                            <span className="font-semibold text-ink">#{item.channel_name}</span>
                            <span className="block text-[11px] text-ink-muted mt-0.5">
                              {item.reason}
                            </span>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}

                  <div className="flex justify-end pt-2">
                    <button
                      type="button"
                      onClick={() => onClose?.()}
                      className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                    >
                      Done
                    </button>
                  </div>
                </div>
              ) : (
                <form onSubmit={handleSubmit} className="p-6 space-y-4">
                  {error && (
                    <div
                      role="alert"
                      className="rounded-xl bg-clay-bg border border-clay-border px-3.5 py-2.5 text-xs text-clay-ink flex items-start gap-2"
                    >
                      <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                      <span>{error}</span>
                    </div>
                  )}

                  <div>
                    <label
                      htmlFor="clone-role-name"
                      className="block text-xs font-semibold text-ink mb-1.5"
                    >
                      New Role Name
                    </label>
                    <input
                      id="clone-role-name"
                      type="text"
                      value={name}
                      maxLength={200}
                      onChange={(e) => {
                        setName(e.target.value);
                        if (error) setError(null);
                      }}
                      className="w-full px-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                    />
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <label
                      htmlFor="clone-role-color-hex"
                      className="text-xs font-semibold text-ink"
                    >
                      Role Color
                    </label>
                    <div className="flex items-center gap-2">
                      <input
                        type="color"
                        aria-label="Pick cloned role color"
                        value={activeHex || '#1f7a82'}
                        onChange={(e) => {
                          const parsed = parseRoleColorHex(e.target.value);
                          if (parsed !== null) {
                            setColorInt(parsed);
                            setColorInput(roleColorHex(parsed) || '');
                          }
                        }}
                        className="h-8 w-9 rounded-md border border-line-strong bg-card cursor-pointer p-0.5"
                      />
                      <input
                        id="clone-role-color-hex"
                        type="text"
                        value={colorInput}
                        onChange={(e) => {
                          setColorInput(e.target.value);
                          const parsed = parseRoleColorHex(e.target.value);
                          if (parsed !== null) {
                            setColorInt(parsed);
                            setError(null);
                          }
                        }}
                        placeholder="Default (none)"
                        className="w-32 px-2.5 py-1.5 rounded-lg bg-card border border-line-strong font-mono text-xs text-ink placeholder:text-ink-muted"
                      />
                      <button
                        type="button"
                        onClick={() => {
                          setColorInt(0);
                          setColorInput('');
                        }}
                        className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-inset hover:bg-hover text-ink-secondary border border-line"
                      >
                        Clear
                      </button>
                    </div>
                  </div>

                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                    <label className="flex items-center gap-2 p-2.5 rounded-lg bg-canvas border border-line text-xs text-ink cursor-pointer">
                      <input
                        type="checkbox"
                        checked={hoist}
                        onChange={(e) => setHoist(e.target.checked)}
                        className="rounded border-line-strong accent-accent"
                      />
                      Hoist in member list
                    </label>
                    <label className="flex items-center gap-2 p-2.5 rounded-lg bg-canvas border border-line text-xs text-ink cursor-pointer">
                      <input
                        type="checkbox"
                        checked={mentionable}
                        onChange={(e) => setMentionable(e.target.checked)}
                        className="rounded border-line-strong accent-accent"
                      />
                      Mentionable by anyone
                    </label>
                  </div>

                  {positionOptions.length > 0 && (
                    <div>
                      <label
                        htmlFor="clone-role-position"
                        className="block text-xs font-semibold text-ink mb-1.5"
                      >
                        Initial Hierarchy Position (Optional)
                      </label>
                      <select
                        id="clone-role-position"
                        value={position}
                        onChange={(e) => setPosition(e.target.value)}
                        className="w-full px-3 py-2 rounded-lg bg-card border border-line-strong text-xs text-ink"
                      >
                        <option value="">Default (lowest manageable position)</option>
                        {positionOptions.map((opt) => (
                          <option key={opt.value} value={String(opt.value)}>
                            {opt.label}
                          </option>
                        ))}
                      </select>
                    </div>
                  )}

                  <label
                    className={`flex items-start gap-2.5 p-3 rounded-xl border text-xs ${
                      overwriteCount > 0
                        ? 'bg-accent-soft/45 border-accent-border cursor-pointer'
                        : 'bg-inset/45 border-line opacity-65 cursor-not-allowed'
                    }`}
                  >
                    <input
                      type="checkbox"
                      checked={copyOverwrites}
                      disabled={overwriteCount === 0}
                      onChange={(e) => setCopyOverwrites(e.target.checked)}
                      className="mt-0.5 rounded border-line-strong accent-accent"
                    />
                    <span>
                      <span className="block font-semibold text-ink">
                        Copy channel permission overwrites ({overwriteCount})
                      </span>
                      <span className="block text-[11px] text-ink-muted mt-0.5">
                        {overwriteCount > 0
                          ? 'Duplicates explicit role overwrites across viewable channels and categories where both you and the bot hold permission.'
                          : 'This role has no explicit channel permission overwrites to copy.'}
                      </span>
                    </span>
                  </label>

                  <div className="flex items-center justify-end gap-2.5 pt-2">
                    <button
                      type="button"
                      disabled={saving}
                      onClick={() => onClose?.()}
                      className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
                    >
                      Cancel
                    </button>
                    <button
                      type="submit"
                      disabled={saving}
                      className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                    >
                      {saving ? 'Cloning...' : 'Clone Role'}
                    </button>
                  </div>
                </form>
              )}
            </motion.div>
          </div>
        )}
        </AnimatePresence>
      </ModalPortal>

      <StepUpConfirmModal
        open={confirmAdminOpen}
        actionType="role_grant_administrator"
        targetId={sourceRole ? `clone:${sourceRole.id}` : ''}
        variant="danger"
        title="Clone role with Administrator?"
        description={`@${sourceRole?.name || 'This role'} holds Administrator. Cloning it creates a second role with full server control that bypasses all channel deny overwrites.`}
        consequences={[
          'The cloned role inherits full Discord Administrator permissions immediately.',
          'Anyone assigned the cloned role will bypass all channel-level deny overwrites.',
        ]}
        confirmLabel="Confirm & Clone Role"
        cancelLabel="Cancel"
        busy={saving}
        onConfirm={(token) => executeClone(true, token)}
        onCancel={() => setConfirmAdminOpen(false)}
      />
    </>
  );
}
