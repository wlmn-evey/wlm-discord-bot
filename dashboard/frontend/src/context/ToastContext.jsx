import React, { createContext, useCallback, useContext, useMemo, useState } from 'react';
import {
  CheckCircleIcon,
  ExclamationCircleIcon,
  ExclamationTriangleIcon,
  InformationCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';

const ToastContext = createContext(null);

const STYLES = {
  success: {
    box: 'bg-emerald-950/95 border-emerald-600/80 text-emerald-100',
    icon: CheckCircleIcon,
    iconColor: 'text-emerald-400',
  },
  error: {
    box: 'bg-red-950/95 border-red-600/80 text-red-100',
    icon: ExclamationCircleIcon,
    iconColor: 'text-red-400',
  },
  warning: {
    box: 'bg-amber-950/95 border-amber-600/80 text-amber-100',
    icon: ExclamationTriangleIcon,
    iconColor: 'text-amber-400',
  },
  info: {
    box: 'bg-indigo-950/95 border-indigo-600/80 text-indigo-100',
    icon: InformationCircleIcon,
    iconColor: 'text-indigo-400',
  },
};

export function ToastProvider({ children }) {
  const [toasts, setToasts] = useState([]);

  const dismissToast = useCallback((id) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const addToast = useCallback((message, type = 'info', durationMs = 5000) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setToasts((prev) => [...prev.slice(-4), { id, message, type }]);
    if (durationMs > 0) {
      window.setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, durationMs);
    }
    return id;
  }, []);

  const value = useMemo(
    () => ({
      toast: addToast,
      success: (msg, ms) => addToast(msg, 'success', ms),
      error: (msg, ms = 7000) => addToast(msg, 'error', ms),
      warning: (msg, ms = 6500) => addToast(msg, 'warning', ms),
      info: (msg, ms) => addToast(msg, 'info', ms),
      dismissToast,
    }),
    [addToast, dismissToast]
  );

  return (
    <ToastContext.Provider value={value}>
      {children}
      <div
        aria-live="polite"
        aria-atomic="false"
        className="fixed bottom-4 right-4 z-[70] flex flex-col gap-2 max-w-sm w-[calc(100vw-2rem)] pointer-events-none"
      >
        {toasts.map((item) => {
          const cfg = STYLES[item.type] || STYLES.info;
          const Icon = cfg.icon;
          return (
            <div
              key={item.id}
              role="status"
              className={`pointer-events-auto flex items-start gap-2.5 rounded-lg border px-3.5 py-3 shadow-xl backdrop-blur text-sm ${cfg.box}`}
            >
              <Icon className={`h-5 w-5 shrink-0 mt-0.5 ${cfg.iconColor}`} aria-hidden="true" />
              <p className="flex-1 leading-snug">{item.message}</p>
              <button
                type="button"
                onClick={() => dismissToast(item.id)}
                className="text-gray-400 hover:text-white p-0.5 rounded"
                aria-label="Dismiss notification"
              >
                <XMarkIcon className="h-4 w-4" />
              </button>
            </div>
          );
        })}
      </div>
    </ToastContext.Provider>
  );
}

export function useToast() {
  const ctx = useContext(ToastContext);
  if (!ctx) throw new Error('useToast must be used within a ToastProvider');
  return ctx;
}
