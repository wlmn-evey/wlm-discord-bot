import React, { useEffect, useId, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { LockClosedIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { usePreferences } from '../../context/PreferencesContext';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { useModalEscape } from '../modalStack';
import ModalPortal from '../ModalPortal';

function ChannelCloneModal({
  open,
  sourceChannel,
  categories = [],
  canSyncPermissions = false,
  busy = false,
  onClose,
  onClone,
}) {
  const { isCalmMotion } = usePreferences();
  const dialogRef = useRef(null);
  const titleId = useId();
  useFocusTrap(dialogRef, open);
  useModalEscape(open, onClose, busy);

  const [name, setName] = useState('');
  const [parentId, setParentId] = useState('');
  const [copyPermissions, setCopyPermissions] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (!open || !sourceChannel) return;
    const baseName = Array.from(sourceChannel.name || '').slice(0, 95).join('');
    const defaultName = `${baseName}-copy`;
    setName(defaultName);
    setParentId(sourceChannel.parent_id || '');
    setCopyPermissions(false);
    setError('');
  }, [open, sourceChannel]);

  const isSourceLocked = Boolean(sourceChannel?.lock_status);
  const canCopyPerms = canSyncPermissions && !isSourceLocked;

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (!sourceChannel) return;
    const trimmed = name.trim();
    if (!trimmed) {
      setError('Enter a name for the cloned channel.');
      return;
    }
    if (Array.from(trimmed).length > 100) {
      setError('Channel name cannot exceed 100 characters.');
      return;
    }
    setError('');
    await onClone(sourceChannel.id, {
      name: trimmed,
      parent_id: parentId || null,
      copy_permissions: Boolean(copyPermissions && canCopyPerms),
    });
  };

  return (
    <ModalPortal>
      <AnimatePresence>
        {open && sourceChannel && (
        <div
          className="fixed inset-0 z-[60] flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
        >
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: isCalmMotion ? 0.05 : 0.16 }}
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={() => !busy && onClose?.()}
            aria-hidden="true"
          />
          <motion.div
            ref={dialogRef}
            tabIndex={-1}
            initial={isCalmMotion ? { opacity: 0 } : { opacity: 0, scale: 0.96, y: 8 }}
            animate={isCalmMotion ? { opacity: 1 } : { opacity: 1, scale: 1, y: 0 }}
            exit={isCalmMotion ? { opacity: 0 } : { opacity: 0, scale: 0.97, y: 6 }}
            transition={{ duration: isCalmMotion ? 0.06 : 0.2 }}
            className="wlm-popover relative z-10 w-full max-w-md rounded-2xl p-6 focus:outline-none"
          >
            <div className="flex items-start justify-between gap-3 mb-4">
              <div>
                <h2 id={titleId} className="font-display text-lg font-bold text-ink">
                  Clone #{sourceChannel.name}
                </h2>
                <p className="text-xs text-ink-muted mt-0.5">
                  Copies type, topic, slowmode, voice settings, and forum tags into a brand new channel.
                </p>
              </div>
              <button
                type="button"
                disabled={busy}
                onClick={() => !busy && onClose?.()}
                aria-label="Close clone dialog"
                className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
              >
                <XMarkIcon className="h-5 w-5" aria-hidden="true" />
              </button>
            </div>

            <form onSubmit={handleSubmit} className="space-y-4">
              <div>
                <label htmlFor="clone-channel-name" className="block text-xs font-medium text-ink-secondary mb-1">
                  New Channel Name
                </label>
                <input
                  id="clone-channel-name"
                  type="text"
                  required
                  maxLength={200}
                  disabled={busy}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                />
              </div>

              <div>
                <label htmlFor="clone-channel-parent" className="block text-xs font-medium text-ink-secondary mb-1">
                  Target Category
                </label>
                <select
                  id="clone-channel-parent"
                  disabled={busy}
                  value={parentId}
                  onChange={(e) => setParentId(e.target.value)}
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                >
                  <option value="">Uncategorized (Top-Level)</option>
                  {categories.map((g) => (
                    <option key={g.category.id} value={g.category.id}>
                      {g.category.name}
                    </option>
                  ))}
                </select>
              </div>

              <label
                className={`flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5 ${
                  canCopyPerms ? 'cursor-pointer' : 'opacity-65 cursor-not-allowed'
                }`}
              >
                <div>
                  <p className="text-xs font-semibold text-ink">Copy permission overwrites</p>
                  <p className="text-xs text-ink-muted">
                    {isSourceLocked
                      ? 'Unavailable while source channel has an active /lock.'
                      : !canSyncPermissions
                        ? 'Manage Roles permission is required to copy permission overwrites.'
                        : 'Duplicates all role and member overwrites from the source channel.'}
                  </p>
                </div>
                <input
                  type="checkbox"
                  disabled={busy || !canCopyPerms}
                  checked={Boolean(copyPermissions && canCopyPerms)}
                  onChange={(e) => setCopyPermissions(e.target.checked)}
                  className="h-4 w-4 rounded border-line-strong text-accent"
                />
              </label>

              {isSourceLocked && (
                <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3 flex items-start gap-2 text-xs text-ochre-ink">
                  <LockClosedIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <span>
                    This channel has an active /lock. You can still clone its settings with permission copying turned off.
                  </span>
                </div>
              )}

              {error && (
                <p className="text-xs text-clay-ink bg-clay-bg border border-clay-border rounded-xl px-3 py-2">
                  {error}
                </p>
              )}

              <div className="flex items-center justify-end gap-2 pt-2 border-t border-line">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="wlm-pressable px-4 py-2 rounded-xl text-sm font-medium bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable px-4 py-2 rounded-xl text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  {busy ? 'Cloning...' : 'Clone Channel'}
                </button>
              </div>
            </form>
          </motion.div>
        </div>
      )}
      </AnimatePresence>
    </ModalPortal>
  );
}

export default ChannelCloneModal;
