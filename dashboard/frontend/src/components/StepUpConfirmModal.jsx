import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  ArrowPathIcon,
  ClockIcon,
  ExclamationTriangleIcon,
  ShieldCheckIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useModalEscape } from './modalStack';
import { useFocusTrap } from '../hooks/useFocusTrap';
import ModalPortal from './ModalPortal';

export const STEP_UP_HEADER_NAME = 'X-WLM-Step-Up-Token';

const MODAL_SPRING = { type: 'spring', stiffness: 480, damping: 35, mass: 0.75 };

function formatCountdown(totalSeconds) {
  const safe = Math.max(0, Math.floor(totalSeconds));
  const mins = Math.floor(safe / 60);
  const secs = safe % 60;
  if (mins > 0) {
    return `${mins}m ${String(secs).padStart(2, '0')}s`;
  }
  return `${secs}s`;
}

/**
 * Reusable Step-Up Re-Confirmation dialog for high-impact destructive admin mutations.
 *
 * Automatically requests a short-lived, single-use confirmation token via
 * `POST /api/admin/step-up/request` bound to `(guild_id, actor_user_id, action_type, target_id)`,
 * tracks expiry cleanly without rendering the raw secret token in the DOM, and passes the token
 * to `onConfirm(token)` so callers attach it via the `X-WLM-Step-Up-Token` HTTP header.
 */
function StepUpConfirmModal({
  open,
  actionType,
  targetId,
  title,
  description,
  consequences = [],
  confirmLabel = 'Confirm Action',
  cancelLabel = 'Cancel',
  variant = 'danger',
  busy = false,
  confirmDisabled = false,
  requireTypedPhrase = '',
  typedPhraseLabel = '',
  onConfirm,
  onCancel,
  children,
}) {
  const dialogRef = useRef(null);
  const titleId = useId();
  const typedInputId = useId();
  const abortRef = useRef(null);

  const [challengeToken, setChallengeToken] = useState(null);
  const [deadlineMs, setDeadlineMs] = useState(null);
  const [remainingSeconds, setRemainingSeconds] = useState(0);
  const [requesting, setRequesting] = useState(false);
  const [challengeError, setChallengeError] = useState(null);
  const [typedInput, setTypedInput] = useState('');

  useFocusTrap(dialogRef, open);
  useModalEscape(open, onCancel, busy);

  const requestChallenge = useCallback(async () => {
    if (!open || !actionType || !targetId) return;
    if (abortRef.current) {
      abortRef.current.abort();
    }
    const controller = new AbortController();
    abortRef.current = controller;

    setRequesting(true);
    setChallengeError(null);
    setChallengeToken(null);
    setDeadlineMs(null);
    setRemainingSeconds(0);

    try {
      const res = await apiFetch('/api/admin/step-up/request', {
        method: 'POST',
        body: JSON.stringify({
          action_type: actionType,
          target_id: String(targetId),
        }),
        signal: controller.signal,
      });
      if (controller.signal.aborted) return;

      const rawToken =
        typeof res?.confirmation_token === 'string' ? res.confirmation_token.trim() : '';
      if (!rawToken) {
        setChallengeError(
          'The server did not return a valid confirmation challenge. Please try again.'
        );
        return;
      }

      const ttlSeconds = Number(res?.ttl_seconds);
      const parsedExpiry = res?.expires_at ? Date.parse(res.expires_at) : Number.NaN;
      const effectiveSeconds =
        Number.isFinite(ttlSeconds) && ttlSeconds > 0
          ? Math.floor(ttlSeconds)
          : Number.isFinite(parsedExpiry)
            ? Math.max(1, Math.ceil((parsedExpiry - Date.now()) / 1000))
            : 300;

      const nextDeadline = Date.now() + effectiveSeconds * 1000;
      setChallengeToken(rawToken);
      setDeadlineMs(nextDeadline);
      setRemainingSeconds(effectiveSeconds);
    } catch (err) {
      if (isAbortError(err) || controller.signal.aborted) return;
      setChallengeError(
        err?.message || 'Could not start step-up confirmation. Please try again.'
      );
    } finally {
      if (!controller.signal.aborted) {
        setRequesting(false);
      }
    }
  }, [open, actionType, targetId]);

  useEffect(() => {
    if (!open) {
      if (abortRef.current) {
        abortRef.current.abort();
        abortRef.current = null;
      }
      setChallengeToken(null);
      setDeadlineMs(null);
      setRemainingSeconds(0);
      setRequesting(false);
      setChallengeError(null);
      setTypedInput('');
      return;
    }

    setTypedInput('');
    requestChallenge();

    return () => {
      if (abortRef.current) {
        abortRef.current.abort();
        abortRef.current = null;
      }
    };
  }, [open, requestChallenge]);

  useEffect(() => {
    if (!open || !deadlineMs) return undefined;

    const updateRemaining = () => {
      const secs = Math.max(0, Math.ceil((deadlineMs - Date.now()) / 1000));
      setRemainingSeconds(secs);
      if (secs <= 0) {
        setChallengeToken(null);
      }
    };

    updateRemaining();
    const timer = window.setInterval(updateRemaining, 1000);
    return () => window.clearInterval(timer);
  }, [open, deadlineMs]);

  const isExpired = Boolean(!requesting && !challengeError && deadlineMs && remainingSeconds <= 0);
  const isExpiringSoon = Boolean(challengeToken && remainingSeconds > 0 && remainingSeconds <= 30);
  const isReady = Boolean(challengeToken && remainingSeconds > 0 && !requesting && !challengeError);

  const normalizedPhrase = String(requireTypedPhrase || '').trim();
  const phraseMatches = !normalizedPhrase || typedInput.trim() === normalizedPhrase;
  const effectiveDisabled = busy || confirmDisabled || !isReady || !phraseMatches;

  const confirmClasses =
    variant === 'warning'
      ? 'bg-ochre-fill hover:opacity-90 text-on-accent'
      : 'bg-clay-fill hover:opacity-90 text-on-accent';

  const handleConfirmClick = async () => {
    if (effectiveDisabled || !challengeToken) return;
    const tokenToUse = challengeToken;
    try {
      await onConfirm?.(tokenToUse);
    } catch (err) {
      if (err?.code === 'step_up_invalid' || err?.code === 'step_up_required') {
        setChallengeToken(null);
        setDeadlineMs(null);
        setRemainingSeconds(0);
        setChallengeError(
          err?.message ||
            'Your confirmation expired or was already used. Request a fresh confirmation to continue.'
        );
      }
    }
  };

  return (
    <ModalPortal>
      <AnimatePresence>
        {open && (
          <div
            className="fixed inset-0 z-[65] flex items-center justify-center p-4"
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
              className="wlm-popover relative z-10 w-full max-w-md max-h-[90vh] overflow-y-auto rounded-2xl p-6 focus:outline-none"
            >
              <div className="flex items-start justify-between gap-3 mb-3">
                <div className="flex items-center gap-2.5">
                  <span
                    className={`p-2 rounded-xl border shrink-0 ${
                      variant === 'warning'
                        ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                        : 'bg-clay-bg border-clay-border text-clay-ink'
                    }`}
                  >
                    <ExclamationTriangleIcon className="h-5 w-5" aria-hidden="true" />
                  </span>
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
                  <XMarkIcon className="h-5 w-5" aria-hidden="true" />
                </button>
              </div>

              {description && (
                <p className="text-sm text-ink-secondary leading-relaxed mb-3">{description}</p>
              )}

              {Array.isArray(consequences) && consequences.length > 0 && (
                <div className="mb-4 rounded-xl bg-inset border border-line px-3.5 py-2.5 text-xs text-ink-secondary space-y-1">
                  <p className="font-semibold text-ink">What happens when you confirm:</p>
                  <ul className="list-disc pl-4 space-y-1">
                    {consequences.map((item) => (
                      <li key={item}>{item}</li>
                    ))}
                  </ul>
                </div>
              )}

              {children && <div className="mb-4">{children}</div>}

              {normalizedPhrase && (
                <div className="mb-4 text-xs">
                  <label htmlFor={typedInputId} className="block font-semibold text-ink mb-1">
                    {typedPhraseLabel || (
                      <>
                        Type{' '}
                        <code className="font-mono font-bold text-clay-ink">
                          {normalizedPhrase}
                        </code>{' '}
                        to continue
                      </>
                    )}
                  </label>
                  <input
                    id={typedInputId}
                    type="text"
                    value={typedInput}
                    disabled={busy}
                    onChange={(e) => setTypedInput(e.target.value)}
                    placeholder={normalizedPhrase}
                    className="w-full px-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink font-mono focus:border-clay-border focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>
              )}

              {/* Step-Up Challenge Status Strip (non-color glyph + literal text label) */}
              <div
                aria-live="polite"
                className={`mb-4 rounded-xl border px-3.5 py-3 text-xs ${
                  challengeError || isExpired
                    ? 'bg-clay-bg border-clay-border text-clay-ink'
                    : isExpiringSoon
                      ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                      : isReady
                        ? 'bg-sage-bg border-sage-border text-sage-ink'
                        : 'bg-inset border-line text-ink-secondary'
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="flex items-start gap-2 min-w-0">
                    {requesting ? (
                      <ClockIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    ) : challengeError || isExpired || isExpiringSoon ? (
                      <ExclamationTriangleIcon
                        className="h-4 w-4 shrink-0 mt-0.5"
                        aria-hidden="true"
                      />
                    ) : (
                      <ShieldCheckIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    )}
                    <div className="min-w-0 space-y-0.5">
                      <p className="font-semibold">
                        {requesting
                          ? 'Preparing single-use confirmation...'
                          : challengeError
                            ? 'Confirmation unavailable'
                            : isExpired
                              ? 'Confirmation expired'
                              : isExpiringSoon
                                ? 'Confirmation expiring soon'
                                : 'Single-use confirmation ready'}
                      </p>
                      <p className="leading-relaxed">
                        {requesting
                          ? 'Requesting a short-lived security check bound to this server and action.'
                          : challengeError
                            ? challengeError
                            : isExpired
                              ? 'This confirmation timed out before the action ran. Request a fresh confirmation to continue.'
                              : 'Bound to this server, your account, and this exact action. Valid once only.'}
                      </p>
                    </div>
                  </div>

                  {isReady && (
                    <span className="shrink-0 font-mono text-[11px] font-semibold tabular-nums px-2 py-0.5 rounded-md bg-card/80 border border-current/20">
                      {formatCountdown(remainingSeconds)}
                    </span>
                  )}
                </div>

                {(challengeError || isExpired || isExpiringSoon) && (
                  <div className="mt-2.5 flex justify-end">
                    <button
                      type="button"
                      disabled={requesting || busy}
                      onClick={requestChallenge}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-semibold bg-card text-ink border border-line hover:bg-hover disabled:opacity-50"
                    >
                      <ArrowPathIcon
                        className={`h-3.5 w-3.5 ${requesting ? 'animate-spin' : ''}`}
                        aria-hidden="true"
                      />
                      {challengeError
                        ? 'Retry Confirmation'
                        : isExpired
                          ? 'Request Fresh Confirmation'
                          : 'Refresh Timer'}
                    </button>
                  </div>
                )}
              </div>

              <div className="flex items-center justify-end gap-2.5 pt-1">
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
                  disabled={effectiveDisabled}
                  onClick={handleConfirmClick}
                  className={`wlm-pressable px-4 py-2 rounded-xl text-sm font-semibold disabled:opacity-50 ${confirmClasses}`}
                >
                  {busy ? 'Working...' : confirmLabel}
                </button>
              </div>
            </motion.div>
          </div>
        )}
      </AnimatePresence>
    </ModalPortal>
  );
}

export default StepUpConfirmModal;
