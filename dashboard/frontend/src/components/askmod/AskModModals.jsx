import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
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
import { apiFetch } from '../../api';
import TimeDisplay from '../TimeDisplay';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { safeHttpsUrl } from '../../utils/format';
import { topicLabel } from './constants';

export function AskModSlaBadge({ remindedAt }) {
  return (
    <span
      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-semibold bg-clay-bg text-clay-ink border border-clay-border"
      title={
        remindedAt
          ? 'This unclaimed thread exceeded the SLA target and triggered a staff reminder.'
          : 'This unclaimed open thread has exceeded the configured SLA target.'
      }
    >
      <span aria-hidden="true">⏰</span>
      <span>Over SLA</span>
    </span>
  );
}

export function AskModStatusBadge({ status }) {
  const styles = {
    open: 'bg-sky-bg text-sky-ink border-sky-border',
    claimed: 'bg-accent-soft text-accent-ink border-accent-border',
    resolved: 'bg-sage-bg text-sage-ink border-sage-border',
    closed: 'bg-inset text-ink-muted border-line',
  };
  const labels = {
    open: 'Open',
    claimed: 'Claimed',
    resolved: 'Resolved',
    closed: 'Closed',
  };
  return (
    <span
      className={`inline-flex items-center px-2 py-0.5 rounded-md text-xs font-semibold border ${
        styles[status] || styles.closed
      }`}
    >
      {labels[status] || status}
    </span>
  );
}

export function AskModCloseModal({ inquiry, busy, onCancel, onSubmit }) {
  const dialogRef = useRef(null);
  const [resolved, setResolved] = useState(true);
  const [summary, setSummary] = useState('');

  useEffect(() => {
    setResolved(true);
    setSummary('');
  }, [inquiry?.id]);

  useFocusTrap(dialogRef, Boolean(inquiry));
  useModalEscape(Boolean(inquiry), onCancel, busy);

  if (!inquiry) return null;

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="askmod-close-title"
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
        className="relative z-10 bg-card border border-line rounded-2xl max-w-lg w-full max-h-[calc(100dvh-2rem)] overflow-y-auto overscroll-contain [overflow-wrap:anywhere] focus:outline-none"
        style={{ boxShadow: 'var(--shadow-dialog)' }}
      >
        <div className="flex items-start justify-between gap-3 px-5 py-4 border-b border-line bg-card">
          <div className="min-w-0">
            <h3 id="askmod-close-title" className="font-display text-lg font-bold text-ink">
              Close Ask a Mod <span className="font-mono tabular-nums">#{inquiry.id}</span>
            </h3>
            <p className="text-xs text-ink-muted mt-1">
              {inquiry.subject} · Locks and archives the private Discord thread.
            </p>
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

        <div className="p-5 space-y-4">
          <div className="space-y-2">
            <p className="text-xs font-semibold uppercase tracking-[0.06em] text-ink-muted">
              Outcome
            </p>
            <div className="flex flex-wrap gap-4">
              <label className="inline-flex items-center gap-2 text-sm text-ink cursor-pointer">
                <input
                  type="radio"
                  name="askmod-outcome"
                  checked={resolved}
                  onChange={() => setResolved(true)}
                  className="accent-accent border-line bg-card"
                />
                Resolved (question answered)
              </label>
              <label className="inline-flex items-center gap-2 text-sm text-ink cursor-pointer">
                <input
                  type="radio"
                  name="askmod-outcome"
                  checked={!resolved}
                  onChange={() => setResolved(false)}
                  className="accent-accent border-line bg-card"
                />
                Closed (no further action)
              </label>
            </div>
          </div>

          <div>
            <label htmlFor="askmod-close-summary" className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Closing summary (optional)
            </label>
            <p id="askmod-close-audience" className="text-xs text-ink-secondary mb-2">
              Members can read this in the thread and may receive it by DM. Use the staff-only note for private details.
            </p>
            <textarea
              aria-describedby="askmod-close-audience"
              id="askmod-close-summary"
              rows={3}
              maxLength={1000}
              value={summary}
              onChange={(e) => setSummary(e.target.value)}
              placeholder="Summarize the outcome for the member..."
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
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
            onClick={() => onSubmit(resolved, summary.trim() || null)}
            className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            {busy ? 'Closing...' : resolved ? 'Mark Resolved & Archive' : 'Close & Archive'}
          </button>
        </div>
      </div>
      </div>
    </ModalPortal>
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
  const dialogRef = useRef(null);
  const pageReqRef = useRef(0);
  const [replyText, setReplyText] = useState('');
  const replyAttempt = useRef(null);
  const [internalNote, setInternalNote] = useState('');
  const [earlierMessages, setEarlierMessages] = useState([]);
  const [laterMessages, setLaterMessages] = useState([]);
  const [earliestOffset, setEarliestOffset] = useState(0);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loadError, setLoadError] = useState(null);

  const inquiry = detail?.inquiry;
  const baseMessages = useMemo(() => detail?.messages || [], [detail]);
  const initialOffset = typeof detail?.offset === 'number' ? detail.offset : 0;

  // Only reset the reply draft when switching to a different inquiry, so saving
  // an internal note never wipes out an in-progress reply.
  useEffect(() => {
    replyAttempt.current = null;
    setReplyText('');
  }, [inquiry?.id, inquiry?.guild_id]);

  useEffect(() => {
    setInternalNote(inquiry?.internal_note || '');
  }, [inquiry?.id, inquiry?.internal_note]);

  useEffect(() => {
    pageReqRef.current += 1;
    setEarlierMessages([]);
    setLaterMessages([]);
    setEarliestOffset(initialOffset);
    setLoadingMore(false);
    setLoadError(null);
  }, [detail, initialOffset]);

  const messages = useMemo(() => {
    const seen = new Set();
    const combined = [];
    for (const m of [...earlierMessages, ...baseMessages, ...laterMessages]) {
      if (!seen.has(m.id)) {
        seen.add(m.id);
        combined.push(String(m.author_id) === '0'
          ? { id: m.id, created_at: m.created_at, is_staff: m.is_staff, erased: true }
          : m);
      }
    }
    return combined;
  }, [earlierMessages, baseMessages, laterMessages]);

  useFocusTrap(dialogRef, Boolean(inquiry));
  useModalEscape(Boolean(inquiry), onClose, busy);

  if (!inquiry) return null;

  const totalMessages = detail?.messages_total ?? detail?.total_count ?? messages.length;
  const pageSize = detail?.limit || 200;
  const loadedEndOffset = initialOffset + baseMessages.length + laterMessages.length;
  const hasEarlier = earliestOffset > 0;
  const hasLater = loadedEndOffset < totalMessages;

  const handleLoadEarlier = async () => {
    if (loadingMore || !hasEarlier) return;
    const reqId = ++pageReqRef.current;
    const fetchLimit = Math.min(pageSize, earliestOffset);
    const nextOffset = Math.max(0, earliestOffset - fetchLimit);
    setLoadingMore(true);
    setLoadError(null);
    try {
      const res = await apiFetch(
        `/api/ask-mod/inquiries/${inquiry.id}?offset=${nextOffset}&limit=${fetchLimit}&tail=false`
      );
      if (pageReqRef.current !== reqId) return;
      const incoming = res?.messages || [];
      setEarlierMessages((prev) => [...incoming, ...prev]);
      setEarliestOffset(typeof res?.offset === 'number' ? res.offset : nextOffset);
    } catch (err) {
      if (pageReqRef.current !== reqId) return;
      setLoadError(err?.message || 'Could not load earlier messages.');
    } finally {
      if (pageReqRef.current === reqId) {
        setLoadingMore(false);
      }
    }
  };

  const handleLoadLater = async () => {
    if (loadingMore || !hasLater) return;
    const reqId = ++pageReqRef.current;
    setLoadingMore(true);
    setLoadError(null);
    try {
      const res = await apiFetch(
        `/api/ask-mod/inquiries/${inquiry.id}?offset=${loadedEndOffset}&limit=${pageSize}&tail=false`
      );
      if (pageReqRef.current !== reqId) return;
      const incoming = res?.messages || [];
      setLaterMessages((prev) => [...prev, ...incoming]);
    } catch (err) {
      if (pageReqRef.current !== reqId) return;
      setLoadError(err?.message || 'Could not load more messages.');
    } finally {
      if (pageReqRef.current === reqId) {
        setLoadingMore(false);
      }
    }
  };

  const erased = String(inquiry.author_id) === '0';
  const isActive = inquiry.status === 'open' || inquiry.status === 'claimed';
  const claimedByMe =
    currentUserId && inquiry.claimed_by && String(inquiry.claimed_by) === String(currentUserId);
  const safeThreadUrl = safeHttpsUrl(inquiry.thread_url);

  const handleReplySubmit = async (e) => {
    e.preventDefault();
    const trimmed = replyText.trim();
    if (!trimmed || busy) return;
    // Reuse one random token for retries of the same draft, never persist the draft.
    if (replyAttempt.current?.text !== trimmed) {
      const bytes = crypto.getRandomValues(new Uint8Array(16));
      const token = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
      replyAttempt.current = { text: trimmed, token };
    }
    const attempt = replyAttempt.current;
    const ok = await onReply(inquiry.id, trimmed, attempt.token);
    if (ok && attempt === replyAttempt.current) {
      replyAttempt.current = null;
      setReplyText('');
    }
  };

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="askmod-detail-title"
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
        className="relative z-10 bg-card border border-line rounded-2xl max-w-3xl w-full max-h-[calc(100dvh-2rem)] overflow-y-auto overscroll-contain [overflow-wrap:anywhere] focus:outline-none"
        style={{ boxShadow: 'var(--shadow-dialog)' }}
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-4 px-5 py-4 border-b border-line bg-card">
          <div className="min-w-0 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-mono text-ink-muted tabular-nums">#{inquiry.id}</span>
              <AskModStatusBadge status={inquiry.status} />
              <span className="text-xs px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary">
                {topicLabel(inquiry.topic)}
              </span>
              {inquiry.awaiting_staff && (
                <span className="text-xs px-2 py-0.5 rounded-md bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                  Awaiting Staff Reply
                </span>
              )}
              {inquiry.sla_breached && (
                <AskModSlaBadge remindedAt={inquiry.sla_reminded_at} />
              )}
            </div>
            <h3 id="askmod-detail-title" className="font-display text-lg font-bold text-ink break-words">
              {erased ? 'Erased thread' : inquiry.subject}
            </h3>
            <div className="flex flex-wrap items-center gap-3 text-xs text-ink-muted">
              <button
                type="button"
                disabled={erased}
                onClick={() => onOpenDossier(inquiry.author_id)}
                className="inline-flex items-center gap-1 text-accent-ink enabled:hover:underline disabled:text-ink-muted font-semibold"
              >
                <UserCircleIcon className="h-4 w-4" aria-hidden="true" />
                {erased ? 'Deleted member' : inquiry.author_name}
              </button>
              {inquiry.author_active_warnings > 0 && (
                <span className="inline-flex items-center gap-1 text-ochre-ink font-semibold font-mono tabular-nums">
                  <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  {inquiry.author_active_warnings} active warning
                  {inquiry.author_active_warnings === 1 ? '' : 's'}
                </span>
              )}
              <span>·</span>
              <TimeDisplay value={inquiry.created_at} />
              {inquiry.claimed_by_name && (
                <>
                  <span>·</span>
                  <span className="text-accent-ink font-medium">
                    Claimed by {inquiry.claimed_by_name}
                  </span>
                </>
              )}
              {inquiry.sla_delivery_status === 'failed' && (
                <span role="status">SLA alert delivery failed. The bot retries while this inquiry is open and unclaimed. Check its alert channel permissions.</span>
              )}
              {inquiry.sla_delivery_status === 'unconfirmed' && (
                <span role="status">SLA alert delivery unconfirmed. Check the alert channel in Discord before posting another reminder.</span>
              )}
              {inquiry.sla_reminded_at && (
                <>
                  <span>·</span>
                  <span className="text-clay-ink font-medium">
                    SLA alert sent <TimeDisplay value={inquiry.sla_reminded_at} />
                  </span>
                </>
              )}
              {!erased && safeThreadUrl && (
                <>
                  <span>·</span>
                  <a
                    href={safeThreadUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-1 text-sky-ink hover:underline font-medium"
                  >
                    Open Discord Thread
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

        {erased ? (
          <p className="p-5 text-sm text-ink-secondary">
            This thread was erased and cannot be reopened.
          </p>
        ) : (
          <>
        {/* Action Bar */}
        <div className="flex flex-wrap items-center gap-2 px-5 py-3 bg-inset/40 border-b border-line">
          {isActive ? (
            <>
              <button
                type="button"
                disabled={busy}
                onClick={() => onClaimToggle(inquiry.id, !claimedByMe, inquiry.claimed_by)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border disabled:opacity-50"
              >
                <HandRaisedIcon className="h-4 w-4" aria-hidden="true" />
                {claimedByMe ? 'Unclaim' : inquiry.claimed_by ? 'Take Over Claim' : 'Claim Thread'}
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => onOpenCloseModal(inquiry)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                <CheckCircleIcon className="h-4 w-4" aria-hidden="true" /> Resolve / Close Thread
              </button>
            </>
          ) : (
            <button
              type="button"
              disabled={busy}
              onClick={() => onReopen(inquiry.id)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
            >
              <LockOpenIcon className="h-4 w-4" aria-hidden="true" /> Reopen Thread
            </button>
          )}
        </div>

        {/* Transcript & Staff Controls */}
        <div className="divide-y divide-line bg-card">
          {inquiry.close_summary && (
            <div className="bg-sage-bg px-5 py-3.5 text-xs text-sage-ink">
              <strong className="font-semibold">Closing Summary:</strong> {inquiry.close_summary}
            </div>
          )}

          {/* Thread Transcript */}
          <div className="p-5 space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted tabular-nums">
                Private Thread Transcript ({totalMessages} message{totalMessages === 1 ? '' : 's'})
                {messages.length < totalMessages && (
                  <span className="ml-1.5 text-ink-secondary">
                    · Showing {messages.length} of {totalMessages}
                  </span>
                )}
              </h4>
              {hasEarlier && (
                <button
                  type="button"
                  disabled={loadingMore || busy}
                  onClick={handleLoadEarlier}
                  className="wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  {loadingMore ? 'Loading...' : `Load earlier messages (${earliestOffset} older)`}
                </button>
              )}
            </div>
            {loadError && (
              <p className="text-xs text-clay-ink font-medium">{loadError}</p>
            )}
            <div className="space-y-2.5">
              {messages.map((m) => (
                <div
                  key={m.id}
                  className={`rounded-xl p-3.5 border ${
                    m.is_staff
                      ? 'bg-accent-soft/45 border-accent-border ml-4'
                      : 'bg-inset/45 border-line mr-4'
                  } ${m.deleted_at ? 'opacity-65' : ''}`}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs mb-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-ink">{m.deleted_at || m.erased ? 'Deleted message' : m.author_name}</span>
                      {m.is_staff ? (
                        <span className="px-1.5 py-0.5 rounded bg-accent-soft text-accent-ink border border-accent-border text-[10px] font-semibold">
                          Staff
                        </span>
                      ) : (
                        <span className="px-1.5 py-0.5 rounded bg-card text-ink-secondary border border-line text-[10px] font-semibold">
                          Member
                        </span>
                      )}
                      {m.via_dashboard && (
                        <span className="text-[10px] text-accent-ink font-medium">via Dashboard</span>
                      )}
                      {m.edited_at && <span className="text-[10px] text-ink-muted">(edited)</span>}
                      {m.deleted_at && (
                        <span className="text-[10px] text-clay-ink font-medium">(deleted in Discord)</span>
                      )}
                    </div>
                    <span className="text-ink-muted">
                      <TimeDisplay value={m.created_at} />
                    </span>
                  </div>
                  {!m.deleted_at && m.content && (
                    <p className="text-sm text-ink whitespace-pre-wrap break-words leading-relaxed">
                      {m.content}
                    </p>
                  )}
                  {!m.deleted_at && (m.attachments || []).length > 0 && (
                    <div className="flex flex-wrap gap-2 mt-2">
                      {m.attachments.map((att, idx) => {
                        const attHref = safeHttpsUrl(att.url);
                        if (!attHref) {
                          return (
                            <span
                              key={`${m.id}-att-${idx}`}
                              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-card border border-line text-xs text-ink-muted"
                            >
                              <PaperClipIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
                            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-card hover:bg-hover border border-line text-xs text-sky-ink font-medium"
                          >
                            <PaperClipIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            {att.filename}
                          </a>
                        );
                      })}
                    </div>
                  )}
                </div>
              ))}
            </div>
            {hasLater && (
              <div className="pt-2 flex justify-center">
                <button
                  type="button"
                  disabled={loadingMore || busy}
                  onClick={handleLoadLater}
                  className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  {loadingMore
                    ? 'Loading...'
                    : `Load more messages (${totalMessages - loadedEndOffset} remaining)`}
                </button>
              </div>
            )}
          </div>

          {/* Reply box */}
          <div className="p-5">
            {isActive ? (
              <form onSubmit={handleReplySubmit} className="space-y-2.5">
                <label htmlFor={`${fieldId}-reply`} className="block text-xs font-semibold text-ink-secondary">
                  Reply into Private Discord Thread
                </label>
                <textarea
                  id={`${fieldId}-reply`}
                  rows={3}
                  maxLength={2000}
                  value={replyText}
                  disabled={busy}
                  onChange={(e) => setReplyText(e.target.value)}
                  placeholder="Write a moderator reply. It posts straight into the private Discord thread under your staff name..."
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
                <div className="flex justify-end">
                  <button
                    type="submit"
                    disabled={busy || !replyText.trim()}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
                  >
                    <PaperAirplaneIcon className="h-4 w-4" aria-hidden="true" />
                    {busy ? 'Sending...' : 'Send Reply to Thread'}
                  </button>
                </div>
              </form>
            ) : (
              <div className="rounded-lg bg-inset border border-line px-4 py-3 text-xs text-ink-muted flex items-center gap-2">
                <LockClosedIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                This thread is archived. Reopen it above if you need to send another reply.
              </div>
            )}
          </div>

          {/* Private Internal Note */}
          <div className="bg-inset/35 p-5 space-y-2.5">
            <label htmlFor={`${fieldId}-internal-note`} className="block text-xs font-semibold text-ink-secondary">
              Staff-Only Internal Note (never posted in Discord or DMs)
            </label>
            <textarea
              id={`${fieldId}-internal-note`}
              rows={2}
              maxLength={1500}
              value={internalNote}
              disabled={busy}
              onChange={(e) => setInternalNote(e.target.value)}
              placeholder="Handoff notes, context for other mods, or links to related incidents..."
              className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
            />
            <div className="flex justify-end">
              <button
                type="button"
                disabled={busy}
                onClick={() => onSaveInternalNote(inquiry.id, internalNote)}
                className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                Save Internal Note
              </button>
            </div>
          </div>
        </div>
          </>
        )}
      </div>
      </div>
    </ModalPortal>
  );
}
