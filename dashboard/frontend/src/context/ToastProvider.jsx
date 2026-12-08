import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  CheckCircleIcon,
  ExclamationCircleIcon,
  ExclamationTriangleIcon,
  InformationCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { ToastContext } from './ToastContext';

const TOAST_SPRING = { type: 'spring', stiffness: 460, damping: 34, mass: 0.75 };

const STYLES = {
  success: {
    box: 'bg-sage-bg border-sage-border text-ink',
    icon: CheckCircleIcon,
    iconColor: 'text-sage-ink',
    bar: 'bg-sage-fill',
  },
  error: {
    box: 'bg-clay-bg border-clay-border text-ink',
    icon: ExclamationCircleIcon,
    iconColor: 'text-clay-ink',
    bar: 'bg-clay-fill',
  },
  warning: {
    box: 'bg-ochre-bg border-ochre-border text-ink',
    icon: ExclamationTriangleIcon,
    iconColor: 'text-ochre-ink',
    bar: 'bg-ochre-fill',
  },
  info: {
    box: 'bg-accent-soft border-accent-border text-ink',
    icon: InformationCircleIcon,
    iconColor: 'text-accent-ink',
    bar: 'bg-accent',
  },
};

function ToastItem({ item, onDismiss }) {
  const cfg = STYLES[item.type] || STYLES.info;
  const Icon = cfg.icon;
  const remainingRef = useRef(item.durationMs);
  const startedAtRef = useRef(0);
  const timerRef = useRef(null);
  const isHoveredRef = useRef(false);
  const isFocusedRef = useRef(false);

  const startTimer = useCallback(() => {
    if (!item.durationMs || item.durationMs <= 0) return;
    if (isHoveredRef.current || isFocusedRef.current) return;
    if (remainingRef.current <= 0) {
      onDismiss(item.id);
      return;
    }
    startedAtRef.current = Date.now();
    window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(() => {
      startedAtRef.current = 0;
      onDismiss(item.id);
    }, Math.max(0, remainingRef.current));
  }, [item.durationMs, item.id, onDismiss]);

  const pauseTimer = useCallback(() => {
    if (!item.durationMs || item.durationMs <= 0) return;
    window.clearTimeout(timerRef.current);
    timerRef.current = null;
    if (startedAtRef.current) {
      remainingRef.current = Math.max(
        0,
        remainingRef.current - (Date.now() - startedAtRef.current)
      );
      startedAtRef.current = 0;
    }
  }, [item.durationMs]);

  useEffect(() => {
    startTimer();
    return () => {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
      startedAtRef.current = 0;
    };
  }, [startTimer]);

  const isError = item.type === 'error';

  return (
    <motion.div
      layout
      initial={{ opacity: 0, y: 14, scale: 0.96 }}
      animate={{ opacity: 1, y: 0, scale: 1 }}
      exit={{ opacity: 0, x: 24, scale: 0.96 }}
      transition={TOAST_SPRING}
      role={isError ? 'alert' : 'status'}
      aria-live={isError ? 'assertive' : 'polite'}
      aria-atomic="true"
      onMouseEnter={() => {
        isHoveredRef.current = true;
        pauseTimer();
      }}
      onMouseLeave={(e) => {
        if (e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget)) return;
        isHoveredRef.current = false;
        startTimer();
      }}
      onFocus={() => {
        isFocusedRef.current = true;
        pauseTimer();
      }}
      onBlur={(e) => {
        if (e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget)) return;
        isFocusedRef.current = false;
        startTimer();
      }}
      className={`wlm-toast-item pointer-events-auto relative overflow-hidden rounded-xl border shadow-lg text-sm ${cfg.box}`}
    >
      <div className="flex items-start gap-2.5 px-3.5 py-3">
        <Icon className={`h-5 w-5 shrink-0 mt-0.5 ${cfg.iconColor}`} aria-hidden="true" />
        <div className="flex-1 min-w-0 space-y-1.5">
          <p className="leading-snug">{item.message}</p>
          {item.action?.label && typeof item.action?.onClick === 'function' && (
            <button
              type="button"
              onClick={() => {
                onDismiss(item.id);
                item.action.onClick();
              }}
              className="inline-flex items-center px-2.5 py-1 rounded-lg text-xs font-semibold bg-card/90 hover:bg-card border border-line text-accent-ink transition-colors"
            >
              {item.action.label}
            </button>
          )}
        </div>
        <button
          type="button"
          onClick={() => onDismiss(item.id)}
          className="text-ink-muted hover:text-ink p-0.5 rounded-md hover:bg-hover transition-colors"
          aria-label="Dismiss notification"
        >
          <XMarkIcon className="h-4 w-4" />
        </button>
      </div>
      {item.durationMs > 0 && (
        <div className="h-0.5 w-full bg-line/40 overflow-hidden" aria-hidden="true">
          <div
            className={`wlm-toast-bar h-full w-full ${cfg.bar}`}
            style={{ '--toast-duration': `${item.durationMs}ms` }}
          />
        </div>
      )}
    </motion.div>
  );
}

export function ToastProvider({ children }) {
  const [toasts, setToasts] = useState([]);

  const dismissToast = useCallback((id) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const addToast = useCallback((message, type = 'info', durationMs = 5500, action = null) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setToasts((prev) => [...prev.slice(-3), { id, message, type, durationMs, action }]);
    return id;
  }, []);

  const value = useMemo(
    () => ({
      toast: addToast,
      success: (msg, ms = 5000, action = null) => addToast(msg, 'success', ms, action),
      error: (msg, ms = 7500, action = null) => addToast(msg, 'error', ms, action),
      warning: (msg, ms = 6500, action = null) => addToast(msg, 'warning', ms, action),
      info: (msg, ms = 5500, action = null) => addToast(msg, 'info', ms, action),
      dismissToast,
    }),
    [addToast, dismissToast]
  );

  return (
    <ToastContext.Provider value={value}>
      {children}
      <div
        role="region"
        aria-label="Notifications"
        className="fixed bottom-4 right-4 z-[70] flex flex-col gap-2 max-w-sm w-[calc(100vw-2rem)] pointer-events-none"
      >
        <AnimatePresence mode="popLayout" initial={false}>
          {toasts.map((item) => (
            <ToastItem key={item.id} item={item} onDismiss={dismissToast} />
          ))}
        </AnimatePresence>
      </div>
    </ToastContext.Provider>
  );
}
