import React, { useEffect, useId, useState } from 'react';
import {
  ArrowTopRightOnSquareIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  HandRaisedIcon,
  LockClosedIcon,
  LockOpenIcon,
  PaperAirplaneIcon,
  PaperClipIcon,
  UserCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import TimeDisplay from '../TimeDisplay';
import { useModalEscape } from '../modalStack';
import { safeHttpsUrl } from '../../utils/format';
import { topicLabel } from './constants';

export function AskModStatusBadge({ status }) {
  const styles = {
    open: 'bg-sky-500/20 text-sky-200 border-sky-500/40',
    claimed: 'bg-indigo-500/20 text-indigo-200 border-indigo-500/40',
    resolved: 'bg-emerald-500/20 text-emerald-200 border-emerald-500/40',
    closed: 'bg-gray-600/30 text-gray-300 border-gray-500/40',
  };
  const labels = {
    open: 'Open',
    claimed: 'Claimed',
    resolved: 'Resolved',
    closed: 'Closed',
  };
  return (
    <span
      className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-medium border ${
        styles[status] || styles.closed
      }`}
    >
      {labels[status] || status}
    </span>
  );
}

export function AskModCloseModal({ inquiry, busy, onCancel, onSubmit }) {
  const [resolved, setResolved] = useState(true);
  const [summary, setSummary] = useState('');

  useEffect(() => {
    setResolved(true);
    setSummary('');
  }, [inquiry?.id]);

  useModalEscape(Boolean(inquiry), onCancel, busy);

  if (!inquiry) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="askmod-close-title"
    >
      <div
        className="fixed inset-0 bg-black/75"
        onClick={() => !busy && onCancel?.()}
        aria-hidden="true"
      />
      <div className="relative z-10 bg-gray-900 border border-gray-700 rounded-xl max-w-lg w-full p-6 shadow-2xl space-y-4">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 id="askmod-close-title" className="text-lg font-semibold text-white">
              Close Ask a Mod #{inquiry.id}
            </h3>
            <p className="text-xs text-gray-400 mt-1">
              {inquiry.subject} · Locks and archives the private Discord thread.
            </p>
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

        <div className="space-y-2">
          <p className="text-xs font-medium text-gray-300">Outcome</p>
          <div className="flex flex-wrap gap-3">
            <label className="inline-flex items-center gap-2 text-sm text-gray-200 cursor-pointer">
              <input
                type="radio"
                name="askmod-outcome"
                checked={resolved}
                onChange={() => setResolved(true)}
                className="text-emerald-500 bg-gray-900 border-gray-600"
              />
              Resolved (question answered)
            </label>
            <label className="inline-flex items-center gap-2 text-sm text-gray-200 cursor-pointer">
              <input
                type="radio"
                name="askmod-outcome"
                checked={!resolved}
                onChange={() => setResolved(false)}
                className="text-gray-400 bg-gray-900 border-gray-600"
              />
              Closed (no further action)
            </label>
          </div>
        </div>

        <div>
          <label htmlFor="askmod-close-summary" className="block text-sm font-medium text-gray-200 mb-1">
            Closing summary (optional)
          </label>
          <textarea
            id="askmod-close-summary"
            rows={3}
            maxLength={1000}
            value={summary}
            onChange={(e) => setSummary(e.target.value)}
            placeholder="Posted inside the thread (and sent via DM if close DMs are enabled)…"
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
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
            onClick={() => onSubmit(resolved, summary.trim() || null)}
            className="px-4 py-2 rounded-lg text-sm font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
          >
            {busy ? 'Closing…' : resolved ? 'Mark Resolved & Archive' : 'Close & Archive'}
          </button>
        </div>
      </div>
    </div>
  );
}

export function AskModDetailModal({
  detail,
  currentUserId,
  busy,
  onClose,
  onOpenDossier,
  onClaimToggle,
  onReply,
  onOpenCloseModal,
  onReopen,
  onSaveInternalNote,
}) {
  const fieldId = useId();
  const [replyText, setReplyText] = useState('');
  const [internalNote, setInternalNote] = useState('');

  const inquiry = detail?.inquiry;
  const messages = detail?.messages || [];

  // Only reset the reply draft when switching to a different inquiry, so saving
  // an internal note never wipes out an in-progress reply.
  useEffect(() => {
    setReplyText('');
  }, [inquiry?.id]);

  useEffect(() => {
    setInternalNote(inquiry?.internal_note || '');
  }, [inquiry?.id, inquiry?.internal_note]);

  useModalEscape(Boolean(inquiry), onClose, busy);

  if (!inquiry) return null;

  const isActive = inquiry.status === 'open' || inquiry.status === 'claimed';
  const claimedByMe =
    currentUserId && inquiry.claimed_by && String(inquiry.claimed_by) === String(currentUserId);
  const safeThreadUrl = safeHttpsUrl(inquiry.thread_url);

  const handleReplySubmit = async (e) => {
    e.preventDefault();
    const trimmed = replyText.trim();
    if (!trimmed) return;
    const ok = await onReply(inquiry.id, trimmed);
    if (ok) {
      setReplyText('');
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="askmod-detail-title"
    >
      <div
        className="fixed inset-0 bg-black/75"
        onClick={() => !busy && onClose?.()}
        aria-hidden="true"
      />
      <div className="relative z-10 bg-gray-900 border border-gray-700 rounded-xl max-w-3xl w-full max-h-[92vh] flex flex-col shadow-2xl">
        {/* Header */}
        <div className="flex items-start justify-between gap-4 p-5 border-b border-gray-800">
          <div className="min-w-0 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-mono text-gray-400">#{inquiry.id}</span>
              <AskModStatusBadge status={inquiry.status} />
              <span className="text-xs px-2 py-0.5 rounded-full bg-gray-800 border border-gray-700 text-gray-300">
                {topicLabel(inquiry.topic)}
              </span>
              {inquiry.awaiting_staff && (
                <span className="text-xs px-2 py-0.5 rounded-full bg-amber-500/20 text-amber-200 border border-amber-500/40 font-medium">
                  Awaiting Staff Reply
                </span>
              )}
            </div>
            <h3 id="askmod-detail-title" className="text-lg font-semibold text-white break-words">
              {inquiry.subject}
            </h3>
            <div className="flex flex-wrap items-center gap-3 text-xs text-gray-400">
              <button
                type="button"
                onClick={() => onOpenDossier(inquiry.author_id)}
                className="inline-flex items-center gap-1 text-indigo-300 hover:text-indigo-200 font-medium"
              >
                <UserCircleIcon className="h-4 w-4" />
                {inquiry.author_name}
              </button>
              {inquiry.author_active_warnings > 0 && (
                <span className="inline-flex items-center gap-1 text-amber-300">
                  <ExclamationTriangleIcon className="h-3.5 w-3.5" />
                  {inquiry.author_active_warnings} active warning
                  {inquiry.author_active_warnings === 1 ? '' : 's'}
                </span>
              )}
              <span>·</span>
              <TimeDisplay value={inquiry.created_at} />
              {inquiry.claimed_by_name && (
                <>
                  <span>·</span>
                  <span className="text-indigo-300">Claimed by {inquiry.claimed_by_name}</span>
                </>
              )}
              {safeThreadUrl && (
                <>
                  <span>·</span>
                  <a
                    href={safeThreadUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-1 text-sky-300 hover:text-sky-200"
                  >
                    Open Discord Thread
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

        {/* Action Bar */}
        <div className="flex flex-wrap items-center gap-2 px-5 py-3 bg-gray-800/40 border-b border-gray-800">
          {isActive ? (
            <>
              <button
                type="button"
                disabled={busy}
                onClick={() => onClaimToggle(inquiry.id, !claimedByMe)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-indigo-600/25 hover:bg-indigo-600/40 text-indigo-200 border border-indigo-500/40 disabled:opacity-50"
              >
                <HandRaisedIcon className="h-4 w-4" />
                {claimedByMe ? 'Unclaim' : inquiry.claimed_by ? 'Take Over Claim' : 'Claim Thread'}
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => onOpenCloseModal(inquiry)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
              >
                <CheckCircleIcon className="h-4 w-4" /> Resolve / Close Thread
              </button>
            </>
          ) : (
            <button
              type="button"
              disabled={busy}
              onClick={() => onReopen(inquiry.id)}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-sky-600 hover:bg-sky-500 text-white disabled:opacity-50"
            >
              <LockOpenIcon className="h-4 w-4" /> Reopen Thread
            </button>
          )}
        </div>

        {/* Transcript & Staff Controls */}
        <div className="overflow-y-auto p-5 space-y-5 flex-1">
          {inquiry.close_summary && (
            <div className="rounded-lg bg-emerald-950/30 border border-emerald-500/35 p-3 text-xs text-emerald-100">
              <strong className="text-emerald-300">Closing Summary:</strong> {inquiry.close_summary}
            </div>
          )}

          {/* Thread Transcript */}
          <div className="space-y-3">
            <h4 className="text-xs font-semibold uppercase tracking-wide text-gray-400">
              Private Thread Transcript ({messages.length} message{messages.length === 1 ? '' : 's'})
            </h4>
            <div className="space-y-2.5">
              {messages.map((m) => (
                <div
                  key={m.id}
                  className={`rounded-xl p-3.5 border ${
                    m.is_staff
                      ? 'bg-indigo-950/35 border-indigo-500/35 ml-4'
                      : 'bg-gray-800/60 border-gray-700/80 mr-4'
                  } ${m.deleted_at ? 'opacity-65' : ''}`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs mb-1.5">
                    <div className="flex items-center gap-2">
                      <span className="font-semibold text-white">{m.author_name}</span>
                      {m.is_staff ? (
                        <span className="px-1.5 py-0.5 rounded bg-indigo-500/25 text-indigo-200 border border-indigo-500/40 text-[10px] font-medium">
                          Staff
                        </span>
                      ) : (
                        <span className="px-1.5 py-0.5 rounded bg-gray-700/70 text-gray-300 text-[10px] font-medium">
                          Member
                        </span>
                      )}
                      {m.via_dashboard && (
                        <span className="text-[10px] text-indigo-300/80">via Dashboard</span>
                      )}
                      {m.edited_at && <span className="text-[10px] text-gray-400">(edited)</span>}
                      {m.deleted_at && (
                        <span className="text-[10px] text-rose-300">(deleted in Discord)</span>
                      )}
                    </div>
                    <span className="text-gray-400">
                      <TimeDisplay value={m.created_at} />
                    </span>
                  </div>
                  {m.content && (
                    <p className="text-sm text-gray-100 whitespace-pre-wrap break-words leading-relaxed">
                      {m.content}
                    </p>
                  )}
                  {(m.attachments || []).length > 0 && (
                    <div className="flex flex-wrap gap-2 mt-2">
                      {m.attachments.map((att, idx) => {
                        const attHref = safeHttpsUrl(att.url);
                        if (!attHref) {
                          return (
                            <span
                              key={`${m.id}-att-${idx}`}
                              className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-gray-900/80 border border-gray-700 text-xs text-gray-400"
                            >
                              <PaperClipIcon className="h-3.5 w-3.5" />
                              {att.filename}
                            </span>
                          );
                        }
                        return (
                          <a
                            key={`${m.id}-att-${idx}`}
                            href={attHref}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-gray-900/80 border border-gray-700 text-xs text-sky-300 hover:text-sky-200"
                          >
                            <PaperClipIcon className="h-3.5 w-3.5" />
                            {att.filename}
                          </a>
                        );
                      })}
                    </div>
                  )}
                </div>
              ))}
            </div>
          </div>

          {/* Reply box */}
          {isActive ? (
            <form onSubmit={handleReplySubmit} className="space-y-2 pt-2 border-t border-gray-800">
              <label htmlFor={`${fieldId}-reply`} className="block text-xs font-medium text-gray-300">
                Reply into Private Discord Thread
              </label>
              <textarea
                id={`${fieldId}-reply`}
                rows={3}
                maxLength={2000}
                value={replyText}
                onChange={(e) => setReplyText(e.target.value)}
                placeholder="Write a moderator reply — it posts straight into the private Discord thread under your staff name…"
                className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus-visible:ring-2 focus-visible:ring-accent"
              />
              <div className="flex justify-end">
                <button
                  type="submit"
                  disabled={busy || !replyText.trim()}
                  className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
                >
                  <PaperAirplaneIcon className="h-4 w-4" />
                  {busy ? 'Sending…' : 'Send Reply to Thread'}
                </button>
              </div>
            </form>
          ) : (
            <div className="rounded-lg bg-gray-800/50 border border-gray-700 p-3 text-xs text-gray-400 flex items-center gap-2">
              <LockClosedIcon className="h-4 w-4 shrink-0" />
              This thread is archived. Reopen it above if you need to send another reply.
            </div>
          )}

          {/* Private Internal Note */}
          <div className="bg-gray-800/40 border border-gray-700/70 rounded-xl p-4 space-y-2.5">
            <label htmlFor={`${fieldId}-internal-note`} className="block text-xs font-medium text-gray-300">
              Staff-Only Internal Note (never posted in Discord or DMs)
            </label>
            <textarea
              id={`${fieldId}-internal-note`}
              rows={2}
              maxLength={1500}
              value={internalNote}
              onChange={(e) => setInternalNote(e.target.value)}
              placeholder="Handoff notes, context for other mods, or links to related incidents…"
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
            />
            <div className="flex justify-end">
              <button
                type="button"
                disabled={busy}
                onClick={() => onSaveInternalNote(inquiry.id, internalNote)}
                className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-50"
              >
                Save Internal Note
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
