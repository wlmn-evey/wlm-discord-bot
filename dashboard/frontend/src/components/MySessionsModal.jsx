import React, { useCallback, useEffect, useState } from 'react';
import { ComputerDesktopIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { apiFetch } from '../api';
import { useToast } from '../context/ToastContext';
import TimeDisplay from './TimeDisplay';
import ConfirmDialog from './ConfirmDialog';
import { useModalEscape } from './modalStack';

function MySessionsModal({ open, onClose, onSignedOutEverywhere }) {
  const toast = useToast();
  const [sessions, setSessions] = useState([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState(null);
  const [confirmAll, setConfirmAll] = useState(false);

  const isBusy = Boolean(busyId);

  const loadSessions = useCallback(async () => {
    try {
      setLoading(true);
      const data = await apiFetch('/api/auth/sessions');
      setSessions(data.sessions || []);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setLoading(false);
    }
  }, [toast]);

  useEffect(() => {
    if (open) loadSessions();
  }, [open, loadSessions]);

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

  if (!open) return null;

  return (
    <>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="my-sessions-title"
      >
        <div
          className="fixed inset-0 bg-black/70 backdrop-blur-xs"
          onClick={() => !isBusy && onClose()}
          aria-hidden="true"
        />
        <div className="relative z-10 w-full max-w-lg rounded-xl bg-gray-800 border border-gray-700 shadow-2xl overflow-hidden">
          <div className="flex items-center justify-between px-5 py-4 border-b border-gray-700">
            <div className="flex items-center gap-2.5">
              <ComputerDesktopIcon className="h-5 w-5 text-indigo-400" aria-hidden="true" />
              <div>
                <h2 id="my-sessions-title" className="text-base font-semibold text-white">
                  My Active Sessions
                </h2>
                <p className="text-xs text-gray-400">
                  Devices currently signed into the WLM Staff Dashboard with your Discord account.
                </p>
              </div>
            </div>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => !isBusy && onClose()}
              className="text-gray-400 hover:text-white p-1 rounded disabled:opacity-50"
              aria-label="Close sessions dialog"
            >
              <XMarkIcon className="h-5 w-5" />
            </button>
          </div>

          <div className="p-5 max-h-[60vh] overflow-y-auto space-y-3">
            {loading ? (
              <p className="text-sm text-gray-400 text-center py-6">Loading your sessions...</p>
            ) : sessions.length === 0 ? (
              <p className="text-sm text-gray-400 text-center py-6">
                No signed-in browser sessions found (you may be in local preview mode).
              </p>
            ) : (
              sessions.map((s) => (
                <div
                  key={s.session_id}
                  className="flex items-start justify-between gap-3 rounded-lg bg-gray-900/80 border border-gray-700/80 p-3.5"
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-2">
                      <span className="text-sm font-medium text-white truncate">
                        {s.user_agent ? s.user_agent.slice(0, 64) : 'Web Browser'}
                      </span>
                      {s.is_current && (
                        <span className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-emerald-900/70 text-emerald-300 border border-emerald-700">
                          This browser
                        </span>
                      )}
                    </div>
                    <p className="text-xs text-gray-400 mt-1">
                      Signed in <TimeDisplay value={s.created_at} /> · Last active{' '}
                      <TimeDisplay value={s.last_seen_at || s.created_at} />
                    </p>
                  </div>
                  {!s.is_current && (
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() => handleRevoke(s.session_id)}
                      className="shrink-0 text-xs px-2.5 py-1.5 rounded bg-gray-700 hover:bg-red-700 text-gray-200 hover:text-white transition disabled:opacity-50"
                    >
                      {busyId === s.session_id ? 'Ending...' : 'End Session'}
                    </button>
                  )}
                </div>
              ))
            )}
          </div>

          <div className="flex items-center justify-between gap-3 px-5 py-3.5 bg-gray-900/60 border-t border-gray-700">
            <button
              type="button"
              onClick={() => setConfirmAll(true)}
              disabled={isBusy || sessions.length === 0}
              className="text-xs font-medium text-red-300 hover:text-red-200 disabled:opacity-40"
            >
              Sign out everywhere
            </button>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => !isBusy && onClose()}
              className="px-4 py-1.5 rounded-lg text-sm bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-50"
            >
              Done
            </button>
          </div>
        </div>
      </div>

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
