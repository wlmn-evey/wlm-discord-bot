import React, { useEffect, useId, useRef, useState } from 'react';
import {
  ArrowTopRightOnSquareIcon,
  CheckCircleIcon,
  HandThumbDownIcon,
  HandThumbUpIcon,
  TrashIcon,
  UserCircleIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import TimeDisplay from '../TimeDisplay';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { safeHttpsUrl } from '../../utils/format';
import { PUBLIC_STATUS_OPTIONS, categoryLabel } from './constants';

export function SuggestionStatusBadge({ status }) {
  const styles = {
    pending: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    open: 'bg-sky-bg text-sky-ink border-sky-border',
    under_review: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border',
    planned: 'bg-accent-soft text-accent-ink border-accent-border',
    implemented: 'bg-sage-bg text-sage-ink border-sage-border',
    declined: 'bg-inset text-ink-muted border-line',
    rejected: 'bg-clay-bg text-clay-ink border-clay-border',
  };
  const labels = {
    pending: 'Pending Approval',
    open: 'Open',
    under_review: 'Under Review',
    planned: 'Planned',
    implemented: 'Implemented',
    declined: 'Declined',
    rejected: 'Rejected',
  };
  return (
    <span
      className={`inline-flex items-center px-2 py-0.5 rounded-md text-xs font-semibold border ${
        styles[status] || styles.declined
      }`}
    >
      {labels[status] || status}
    </span>
  );
}

export function SuggestionRejectModal({ suggestion, busy, onCancel, onSubmit }) {
  const dialogRef = useRef(null);
  const [reason, setReason] = useState('');

  useEffect(() => {
    setReason('');
  }, [suggestion?.id]);

  useFocusTrap(dialogRef, Boolean(suggestion));
  useModalEscape(Boolean(suggestion), onCancel, busy);

  if (!suggestion) return null;

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="sug-reject-title"
      >
      <div
        className="fixed inset-0 backdrop-blur-[2px]"
        style={{ backgroundColor: 'var(--scrim)' }}
        onClick={() => !busy && onCancel?.()}
        aria-hidden="true"
      />
      <div
        ref={dialogRef}
        tabIndex={-1}
        className="relative z-10 bg-card border border-line rounded-2xl max-w-lg w-full overflow-hidden focus:outline-none"
        style={{ boxShadow: 'var(--shadow-dialog)' }}
      >
        <div className="flex items-start justify-between gap-3 px-5 py-4 border-b border-line bg-card">
          <div className="min-w-0">
            <h3 id="sug-reject-title" className="font-display text-lg font-bold text-ink">
              Reject Suggestion <span className="font-mono tabular-nums">#{suggestion.id}</span>
            </h3>
            <p className="text-xs text-ink-muted mt-1">{suggestion.title}</p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onCancel?.()}
            className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-50"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div className="p-5">
          <label htmlFor="sug-reject-reason" className="block text-xs font-semibold text-ink-secondary mb-1.5">
            Feedback for the submitter (optional)
          </label>
          <textarea
            id="sug-reject-reason"
            rows={4}
            maxLength={1000}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="Share a brief, friendly note explaining why this wasn't published (sent via DM if DMs are open)..."
            className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
          />
        </div>

        <div className="flex justify-end gap-2 px-5 py-3.5 bg-inset/35 border-t border-line">
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
          >
            Cancel
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => onSubmit(reason.trim() || null)}
            className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            {busy ? 'Rejecting...' : 'Reject & Notify Author'}
          </button>
        </div>
      </div>
      </div>
    </ModalPortal>
  );
}

export function SuggestionDetailModal({
  suggestion,
  canModerate,
  currentUserId,
  busy,
  onClose,
  onOpenDossier,
  onApprove,
  onOpenReject,
  onUpdateStatus,
  onSaveInternalNote,
  onDelete,
}) {
  const fieldId = useId();
  const dialogRef = useRef(null);
  const [status, setStatus] = useState('open');
  const [staffResponse, setStaffResponse] = useState('');
  const [internalNote, setInternalNote] = useState('');
  const [notifyAuthor, setNotifyAuthor] = useState(true);
  const [confirmDelete, setConfirmDelete] = useState(false);

  useEffect(() => {
    if (suggestion) {
      setStatus(
        PUBLIC_STATUS_OPTIONS.some((o) => o.value === suggestion.status)
          ? suggestion.status
          : 'open'
      );
      setStaffResponse(suggestion.staff_response || '');
      setInternalNote(suggestion.internal_note || '');
      setNotifyAuthor(true);
      setConfirmDelete(false);
    }
  }, [suggestion]);

  useFocusTrap(dialogRef, Boolean(suggestion));
  useModalEscape(Boolean(suggestion), onClose, busy);

  if (!suggestion) return null;

  const isPending = suggestion.status === 'pending';
  const isRejected = suggestion.status === 'rejected';
  const isSelfAuthor =
    currentUserId && String(currentUserId) !== '0' && String(suggestion.author_id) === String(currentUserId);
  const safeBoardUrl = safeHttpsUrl(suggestion.board_url);

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="sug-detail-title"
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
        className="relative z-10 bg-card border border-line rounded-2xl max-w-2xl w-full max-h-[90vh] flex flex-col overflow-hidden focus:outline-none"
        style={{ boxShadow: 'var(--shadow-dialog)' }}
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-4 px-5 py-4 border-b border-line bg-card">
          <div className="min-w-0 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-mono text-ink-muted tabular-nums">#{suggestion.id}</span>
              <SuggestionStatusBadge status={suggestion.status} />
              <span className="text-xs px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary">
                {categoryLabel(suggestion.category)}
              </span>
              <span className="text-xs text-ink-muted">
                {suggestion.show_author_name ? 'Publicly named' : 'Anonymous publicly'}
              </span>
            </div>
            <h3 id="sug-detail-title" className="font-display text-lg font-bold text-ink break-words">
              {suggestion.title}
            </h3>
            <div className="flex flex-wrap items-center gap-3 text-xs text-ink-muted">
              {canModerate ? (
                <button
                  type="button"
                  onClick={() => onOpenDossier(suggestion.author_id, suggestion.author_name)}
                  className="inline-flex items-center gap-1 text-accent-ink hover:underline font-semibold"
                >
                  <UserCircleIcon className="h-4 w-4" aria-hidden="true" />
                  {suggestion.author_name}
                </button>
              ) : (
                <span className="inline-flex items-center gap-1 text-ink font-semibold">
                  <UserCircleIcon className="h-4 w-4" aria-hidden="true" />
                  {suggestion.author_name}
                </span>
              )}
              <span>·</span>
              <TimeDisplay value={suggestion.created_at} />
              {safeBoardUrl && (
                <>
                  <span>·</span>
                  <a
                    href={safeBoardUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-1 text-sky-ink hover:underline font-medium"
                  >
                    View on Discord
                    <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </a>
                </>
              )}
            </div>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onClose?.()}
            className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-50"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        {/* Body */}
        <div className="overflow-y-auto divide-y divide-line flex-1 bg-card">
          {/* Vote summary */}
          {!isPending && !isRejected && (
            <div className="flex flex-wrap items-center gap-4 bg-inset/40 px-5 py-3 text-xs font-mono tabular-nums">
              <span className="inline-flex items-center gap-1.5 text-sage-ink font-semibold">
                <HandThumbUpIcon className="h-4 w-4" aria-hidden="true" />
                {suggestion.upvotes} upvotes
              </span>
              <span className="inline-flex items-center gap-1.5 text-clay-ink font-semibold">
                <HandThumbDownIcon className="h-4 w-4" aria-hidden="true" />
                {suggestion.downvotes} downvotes
              </span>
              <span className="text-ink ml-auto font-bold">
                Net Score: {suggestion.vote_score > 0 ? `+${suggestion.vote_score}` : suggestion.vote_score}
              </span>
            </div>
          )}

          {/* Suggestion text */}
          <div className="p-5">
            <p className="text-sm text-ink whitespace-pre-wrap leading-relaxed">
              {suggestion.body}
            </p>
          </div>

          {/* Pending moderation bar */}
          {canModerate && isPending && (
            <div className="bg-ochre-bg/55 p-5 space-y-3">
              <div>
                <h4 className="font-display text-sm font-bold text-ochre-ink">
                  Pending Staff Approval
                </h4>
                <p className="text-xs text-ink-secondary mt-0.5">
                  Approving publishes this suggestion to the public board for community voting and DMs the author.
                </p>
              </div>
              {isSelfAuthor ? (
                <p className="text-xs font-medium text-ochre-ink">
                  Self-review is blocked. Another moderator or admin needs to review your suggestion.
                </p>
              ) : (
                <div className="flex flex-wrap gap-2">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onApprove(suggestion)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                  >
                    <CheckCircleIcon className="h-4 w-4" aria-hidden="true" /> Approve &amp; Publish
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onOpenReject(suggestion)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                  >
                    <XCircleIcon className="h-4 w-4" aria-hidden="true" /> Reject...
                  </button>
                </div>
              )}
            </div>
          )}

          {/* Public status update form */}
          {canModerate && !isPending && !isRejected && (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                onUpdateStatus(suggestion.id, {
                  status,
                  staff_response: staffResponse,
                  internal_note: internalNote,
                  notify_author: notifyAuthor,
                });
              }}
              className="bg-inset/35 p-5 space-y-4"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h4 className="font-display text-sm font-bold text-ink">
                  Update Status &amp; Staff Response
                </h4>
                {suggestion.status_updated_by_name && (
                  <span className="text-xs text-ink-muted">
                    Last updated by {suggestion.status_updated_by_name}
                  </span>
                )}
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-status`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
                    Board Status
                  </label>
                  <select
                    id={`${fieldId}-status`}
                    value={status}
                    onChange={(e) => setStatus(e.target.value)}
                    className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
                  >
                    {PUBLIC_STATUS_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="flex items-end pb-2">
                  <label className="inline-flex items-center gap-2 text-xs text-ink cursor-pointer select-none">
                    <input
                      type="checkbox"
                      checked={notifyAuthor}
                      onChange={(e) => setNotifyAuthor(e.target.checked)}
                      className="h-4 w-4 rounded border-line bg-card accent-accent"
                    />
                    DM author with this status update
                  </label>
                </div>
              </div>

              <div>
                <label htmlFor={`${fieldId}-staff-response`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
                  Public Staff Response (shown on the Discord board card &amp; author DM)
                </label>
                <textarea
                  id={`${fieldId}-staff-response`}
                  rows={3}
                  maxLength={1500}
                  value={staffResponse}
                  onChange={(e) => setStaffResponse(e.target.value)}
                  placeholder="Optional public update explaining next steps, timeline, or why it was declined..."
                  className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <div>
                <label htmlFor={`${fieldId}-internal-note`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
                  Staff-Only Internal Note (never shown publicly or in DMs)
                </label>
                <textarea
                  id={`${fieldId}-internal-note`}
                  rows={2}
                  maxLength={1500}
                  value={internalNote}
                  onChange={(e) => setInternalNote(e.target.value)}
                  placeholder="Private staff context, links, or implementation notes..."
                  className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <div className="flex justify-end">
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  {busy ? 'Saving...' : 'Save & Sync to Discord'}
                </button>
              </div>
            </form>
          )}

          {/* Internal note for pending/rejected items */}
          {canModerate && (isPending || isRejected) && (
            <div className="bg-inset/35 p-5 space-y-2.5">
              <label htmlFor={`${fieldId}-pending-internal-note`} className="block text-xs font-semibold text-ink-secondary">
                Staff-Only Internal Note (never shown publicly)
              </label>
              <textarea
                id={`${fieldId}-pending-internal-note`}
                rows={2}
                maxLength={1500}
                value={internalNote}
                onChange={(e) => setInternalNote(e.target.value)}
                placeholder="Private staff notes..."
                className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onSaveInternalNote(suggestion.id, internalNote)}
                  className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Save Internal Note
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5 bg-inset/35 border-t border-line">
          <div>
            {canModerate && !confirmDelete && (
              <button
                type="button"
                disabled={busy}
                onClick={() => setConfirmDelete(true)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border disabled:opacity-50"
              >
                <TrashIcon className="h-4 w-4" aria-hidden="true" /> Delete Suggestion
              </button>
            )}
            {canModerate && confirmDelete && (
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-medium text-clay-ink">Remove from DB &amp; Discord?</span>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onDelete(suggestion.id)}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                >
                  Confirm Delete
                </button>
                <button
                  type="button"
                  onClick={() => setConfirmDelete(false)}
                  className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold text-ink-muted hover:text-ink hover:bg-hover"
                >
                  Cancel
                </button>
              </div>
            )}
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onClose?.()}
            className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
          >
            Close
          </button>
        </div>
      </div>
      </div>
    </ModalPortal>
  );
}
