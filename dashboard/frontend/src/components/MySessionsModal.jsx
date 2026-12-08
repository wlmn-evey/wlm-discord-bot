import React, { useCallback, useEffect, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { ComputerDesktopIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useToast } from '../context/ToastContext';
import TimeDisplay from './TimeDisplay';
import ConfirmDialog from './ConfirmDialog';
import { SkeletonLine } from './Skeleton';
import { useModalEscape } from './modalStack';
import { useFocusTrap } from '../hooks/useFocusTrap';
import ModalPortal from './ModalPortal';

const MODAL_SPRING = { type: 'spring', stiffness: 480, damping: 35, mass: 0.75 };

function MySessionsModal({ open, onClose, onSignedOutEverywhere }) {
  const toast = useToast();
  const [sessions, setSessions] = useState([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState(null);
  const [busyId, setBusyId] = useState(null);
  const [confirmAll, setConfirmAll] = useState(false);
  const panelRef = useRef(null);
  const sessionsGuard = useAbortableRequest();

  const isBusy = Boolean(busyId);

  const loadSessions = useCallback(async () => {
    const { signal, isCurrent } = sessionsGuard.begin();
    try {
      setLoading(true);
      setLoadError(null);
      const data = await apiFetch('/api/auth/sessions', { signal });
      if (!isCurrent()) return;
      setSessions(data.sessions || []);
      setLoadError(null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      const msg = err?.message || 'Could not load your active sessions right now.';
      setLoadError(msg);
      toast.error(msg);
    } finally {
      if (isCurrent()) {
        setLoading(false);
      }
    }
  }, [toast, sessionsGuard]);

  useEffect(() => {
    if (open) {
      loadSessions();
    } else {
      sessionsGuard.abort();
      setLoadError(null);
    }
  }, [open, loadSessions, sessionsGuard]);

  useFocusTrap(panelRef, open);
  useModalEscape(open, onClose, isBusy);

  const handleRevoke = async (publicId) => {
    if (isBusy) return;
    try {
      setBusyId(publicId);
      await apiFetch(`/api/auth/sessions/${encodeURIComponent(publicId)}`, { method: 'DELETE' });
      toast.success('Signed out that browser session.');
      await loadSessions();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyId(null);
    }
  };

  const handleSignOutAll = async () => {
    if (isBusy) return;
    try {
      setBusyId('all');
      await apiFetch('/api/auth/logout-all', { method: 'POST', suppressUnauthorized: true });
      setConfirmAll(false);
      onClose();
      onSignedOutEverywhere?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyId(null);
    }
  };

  return (
    <>
      <ModalPortal>
        <AnimatePresence>
          {open && (
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-4"
            role="dialog"
            aria-modal="true"
            aria-labelledby="my-sessions-title"
          >
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              className="fixed inset-0 backdrop-blur-[2px]"
              style={{ backgroundColor: 'var(--scrim)' }}
              onClick={() => !isBusy && onClose()}
              aria-hidden="true"
            />
            <motion.div
              ref={panelRef}
              tabIndex={-1}
              initial={{ opacity: 0, scale: 0.96, y: 8 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.97, y: 6 }}
              transition={MODAL_SPRING}
              className="wlm-popover relative z-10 w-full max-w-lg rounded-2xl overflow-hidden focus:outline-none"
            >
              <div className="flex items-center justify-between px-5 py-4 border-b border-line">
                <div className="flex items-center gap-2.5">
                  <span className="p-2 rounded-xl bg-accent-soft border border-accent-border text-accent-ink">
                    <ComputerDesktopIcon className="h-5 w-5" aria-hidden="true" />
                  </span>
                  <div>
                    <h2 id="my-sessions-title" className="font-display text-base font-semibold text-ink">
                      My Active Sessions
                    </h2>
                    <p className="text-xs text-ink-muted">
                      Browsers currently signed into the WLM Staff Console with your Discord account.
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  disabled={isBusy}
                  onClick={() => !isBusy && onClose()}
                  className="wlm-pressable inline-flex items-center justify-center min-h-[40px] min-w-[40px] text-ink-muted hover:text-ink p-2 rounded-lg hover:bg-hover disabled:opacity-50"
                  aria-label="Close sessions dialog"
                >
                  <XMarkIcon className="h-5 w-5" aria-hidden="true" />
                </button>
              </div>

              <div className="p-5 max-h-[60vh] overflow-y-auto space-y-3">
                {loading ? (
                  <div className="space-y-3 py-2">
                    <SkeletonLine className="h-16 w-full rounded-xl" />
                    <SkeletonLine className="h-16 w-full rounded-xl" />
                  </div>
                ) : loadError ? (
                  <div
                    role="alert"
                    className="rounded-xl bg-clay-bg border border-clay-border p-4 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
                  >
                    <span>Could not load active sessions: {loadError}</span>
                    <button
                      type="button"
                      onClick={loadSessions}
                      className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
                    >
                      Retry
                    </button>
                  </div>
                ) : sessions.length === 0 ? (
                  <p className="text-sm text-ink-muted text-center py-6">
                    No signed-in browser sessions found (you may be in local preview mode).
                  </p>
                ) : (
                  sessions.map((s) => (
                    <div
                      key={s.session_id}
                      className="wlm-inset flex items-start justify-between gap-3 p-3.5"
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className="text-sm font-medium text-ink truncate">
                            {s.user_agent ? s.user_agent.slice(0, 64) : 'Web Browser'}
                          </span>
                          {s.is_current && (
                            <span className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-sage-bg text-sage-ink border border-sage-border">
                              This browser
                            </span>
                          )}
                        </div>
                        <p className="text-xs text-ink-muted mt-1">
                          Signed in <TimeDisplay value={s.created_at} /> · Last active{' '}
                          <TimeDisplay value={s.last_seen_at || s.created_at} />
                        </p>
                      </div>
                      {!s.is_current && (
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => handleRevoke(s.session_id)}
                          className="wlm-pressable shrink-0 text-xs px-2.5 py-1.5 rounded-lg bg-card hover:bg-clay-fill text-ink hover:text-on-accent border border-line hover:border-clay-fill disabled:opacity-50"
                        >
                          {busyId === s.session_id ? 'Ending...' : 'End Session'}
                        </button>
                      )}
                    </div>
                  ))
                )}
              </div>

              <div className="flex items-center justify-between gap-3 px-5 py-3.5 bg-inset border-t border-line">
                <button
                  type="button"
                  onClick={() => setConfirmAll(true)}
                  disabled={isBusy || sessions.length === 0}
                  className="text-xs font-semibold text-clay-ink hover:underline disabled:opacity-40"
                >
                  Sign out everywhere
                </button>
                <button
                  type="button"
                  disabled={isBusy}
                  onClick={() => !isBusy && onClose()}
                  className="wlm-pressable px-4 py-1.5 rounded-xl text-sm font-medium bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Done
                </button>
              </div>
            </motion.div>
          </div>
        )}
        </AnimatePresence>
      </ModalPortal>

      <ConfirmDialog
        open={confirmAll}
        variant="danger"
        title="Sign out of every browser?"
        description="This immediately ends all of your active dashboard sessions on every phone and computer, including this one. You can sign back in with Discord anytime."
        confirmLabel="Sign Out Everywhere"
        busy={busyId === 'all'}
        onConfirm={handleSignOutAll}
        onCancel={() => setConfirmAll(false)}
      />
    </>
  );
}

export default MySessionsModal;
