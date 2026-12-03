import React, { useEffect, useId, useRef } from 'react';
import { ExclamationTriangleIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { useModalEscape } from './modalStack';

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

  // Focus dialog container strictly on open transition so parent re-renders
  // (e.g. typing in controlled inputs or 30s status polls) never steal focus.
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

  // Layered Escape handling via refs; never closes underneath modals or while busy.
  useModalEscape(open, onCancel, busy);

  if (!open) return null;

  const confirmClasses =
    variant === 'danger'
      ? 'bg-red-600 hover:bg-red-500 text-white'
      : variant === 'warning'
        ? 'bg-amber-600 hover:bg-amber-500 text-white'
        : variant === 'success'
          ? 'bg-emerald-600 hover:bg-emerald-500 text-white'
          : 'bg-indigo-600 hover:bg-indigo-500 text-white';

  return (
    <div
      className="fixed inset-0 z-[60] flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
    >
      <div
        className="fixed inset-0 bg-black/70 backdrop-blur-xs"
        onClick={() => !busy && onCancel?.()}
        aria-hidden="true"
      />
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="relative z-10 w-full max-w-md rounded-xl bg-gray-800 border border-gray-700 shadow-2xl p-6 focus:outline-none"
      >
        <div className="flex items-start justify-between gap-3 mb-3">
          <div className="flex items-center gap-2.5">
            {(variant === 'danger' || variant === 'warning') && (
              <ExclamationTriangleIcon
                className={`h-6 w-6 shrink-0 ${variant === 'danger' ? 'text-red-400' : 'text-amber-400'}`}
                aria-hidden="true"
              />
            )}
            <h2 id={titleId} className="text-lg font-semibold text-white">
              {title}
            </h2>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onCancel?.()}
            className="text-gray-400 hover:text-white p-1 rounded disabled:opacity-50"
            aria-label="Close dialog"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        {description && <p className="text-sm text-gray-300 leading-relaxed mb-4">{description}</p>}
        {children && <div className="mb-4">{children}</div>}

        <div className="flex items-center justify-end gap-2.5 pt-2">
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onCancel?.()}
            className="px-4 py-2 rounded-lg text-sm font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 transition disabled:opacity-50"
          >
            {cancelLabel}
          </button>
          <button
            type="button"
            disabled={busy || confirmDisabled}
            onClick={onConfirm}
            className={`px-4 py-2 rounded-lg text-sm font-semibold transition disabled:opacity-50 ${confirmClasses}`}
          >
            {busy ? 'Working...' : confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}

export default ConfirmDialog;
