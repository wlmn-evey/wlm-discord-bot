import React, { useId, useRef } from 'react';
import { motion } from 'motion/react';
import { usePreferences } from '../context/PreferencesContext';
import { ExclamationTriangleIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { useModalEscape } from './modalStack';
import { useFocusTrap } from '../hooks/useFocusTrap';
import ModalPortal from './ModalPortal';

const MODAL_SPRING = { type: 'spring', stiffness: 480, damping: 35, mass: 0.75 };

function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel = 'Confirm',
  cancelLabel = 'Cancel',
  variant = 'primary',
  busy = false,
  confirmDisabled = false,
  onConfirm,
  onCancel,
  children,
}) {
  const { isCalmMotion } = usePreferences();
  const dialogRef = useRef(null);
  const titleId = useId();
  const descriptionId = useId();

  useFocusTrap(dialogRef, open);
  useModalEscape(open, onCancel, busy);

  // Remove live actions immediately when the focus trap is released.
  // An exiting dialog could still accept clicks after cancellation.
  if (!open) return null;

  const confirmClasses =
    variant === 'danger'
      ? 'bg-clay-fill hover:opacity-90 text-on-accent'
      : variant === 'warning'
        ? 'bg-ochre-fill hover:opacity-90 text-on-accent'
        : variant === 'success'
          ? 'bg-sage-fill hover:opacity-90 text-on-accent'
          : 'bg-accent hover:bg-accent-hover text-on-accent';

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[60] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={description ? descriptionId : undefined}
      >
        <motion.div
          initial={isCalmMotion ? false : { opacity: 0 }}
          animate={{ opacity: 1 }}
          transition={{ duration: 0.16 }}
          className="fixed inset-0 backdrop-blur-[2px]"
          style={{ backgroundColor: 'var(--scrim)' }}
          onClick={() => !busy && onCancel?.()}
          aria-hidden="true"
        />
        <motion.div
          ref={dialogRef}
          tabIndex={-1}
          initial={isCalmMotion ? false : { opacity: 0, scale: 0.96, y: 8 }}
          animate={{ opacity: 1, scale: 1, y: 0 }}
          transition={MODAL_SPRING}
          className="wlm-popover relative z-10 w-full min-w-0 max-w-md max-h-[calc(100dvh-2rem)] overflow-y-auto overscroll-contain [overflow-wrap:anywhere] rounded-2xl p-4 sm:p-6 focus:outline-none"
        >
          <div className="flex items-start justify-between gap-3 mb-3">
            <div className="flex min-w-0 items-center gap-2.5">
              {(variant === 'danger' || variant === 'warning') && (
                <span
                  className={`p-2 rounded-xl border shrink-0 ${
                    variant === 'danger'
                      ? 'bg-clay-bg border-clay-border text-clay-ink'
                      : 'bg-ochre-bg border-ochre-border text-ochre-ink'
                  }`}
                >
                  <ExclamationTriangleIcon className="h-5 w-5" aria-hidden="true" />
                </span>
              )}
              <h2 id={titleId} className="font-display text-lg font-semibold text-ink">
                {title}
              </h2>
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onCancel?.()}
              className="wlm-pressable flex min-h-11 min-w-11 shrink-0 items-center justify-center text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-50"
              aria-label="Close dialog"
            >
              <XMarkIcon className="h-5 w-5" />
            </button>
          </div>

          {description && (
            <p id={descriptionId} className="text-sm text-ink-secondary leading-relaxed mb-4">{description}</p>
          )}
          {children && <div className="mb-4">{children}</div>}

          <div className="flex flex-wrap items-center justify-end gap-2.5 pt-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onCancel?.()}
              className="wlm-pressable max-w-full min-h-11 whitespace-normal px-4 py-2 rounded-xl text-sm font-medium bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
            >
              {cancelLabel}
            </button>
            <button
              type="button"
              disabled={busy || confirmDisabled}
              onClick={onConfirm}
              className={`wlm-pressable max-w-full min-h-11 whitespace-normal px-4 py-2 rounded-xl text-sm font-semibold disabled:opacity-50 ${confirmClasses}`}
            >
              {busy ? 'Working...' : confirmLabel}
            </button>
          </div>
        </motion.div>
      </div>
    </ModalPortal>
  );
}

export default ConfirmDialog;
