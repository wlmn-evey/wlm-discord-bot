import React, { useEffect, useId, useState } from 'react';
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
import { useModalEscape } from '../modalStack';
import { safeHttpsUrl } from '../../utils/format';
import { PUBLIC_STATUS_OPTIONS, categoryLabel } from './constants';

export function SuggestionStatusBadge({ status }) {
  const styles = {
    pending: 'bg-amber-500/20 text-amber-200 border-amber-500/40',
    open: 'bg-sky-500/20 text-sky-200 border-sky-500/40',
    under_review: 'bg-yellow-500/20 text-yellow-200 border-yellow-500/40',
    planned: 'bg-indigo-500/20 text-indigo-200 border-indigo-500/40',
    implemented: 'bg-emerald-500/20 text-emerald-200 border-emerald-500/40',
    declined: 'bg-gray-600/30 text-gray-300 border-gray-500/40',
    rejected: 'bg-rose-500/20 text-rose-200 border-rose-500/40',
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
      className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-medium border ${
        styles[status] || styles.declined
      }`}
    >
      {labels[status] || status}
    </span>
  );
}

export function SuggestionRejectModal({ suggestion, busy, onCancel, onSubmit }) {
  const [reason, setReason] = useState('');

  useEffect(() => {
    setReason('');
  }, [suggestion?.id]);

  useModalEscape(Boolean(suggestion), onCancel, busy);

  if (!suggestion) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="sug-reject-title"
    >
      <div
        className="fixed inset-0 bg-black/70"
        onClick={() => !busy && onCancel?.()}
        aria-hidden="true"
      />
      <div className="relative z-10 bg-gray-900 border border-gray-700 rounded-xl max-w-lg w-full p-6 shadow-2xl space-y-4">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 id="sug-reject-title" className="text-lg font-semibold text-white">
              Reject Suggestion #{suggestion.id}
            </h3>
            <p className="text-xs text-gray-400 mt-1">{suggestion.title}</p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onCancel?.()}
            className="text-gray-400 hover:text-white p-1 disabled:opacity-50"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div>
          <label htmlFor="sug-reject-reason" className="block text-sm font-medium text-gray-200 mb-1">
            Feedback for the submitter (optional)
          </label>
          <textarea
            id="sug-reject-reason"
            rows={4}
            maxLength={1000}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="Share a brief, friendly note explaining why this wasn't published (sent via DM if DMs are open)..."
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus-visible:ring-2 focus-visible:ring-accent"
          />
        </div>

        <div className="flex justify-end gap-2 pt-2">
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="px-4 py-2 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-50"
          >
            Cancel
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => onSubmit(reason.trim() || null)}
            className="px-4 py-2 rounded-lg text-sm font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-50"
          >
            {busy ? 'Rejecting…' : 'Reject & Notify Author'}
          </button>
        </div>
      </div>
    </div>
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

  useModalEscape(Boolean(suggestion), onClose, busy);

  if (!suggestion) return null;

  const isPending = suggestion.status === 'pending';
  const isRejected = suggestion.status === 'rejected';
  const isSelfAuthor =
    currentUserId && String(currentUserId) !== '0' && String(suggestion.author_id) === String(currentUserId);
  const safeBoardUrl = safeHttpsUrl(suggestion.board_url);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="sug-detail-title"
    >
      <div
        className="fixed inset-0 bg-black/75"
        onClick={() => !busy && onClose?.()}
        aria-hidden="true"
      />
      <div className="relative z-10 bg-gray-900 border border-gray-700 rounded-xl max-w-2xl w-full max-h-[90vh] flex flex-col shadow-2xl">
        {/* Header */}
        <div className="flex items-start justify-between gap-4 p-5 border-b border-gray-800">
          <div className="min-w-0 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-mono text-gray-400">#{suggestion.id}</span>
              <SuggestionStatusBadge status={suggestion.status} />
              <span className="text-xs px-2 py-0.5 rounded-full bg-gray-800 border border-gray-700 text-gray-300">
                {categoryLabel(suggestion.category)}
              </span>
              <span className="text-xs text-gray-400">
                {suggestion.show_author_name ? 'Publicly named' : 'Anonymous publicly'}
              </span>
            </div>
            <h3 id="sug-detail-title" className="text-lg font-semibold text-white break-words">
              {suggestion.title}
            </h3>
            <div className="flex flex-wrap items-center gap-3 text-xs text-gray-400">
              {canModerate ? (
                <button
                  type="button"
                  onClick={() => onOpenDossier(suggestion.author_id, suggestion.author_name)}
                  className="inline-flex items-center gap-1 text-indigo-300 hover:text-indigo-200 font-medium"
                >
                  <UserCircleIcon className="h-4 w-4" />
                  {suggestion.author_name}
                </button>
              ) : (
                <span className="inline-flex items-center gap-1 text-gray-200 font-medium">
                  <UserCircleIcon className="h-4 w-4" />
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
                    className="inline-flex items-center gap-1 text-sky-300 hover:text-sky-200"
                  >
                    View on Discord
                    <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" />
                  </a>
                </>
              )}
            </div>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => !busy && onClose?.()}
            className="text-gray-400 hover:text-white p-1 disabled:opacity-50"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        {/* Body */}
        <div className="overflow-y-auto p-5 space-y-5 flex-1">
          {/* Vote summary */}
          {!isPending && !isRejected && (
            <div className="flex flex-wrap items-center gap-4 bg-gray-800/60 border border-gray-700/70 rounded-lg px-4 py-2.5 text-sm">
              <span className="inline-flex items-center gap-1.5 text-emerald-300 font-medium">
                <HandThumbUpIcon className="h-4 w-4" />
                {suggestion.upvotes} upvotes
              </span>
              <span className="inline-flex items-center gap-1.5 text-rose-300 font-medium">
                <HandThumbDownIcon className="h-4 w-4" />
                {suggestion.downvotes} downvotes
              </span>
              <span className="text-gray-300 ml-auto font-semibold">
                Net Score: {suggestion.vote_score > 0 ? `+${suggestion.vote_score}` : suggestion.vote_score}
              </span>
            </div>
          )}

          {/* Suggestion text */}
          <div className="bg-gray-800/40 border border-gray-700/70 rounded-lg p-4">
            <p className="text-sm text-gray-100 whitespace-pre-wrap leading-relaxed">
              {suggestion.body}
            </p>
          </div>

          {/* Pending moderation bar */}
          {canModerate && isPending && (
            <div className="bg-amber-950/30 border border-amber-500/40 rounded-xl p-4 space-y-3">
              <div>
                <h4 className="text-sm font-semibold text-amber-200">Pending Staff Approval</h4>
                <p className="text-xs text-amber-100/75 mt-0.5">
                  Approving publishes this suggestion to the public board for community voting and DMs the author.
                </p>
              </div>
              {isSelfAuthor ? (
                <p className="text-xs text-amber-300">
                  Self-review is blocked — another moderator or admin needs to review your suggestion.
                </p>
              ) : (
                <div className="flex flex-wrap gap-2">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onApprove(suggestion)}
                    className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
                  >
                    <CheckCircleIcon className="h-4 w-4" /> Approve &amp; Publish
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onOpenReject(suggestion)}
                    className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-50"
                  >
                    <XCircleIcon className="h-4 w-4" /> Reject…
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
              className="bg-gray-800/50 border border-gray-700/80 rounded-xl p-4 space-y-4"
            >
              <div className="flex items-center justify-between gap-2">
                <h4 className="text-sm font-semibold text-white">Update Status &amp; Staff Response</h4>
                {suggestion.status_updated_by_name && (
                  <span className="text-xs text-gray-400">
                    Last updated by {suggestion.status_updated_by_name}
                  </span>
                )}
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-status`} className="block text-xs font-medium text-gray-300 mb-1">Board Status</label>
                  <select
                    id={`${fieldId}-status`}
                    value={status}
                    onChange={(e) => setStatus(e.target.value)}
                    className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
                  >
                    {PUBLIC_STATUS_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="flex items-end pb-2">
                  <label className="inline-flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={notifyAuthor}
                      onChange={(e) => setNotifyAuthor(e.target.checked)}
                      className="h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
                    />
                    DM author with this status update
                  </label>
                </div>
              </div>

              <div>
                <label htmlFor={`${fieldId}-staff-response`} className="block text-xs font-medium text-gray-300 mb-1">
                  Public Staff Response (shown on the Discord board card &amp; author DM)
                </label>
                <textarea
                  id={`${fieldId}-staff-response`}
                  rows={3}
                  maxLength={1500}
                  value={staffResponse}
                  onChange={(e) => setStaffResponse(e.target.value)}
                  placeholder="Optional public update explaining next steps, timeline, or why it was declined…"
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                />
              </div>

              <div>
                <label htmlFor={`${fieldId}-internal-note`} className="block text-xs font-medium text-gray-300 mb-1">
                  Staff-Only Internal Note (never shown publicly or in DMs)
                </label>
                <textarea
                  id={`${fieldId}-internal-note`}
                  rows={2}
                  maxLength={1500}
                  value={internalNote}
                  onChange={(e) => setInternalNote(e.target.value)}
                  placeholder="Private staff context, links, or implementation notes…"
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                />
              </div>

              <div className="flex justify-end">
                <button
                  type="submit"
                  disabled={busy}
                  className="px-4 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
                >
                  {busy ? 'Saving…' : 'Save & Sync to Discord'}
                </button>
              </div>
            </form>
          )}

          {/* Internal note for pending/rejected items */}
          {canModerate && (isPending || isRejected) && (
            <div className="bg-gray-800/40 border border-gray-700/70 rounded-xl p-4 space-y-2.5">
              <label htmlFor={`${fieldId}-pending-internal-note`} className="block text-xs font-medium text-gray-300">
                Staff-Only Internal Note (never shown publicly)
              </label>
              <textarea
                id={`${fieldId}-pending-internal-note`}
                rows={2}
                maxLength={1500}
                value={internalNote}
                onChange={(e) => setInternalNote(e.target.value)}
                placeholder="Private staff notes…"
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onSaveInternalNote(suggestion.id, internalNote)}
                  className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-50"
                >
                  Save Internal Note
                </button>
              </div>
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 p-4 border-t border-gray-800">
          <div>
            {canModerate && !confirmDelete && (
              <button
                type="button"
                disabled={busy}
                onClick={() => setConfirmDelete(true)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium text-rose-300 hover:bg-rose-950/50 border border-rose-500/30"
              >
                <TrashIcon className="h-4 w-4" /> Delete Suggestion
              </button>
            )}
            {canModerate && confirmDelete && (
              <div className="flex items-center gap-2">
                <span className="text-xs text-rose-300">Remove from DB &amp; Discord?</span>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => onDelete(suggestion.id)}
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-rose-600 hover:bg-rose-500 text-white"
                >
                  Confirm Delete
                </button>
                <button
                  type="button"
                  onClick={() => setConfirmDelete(false)}
                  className="px-2 py-1.5 rounded-lg text-xs text-gray-400 hover:text-white"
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
            className="px-4 py-2 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-50"
          >
            Close
          </button>
        </div>
      </div>
    </div>
  );
}
