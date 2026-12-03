import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  ArrowUturnLeftIcon,
  ChatBubbleLeftEllipsisIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useToast } from '../../context/ToastContext';
import { actionBadgeClasses, humanizeAction } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';
import ConfirmDialog from '../ConfirmDialog';
import { useModalEscape } from '../modalStack';

export default function CaseDetailModal({ caseId, onClose, onUpdated }) {
  const toast = useToast();
  const [detail, setDetail] = useState(null);
  const [loading, setLoading] = useState(false);
  const [commentText, setCommentText] = useState('');
  const [voidReason, setVoidReason] = useState('');
  const [voidReverse, setVoidReverse] = useState(true);
  const [confirmVoid, setConfirmVoid] = useState(false);
  const [busy, setBusy] = useState(false);

  const onCloseRef = useRef(onClose);
  useEffect(() => {
    onCloseRef.current = onClose;
  }, [onClose]);

  const loadDetail = useCallback(
    async (targetId, { silent = false } = {}) => {
      if (!targetId) return;
      if (!silent) setLoading(true);
      try {
        const res = await apiFetch(`/api/moderation/cases/${targetId}`);
        setDetail(res);
      } catch (err) {
        toast.error(err.message || 'Could not load case details.');
        if (!silent) onCloseRef.current?.();
      } finally {
        if (!silent) setLoading(false);
      }
    },
    [toast]
  );

  // Key form reset and initial fetch strictly on [caseId] so parent re-renders
  // (e.g. 30s status polls or inline callback recreation) never wipe typed drafts.
  useEffect(() => {
    if (caseId) {
      setCommentText('');
      setVoidReason('');
      setVoidReverse(true);
      setConfirmVoid(false);
      loadDetail(caseId);
    } else {
      setDetail(null);
    }
  }, [caseId, loadDetail]);

  useModalEscape(Boolean(caseId), () => onCloseRef.current?.(), busy);

  if (!caseId) return null;

  const handleAddComment = async (e) => {
    e.preventDefault();
    if (!commentText.trim() || busy) return;
    setBusy(true);
    try {
      await apiFetch(`/api/moderation/cases/${caseId}/comments`, {
        method: 'POST',
        body: JSON.stringify({ content: commentText.trim() }),
      });
      setCommentText('');
      toast.success('Internal case comment added.');
      await loadDetail(caseId, { silent: true });
    } catch (err) {
      toast.error(err.message || 'Failed to add comment.');
    } finally {
      setBusy(false);
    }
  };

  const executeVoidCase = async () => {
    if (!voidReason.trim() || busy) return;
    setBusy(true);
    try {
      const res = await apiFetch(`/api/moderation/cases/${caseId}/void`, {
        method: 'POST',
        body: JSON.stringify({
          reason: voidReason.trim(),
          reverse: voidReverse,
        }),
      });
      toast.success(`Voided Case #${caseId} (${res.reversal_status}).`);
      setVoidReason('');
      setConfirmVoid(false);
      await loadDetail(caseId, { silent: true });
      try {
        await onUpdated?.();
      } catch {
        // Non-fatal: parent refresh error is handled or retried on next view
      }
    } catch (err) {
      toast.error(err.message || 'Could not void case.');
    } finally {
      setBusy(false);
    }
  };

  const c = detail?.case;

  return (
    <>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-label={`Moderation case #${caseId}`}
      >
        <div
          className="fixed inset-0 bg-black/70 backdrop-blur-xs"
          onClick={() => !busy && onClose?.()}
          aria-hidden="true"
        />
        <div className="relative z-10 bg-gray-800 border border-gray-700 rounded-2xl max-w-2xl w-full max-h-[90vh] overflow-y-auto p-6 space-y-5 shadow-2xl">
          <div className="flex items-start justify-between gap-4">
            <div>
              <h2 className="text-lg font-bold text-white flex items-center gap-2">
                Case #{caseId}
                {c && (
                  <span
                    className={`px-2 py-0.5 rounded-full text-xs font-medium ${actionBadgeClasses(c.action)}`}
                  >
                    {humanizeAction(c.action)}
                  </span>
                )}
                {c?.voided_at && (
                  <span className="px-2 py-0.5 rounded-full text-xs font-semibold bg-rose-500/20 text-rose-300 border border-rose-500/40">
                    VOIDED
                  </span>
                )}
              </h2>
              {c && (
                <p className="text-xs text-gray-400 mt-1">
                  Target: <strong className="text-gray-200">{c.target_user_name || 'Server'}</strong> ·
                  Moderator: <strong className="text-gray-200">{c.moderator_name}</strong> ·{' '}
                  <TimeDisplay value={c.created_at} mode="local" />
                </p>
              )}
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onClose?.()}
              className="text-gray-400 hover:text-white p-1 disabled:opacity-50"
              aria-label="Close case details"
            >
              <XMarkIcon className="h-5 w-5" />
            </button>
          </div>

          {loading || !c ? (
            <p className="py-8 text-center text-sm text-gray-400">Loading case details...</p>
          ) : (
            <>
              <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-2 text-sm">
                <div className="flex flex-wrap gap-3 text-xs text-gray-400">
                  <span>
                    Track: <strong className="text-gray-200 capitalize">{c.track}</strong>
                  </span>
                  <span>
                    Severity Weight: <strong className="text-gray-200">{c.severity_weight}</strong>
                  </span>
                  {c.duration_minutes != null && (
                    <span>
                      Duration: <strong className="text-gray-200">{c.duration_minutes} min</strong>
                    </span>
                  )}
                </div>
                <p className="text-gray-200 whitespace-pre-wrap">{c.reason || 'No reason recorded.'}</p>
              </div>

              {c.voided_at && (
                <div className="rounded-xl bg-rose-950/40 border border-rose-700/60 p-4 text-xs text-rose-200 space-y-1">
                  <p className="font-semibold">
                    Voided by {c.voided_by_name || 'Staff'} · <TimeDisplay value={c.voided_at} mode="local" />
                  </p>
                  <p>{c.void_reason}</p>
                </div>
              )}

              {detail.appeal && (
                <div className="rounded-xl bg-indigo-950/40 border border-indigo-500/40 p-4 text-xs text-indigo-100 space-y-1">
                  <p className="font-semibold">
                    Linked Appeal #{detail.appeal.id} · Status:{' '}
                    <span className="uppercase">{detail.appeal.status}</span>
                  </p>
                  <p className="text-indigo-200/90">{detail.appeal.reason}</p>
                  {detail.appeal.reviewer_reason && (
                    <p className="text-gray-300 pt-1">
                      <strong>Decision ({detail.appeal.reviewer_name}):</strong>{' '}
                      {detail.appeal.reviewer_reason}
                    </p>
                  )}
                </div>
              )}

              {/* Internal Comments */}
              <div className="space-y-3 border-t border-gray-700 pt-4">
                <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400 flex items-center gap-1.5">
                  <ChatBubbleLeftEllipsisIcon className="h-4 w-4" />
                  Internal Staff Comments ({detail.comments.length})
                </h3>
                {detail.comments.length === 0 ? (
                  <p className="text-xs text-gray-400">No internal comments on this case yet.</p>
                ) : (
                  <div className="space-y-2 max-h-48 overflow-y-auto pr-1">
                    {detail.comments.map((cm) => (
                      <div
                        key={cm.id}
                        className="rounded-lg bg-gray-900/80 border border-gray-700 p-3 text-xs space-y-1"
                      >
                        <div className="flex items-center justify-between text-gray-400">
                          <strong className="text-gray-200">{cm.author_name}</strong>
                          <TimeDisplay value={cm.created_at} />
                        </div>
                        <p className="text-gray-300 whitespace-pre-wrap">{cm.content}</p>
                      </div>
                    ))}
                  </div>
                )}
                <form onSubmit={handleAddComment} className="flex gap-2">
                  <input
                    type="text"
                    maxLength={1500}
                    value={commentText}
                    onChange={(e) => setCommentText(e.target.value)}
                    placeholder="Add an internal moderator comment..."
                    className="flex-1 rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white placeholder-gray-500"
                  />
                  <button
                    type="submit"
                    disabled={busy || !commentText.trim()}
                    className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-white"
                  >
                    Add Note
                  </button>
                </form>
              </div>

              {/* Void Case */}
              {!c.voided_at && (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (voidReason.trim()) setConfirmVoid(true);
                  }}
                  className="rounded-xl bg-amber-950/30 border border-amber-700/50 p-4 space-y-3"
                >
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-amber-200">
                    <ArrowUturnLeftIcon className="h-4 w-4" />
                    Void Case (/modundo)
                  </div>
                  <input
                    type="text"
                    required
                    maxLength={500}
                    value={voidReason}
                    onChange={(e) => setVoidReason(e.target.value)}
                    placeholder="Why is this case being voided? (required)"
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white placeholder-gray-500"
                  />
                  <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={voidReverse}
                      onChange={(e) => setVoidReverse(e.target.checked)}
                      className="rounded border-gray-600 bg-gray-900 accent-amber-500"
                    />
                    Automatically reverse active Discord ban or timeout if applicable
                  </label>
                  <button
                    type="submit"
                    disabled={busy || !voidReason.trim()}
                    className="rounded-lg bg-amber-600 hover:bg-amber-500 disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-white"
                  >
                    {busy ? 'Voiding...' : `Void Case #${caseId}`}
                  </button>
                </form>
              )}
            </>
          )}
        </div>
      </div>

      <ConfirmDialog
        open={confirmVoid}
        variant="warning"
        title={`Void Case #${caseId}?`}
        description={
          voidReverse
            ? `This will mark Case #${caseId} (${humanizeAction(c?.action)}) as voided with reason "${voidReason.trim()}" and immediately attempt to reverse any active Discord ban or timeout.`
            : `This will mark Case #${caseId} (${humanizeAction(c?.action)}) as voided with reason "${voidReason.trim()}" without changing current Discord bans or timeouts.`
        }
        confirmLabel="Void Case"
        busy={busy}
        onConfirm={executeVoidCase}
        onCancel={() => setConfirmVoid(false)}
      />
    </>
  );
}
