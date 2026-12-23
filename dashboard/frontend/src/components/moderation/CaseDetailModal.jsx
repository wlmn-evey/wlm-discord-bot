import React, { useCallback, useEffect, useRef, useState } from 'react';
import {
  ArrowUturnLeftIcon,
  ChatBubbleLeftEllipsisIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useToast } from '../../context/ToastContext';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { announceDecision, lastsOnDiscord, penaltyName } from '../../utils/appeals';
import { actionBadgeClasses, humanizeAction } from '../../utils/format';
import AppealResultBadge from '../AppealResultBadge';
import TimeDisplay from '../TimeDisplay';
import ConfirmDialog from '../ConfirmDialog';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';

const VOIDABLE_ACTIONS = new Set([
  'warn_yellow',
  'warn_red',
  'timeout',
  'kick',
  'ban',
  'tempban',
  'softban',
]);

export default function CaseDetailModal({ caseId, onClose, onUpdated }) {
  const toast = useToast();
  const [detail, setDetail] = useState(null);
  const [loading, setLoading] = useState(false);
  const [commentText, setCommentText] = useState('');
  const [voidReason, setVoidReason] = useState('');
  const [voidReverse, setVoidReverse] = useState(true);
  const [confirmVoid, setConfirmVoid] = useState(false);
  const [busy, setBusy] = useState(false);
  const dialogRef = useRef(null);
  const detailGuard = useAbortableRequest();

  const onCloseRef = useRef(onClose);
  useEffect(() => {
    onCloseRef.current = onClose;
  }, [onClose]);

  const loadDetail = useCallback(
    async (targetId, { silent = false } = {}) => {
      if (!targetId) return;
      const { signal, isCurrent } = detailGuard.begin();
      if (!silent) setLoading(true);
      try {
        const res = await apiFetch(`/api/moderation/cases/${targetId}`, { signal });
        if (!isCurrent()) return;
        setDetail(res);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        toast.error(err.message || 'Could not load case details.');
        if (!silent) onCloseRef.current?.();
      } finally {
        if (!silent && isCurrent()) setLoading(false);
      }
    },
    [toast, detailGuard]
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
      detailGuard.abort();
      setDetail(null);
      setLoading(false);
    }
  }, [caseId, loadDetail, detailGuard]);

  useFocusTrap(dialogRef, Boolean(caseId));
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
      announceDecision(toast, `Voided Case #${caseId}.`, res);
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
  const isVoidable = Boolean(c && VOIDABLE_ACTIONS.has(c.action));
  const lasts = lastsOnDiscord(c?.action);
  const penalty = penaltyName(c?.action);
  const waitingAppeal = detail?.appeal?.result === 'waiting' ? detail.appeal : null;

  return (
    <>
      <ModalPortal>
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label={`Moderation case #${caseId}`}
        >
        <div
          className="fixed inset-0 backdrop-blur-[2px]"
          style={{ backgroundColor: 'var(--scrim)' }}
          onClick={() => !busy && onClose?.()}
          aria-hidden="true"
        />
        <div
          ref={dialogRef}
          tabIndex={-1}
          className="wlm-popover relative z-10 rounded-2xl max-w-2xl w-full max-h-[90vh] overflow-y-auto p-6 space-y-5 focus:outline-none"
        >
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0">
              <h2 className="font-display text-lg font-bold text-ink flex flex-wrap items-center gap-2">
                <span>
                  Case <span className="font-mono tabular-nums">#{caseId}</span>
                </span>
                {c && (
                  <span
                    className={`px-2 py-0.5 rounded-full text-xs font-medium ${actionBadgeClasses(c.action)}`}
                  >
                    {humanizeAction(c.action)}
                  </span>
                )}
                {c?.voided_at && (
                  <span className="px-2 py-0.5 rounded-md font-mono text-[11px] font-bold bg-clay-bg text-clay-ink border border-clay-border">
                    VOIDED
                  </span>
                )}
              </h2>
              {c && (
                <p className="text-xs text-ink-muted mt-1">
                  Target: <strong className="text-ink">{c.target_user_name || 'Server'}</strong> ·
                  Moderator: <strong className="text-ink">{c.moderator_name}</strong> ·{' '}
                  <TimeDisplay value={c.created_at} mode="local" />
                </p>
              )}
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onClose?.()}
              className="wlm-pressable text-ink-muted hover:text-ink p-1.5 rounded-lg hover:bg-hover disabled:opacity-50 shrink-0"
              aria-label="Close case details"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          </div>

          {loading || !c ? (
            <p className="py-8 text-center text-sm text-ink-muted">Loading case details...</p>
          ) : (
            <>
              <div className="rounded-xl bg-inset/60 border border-line p-4 space-y-2.5 text-sm">
                <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-ink-muted pb-2.5 border-b border-line">
                  <span>
                    Track: <strong className="text-ink capitalize">{c.track}</strong>
                  </span>
                  <span>
                    Severity Weight:{' '}
                    <strong className="font-mono tabular-nums text-ink">{c.severity_weight}</strong>
                  </span>
                  {c.duration_minutes != null && (
                    <span>
                      Duration:{' '}
                      <strong className="font-mono tabular-nums text-ink">
                        {c.duration_minutes} min
                      </strong>
                    </span>
                  )}
                </div>
                <p className="text-ink whitespace-pre-wrap leading-relaxed">
                  {c.reason || 'No reason recorded.'}
                </p>
              </div>

              {c.voided_at && (
                <div className="rounded-xl bg-clay-bg border border-clay-border p-4 text-xs text-clay-ink space-y-1">
                  <p className="font-semibold">
                    Voided by {c.voided_by_name || 'Staff'} ·{' '}
                    <TimeDisplay value={c.voided_at} mode="local" />
                  </p>
                  <p className="text-ink">{c.void_reason}</p>
                </div>
              )}

              {detail.appeal && (
                <div className="rounded-xl bg-sky-bg border border-sky-border p-4 text-xs space-y-1.5">
                  <p className="font-semibold text-sky-ink flex flex-wrap items-center gap-2">
                    <span>
                      Appeal <span className="font-mono tabular-nums">#{detail.appeal.id}</span>
                    </span>
                    <AppealResultBadge result={detail.appeal.result} />
                  </p>
                  <p className="text-ink">{detail.appeal.reason}</p>
                  {detail.appeal.reviewer_reason && (
                    <p className="text-ink-secondary pt-1.5 border-t border-sky-border/60">
                      <strong className="text-ink">
                        Decision ({detail.appeal.reviewer_name}):
                      </strong>{' '}
                      {detail.appeal.reviewer_reason}
                    </p>
                  )}
                </div>
              )}

              {/* Internal Comments */}
              <div className="space-y-3 border-t border-line pt-4">
                <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted flex items-center gap-1.5">
                  <ChatBubbleLeftEllipsisIcon className="h-4 w-4" aria-hidden="true" />
                  Internal Staff Comments (
                  <span className="tabular-nums">{detail.comments.length}</span>)
                </h3>
                {detail.comments.length === 0 ? (
                  <p className="text-xs text-ink-muted">No internal comments on this case yet.</p>
                ) : (
                  <div className="rounded-xl border border-line divide-y divide-line bg-card max-h-48 overflow-y-auto">
                    {detail.comments.map((cm) => (
                      <div key={cm.id} className="p-3 text-xs space-y-1">
                        <div className="flex items-center justify-between text-ink-muted">
                          <strong className="text-ink">{cm.author_name}</strong>
                          <TimeDisplay value={cm.created_at} />
                        </div>
                        <p className="text-ink-secondary whitespace-pre-wrap">{cm.content}</p>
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
                    className="flex-1 rounded-lg bg-inset border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                  />
                  <button
                    type="submit"
                    disabled={busy || !commentText.trim()}
                    className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-on-accent"
                  >
                    Add Note
                  </button>
                </form>
              </div>

              {/* Void Case */}
              {!c.voided_at && isVoidable && (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (voidReason.trim()) setConfirmVoid(true);
                  }}
                  className="rounded-xl bg-ochre-bg/70 border border-ochre-border p-4 space-y-3"
                >
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-ochre-ink">
                    <ArrowUturnLeftIcon className="h-4 w-4" aria-hidden="true" />
                    <span>
                      Void Case <span className="font-mono">(/modundo)</span>
                    </span>
                  </div>
                  <input
                    type="text"
                    required
                    maxLength={500}
                    value={voidReason}
                    onChange={(e) => setVoidReason(e.target.value)}
                    placeholder="Why is this case being voided? (required)"
                    className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                  />
                  {lasts && (
                    <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                      <input
                        type="checkbox"
                        checked={voidReverse}
                        onChange={(e) => setVoidReverse(e.target.checked)}
                        className="rounded border-line-strong bg-card accent-ochre-fill"
                      />
                      Lift the {penalty} on Discord too
                    </label>
                  )}
                  {waitingAppeal && (
                    <p className="text-xs text-ink-secondary">
                      This also accepts Appeal #{waitingAppeal.id}. The member is told so and can read what you write here.
                    </p>
                  )}
                  <button
                    type="submit"
                    disabled={busy || !voidReason.trim()}
                    className="wlm-pressable rounded-lg bg-ochre-fill hover:opacity-90 disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-on-accent"
                  >
                    {busy ? 'Voiding...' : `Void Case #${caseId}`}
                  </button>
                </form>
              )}
              {!c.voided_at && !isVoidable && (
                <p className="rounded-xl bg-inset/50 border border-line px-4 py-3 text-xs text-ink-muted">
                  This log entry records an operational action and cannot be voided via /modundo.
                </p>
              )}
            </>
          )}
        </div>
        </div>
      </ModalPortal>

      <ConfirmDialog
        open={confirmVoid}
        variant="warning"
        title={`Void Case #${caseId}?`}
        description={[
          `Case #${caseId} (${humanizeAction(c?.action)}) stays in the history as voided, with the reason "${voidReason.trim()}".`,
          lasts &&
            (voidReverse
              ? `The ${penalty} is lifted on Discord if it still applies.`
              : `The ${penalty} isn’t lifted on Discord.`),
          waitingAppeal && `Appeal #${waitingAppeal.id} is accepted.`,
        ]
          .filter(Boolean)
          .join(' ')}
        confirmLabel="Void Case"
        busy={busy}
        onConfirm={executeVoidCase}
        onCancel={() => setConfirmVoid(false)}
      />
    </>
  );
}
