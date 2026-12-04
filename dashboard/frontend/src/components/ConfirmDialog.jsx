import React, { useEffect, useId, useRef } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { ExclamationTriangleIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { useModalEscape } from './modalStack';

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
  const dialogRef = useRef(null);
  const titleId = useId();

  useEffect(() => {
    if (!open) return undefined;
    const prevFocus = document.activeElement;
    dialogRef.current?.focus();
    return () => {
      if (prevFocus && typeof prevFocus.focus === 'function') {
        prevFocus.focus();
      }
    };
  }, [open]);

  useModalEscape(open, onCancel, busy);

  const confirmClasses =
    variant === 'danger'
      ? 'bg-clay-fill hover:opacity-90 text-on-accent'
      : variant === 'warning'
        ? 'bg-ochre-fill hover:opacity-90 text-on-accent'
        : variant === 'success'
          ? 'bg-sage-fill hover:opacity-90 text-on-accent'
          : 'bg-accent hover:bg-accent-hover text-on-accent';

  return (
    <AnimatePresence>
      {open && (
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
            transition={{ duration: 0.16 }}
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={() => !busy && onCancel?.()}
            aria-hidden="true"
          />
          <motion.div
            ref={dialogRef}
            tabIndex={-1}
            initial={{ opacity: 0, scale: 0.96, y: 8 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: 6 }}
            transition={MODAL_SPRING}
            className="wlm-popover relative z-10 w-full max-w-md rounded-2xl p-6 focus:outline-none"
          >
            <div className="flex items-start justify-between gap-3 mb-3">
              <div className="flex items-center gap-2.5">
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
                className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-50"
                aria-label="Close dialog"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            {description && (
              <p className="text-sm text-ink-secondary leading-relaxed mb-4">{description}</p>
            )}
            {children && <div className="mb-4">{children}</div>}

            <div className="flex items-center justify-end gap-2.5 pt-2">
              <button
                type="button"
                disabled={busy}
                onClick={() => !busy && onCancel?.()}
                className="wlm-pressable px-4 py-2 rounded-xl text-sm font-medium bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                {cancelLabel}
              </button>
              <button
                type="button"
                disabled={busy || confirmDisabled}
                onClick={onConfirm}
                className={`wlm-pressable px-4 py-2 rounded-xl text-sm font-semibold disabled:opacity-50 ${confirmClasses}`}
              >
                {busy ? 'Working...' : confirmLabel}
              </button>
            </div>
          </motion.div>
        </div>
      )}
    </AnimatePresence>
  );
}

export default ConfirmDialog;
