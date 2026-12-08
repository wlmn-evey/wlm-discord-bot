import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  CheckCircleIcon,
  ClockIcon,
  DocumentTextIcon,
  ExclamationTriangleIcon,
  LockClosedIcon,
  TagIcon,
  TrashIcon,
  UserCircleIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import TimeDisplay from '../TimeDisplay';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { safeHttpsUrl } from '../../utils/format';

export function StatusBadge({ status }) {
  const styles = {
    pending: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    approved: 'bg-sage-bg text-sage-ink border-sage-border',
    rejected: 'bg-clay-bg text-clay-ink border-clay-border',
    closed: 'bg-inset text-ink-muted border-line',
  };
  return (
    <span
      className={`inline-flex items-center px-2 py-0.5 rounded-md text-xs font-semibold border capitalize ${
        styles[status] || styles.closed
      }`}
    >
      {status}
    </span>
  );
}

export function RejectFeedbackModal({ target, busy, onCancel, onSubmit }) {
  const dialogRef = useRef(null);
  const [reason, setReason] = useState('');
  const [deleteDiscordMessage, setDeleteDiscordMessage] = useState(false);

  useEffect(() => {
    setReason('');
    setDeleteDiscordMessage(
      Boolean(target && target.kind === 'answer' && target.item?.forum_message_id)
    );
  }, [target]);

  useFocusTrap(dialogRef, Boolean(target));
  useModalEscape(Boolean(target), onCancel, busy);

  if (!target) return null;

  const isQuestion = target.kind === 'question';
  const hasForumMsg = !isQuestion && Boolean(target.item?.forum_message_id);

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[62] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="qa-reject-modal-title"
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
            <h3 id="qa-reject-modal-title" className="font-display text-lg font-bold text-ink">
              Reject {isQuestion ? 'Question' : 'Answer'}{' '}
              <span className="font-mono tabular-nums">#{target.id}</span>
            </h3>
            <p className="text-xs text-ink-muted mt-1">{target.preview}</p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-40"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div className="p-5 space-y-4">
          <div>
            <label htmlFor="qa-reject-reason" className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Feedback for the author (optional)
            </label>
            <textarea
              id="qa-reject-reason"
              rows={4}
              maxLength={500}
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              placeholder="Explain gently why this wasn't approved (sent privately via DM)..."
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
            />
            <p className="text-xs text-ink-muted mt-1">
              {isQuestion
                ? 'The author can edit and resubmit from /qa mine.'
                : 'The author will receive this feedback privately if their DMs are open.'}
            </p>
          </div>

          {hasForumMsg && (
            <label className="flex items-center gap-2 text-xs text-ink cursor-pointer select-none">
              <input
                type="checkbox"
                checked={deleteDiscordMessage}
                onChange={(e) => setDeleteDiscordMessage(e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Also delete this message from the Discord Forum thread
            </label>
          )}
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
            onClick={() => onSubmit(reason.trim() || null, deleteDiscordMessage)}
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

export function CloseQuestionModal({ question, busy, onCancel, onSubmit }) {
  const dialogRef = useRef(null);
  const [reason, setReason] = useState('');
  const [internalNote, setInternalNote] = useState('');

  useEffect(() => {
    setReason('');
    setInternalNote('');
  }, [question]);

  useFocusTrap(dialogRef, Boolean(question));
  useModalEscape(Boolean(question), onCancel, busy);

  if (!question) return null;

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[62] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="qa-close-modal-title"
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
            <h3 id="qa-close-modal-title" className="font-display text-lg font-bold text-ink">
              Close Question <span className="font-mono tabular-nums">#{question.id}</span>
            </h3>
            <p className="text-xs text-ink-muted mt-1">{question.title}</p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onCancel}
            className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-40"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div className="p-5 space-y-4">
          <div>
            <label htmlFor="qa-close-reason" className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Public close reason <span className="text-clay-ink">*</span>
            </label>
            <textarea
              id="qa-close-reason"
              rows={3}
              maxLength={500}
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              placeholder="Shown publicly on the closed question and DM'd to the author..."
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>

          <div>
            <label htmlFor="qa-close-internal" className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Internal staff note (optional, never shown publicly)
            </label>
            <textarea
              id="qa-close-internal"
              rows={2}
              maxLength={500}
              value={internalNote}
              onChange={(e) => setInternalNote(e.target.value)}
              placeholder="Private staff context..."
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
            disabled={busy || !reason.trim()}
            onClick={() => onSubmit(reason.trim(), internalNote.trim() || null)}
            className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            {busy ? 'Closing...' : 'Close Question'}
          </button>
        </div>
      </div>
      </div>
    </ModalPortal>
  );
}

export function QuestionDetailModal({
  detail,
  loading,
  allTags,
  canModerate,
  currentUserId,
  busy,
  onClose,
  onOpenDossier,
  onApproveQuestion,
  onRejectQuestion,
  onCloseQuestion,
  onSaveTags,
  onSyncForum,
  onApproveAnswer,
  onRejectAnswer,
  onModerateResponseAction,
}) {
  const dialogRef = useRef(null);
  const pageReqRef = useRef(0);
  const [selectedTagIds, setSelectedTagIds] = useState([]);
  const [tagsDirty, setTagsDirty] = useState(false);
  const [extraAnswers, setExtraAnswers] = useState([]);
  const [loadingMoreAnswers, setLoadingMoreAnswers] = useState(false);
  const [loadMoreError, setLoadMoreError] = useState(null);

  useEffect(() => {
    pageReqRef.current += 1;
    setExtraAnswers([]);
    setLoadingMoreAnswers(false);
    setLoadMoreError(null);
    if (detail?.question) {
      setSelectedTagIds((detail.question.tags || []).map((t) => t.id));
      setTagsDirty(false);
    }
  }, [detail]);

  const allAnswers = useMemo(() => {
    const base = detail?.answers || [];
    if (extraAnswers.length === 0) return base;
    const seen = new Set();
    const combined = [];
    for (const ans of [...base, ...extraAnswers]) {
      if (!seen.has(ans.id)) {
        seen.add(ans.id);
        combined.push(ans);
      }
    }
    return combined;
  }, [detail, extraAnswers]);

  useFocusTrap(dialogRef, Boolean(detail || loading));
  useModalEscape(Boolean(detail || loading), onClose, busy);

  if (!detail && !loading) return null;

  const q = detail?.question;
  const answersTotal = detail?.answers_total ?? detail?.total_count ?? allAnswers.length;
  const answerPageSize = detail?.limit || 100;
  const hasMoreAnswers = Boolean(q) && allAnswers.length < answersTotal;

  const handleLoadMoreAnswers = async () => {
    if (!q || loadingMoreAnswers || !hasMoreAnswers) return;
    const reqId = ++pageReqRef.current;
    const nextOffset = (typeof detail?.offset === 'number' ? detail.offset : 0) + allAnswers.length;
    setLoadingMoreAnswers(true);
    setLoadMoreError(null);
    try {
      const res = await apiFetch(
        `/api/qa/questions/${q.id}?offset=${nextOffset}&limit=${answerPageSize}`
      );
      if (pageReqRef.current !== reqId) return;
      const incoming = res?.answers || [];
      if (incoming.length > 0) {
        setExtraAnswers((prev) => [...prev, ...incoming]);
      }
    } catch (err) {
      if (pageReqRef.current !== reqId) return;
      setLoadMoreError(err?.message || 'Could not load more responses.');
    } finally {
      if (pageReqRef.current === reqId) {
        setLoadingMoreAnswers(false);
      }
    }
  };
  const isSelfQuestion = q && currentUserId && String(q.author_id) === String(currentUserId);
  const forumPostUrl = q?.forum_thread_id
    ? safeHttpsUrl(`https://discord.com/channels/${q.guild_id}/${q.forum_thread_id}`)
    : null;

  const toggleTag = (tagId) => {
    setSelectedTagIds((prev) => {
      if (prev.includes(tagId)) {
        setTagsDirty(true);
        return prev.filter((id) => id !== tagId);
      }
      if (prev.length >= 5) return prev;
      setTagsDirty(true);
      return [...prev, tagId];
    });
  };

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[60] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-label="Question details"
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
        className="relative z-10 bg-card border border-line rounded-2xl max-w-3xl w-full max-h-[90vh] flex flex-col overflow-hidden focus:outline-none"
        style={{ boxShadow: 'var(--shadow-dialog)' }}
      >
        <div className="flex items-start justify-between gap-4 px-5 py-4 border-b border-line bg-card">
          {loading ? (
            <p className="text-sm text-ink-muted">Loading question...</p>
          ) : (
            <div className="min-w-0 space-y-1.5">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-mono text-ink-muted tabular-nums">#{q.id}</span>
                <StatusBadge status={q.status} />
                <span className="text-xs px-2 py-0.5 rounded-md bg-inset text-ink-secondary border border-line">
                  {q.category_name}
                </span>
                <span className="text-xs text-ink-muted">
                  {q.show_author_name ? 'Public: Name shown' : 'Public: Anonymous'}
                </span>
                {forumPostUrl && (
                  <a
                    href={forumPostUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="inline-flex items-center gap-1 text-xs px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border hover:bg-accent-soft-hover font-semibold"
                  >
                    Forum Post <ArrowTopRightOnSquareIcon className="h-3 w-3" aria-hidden="true" />
                  </a>
                )}
              </div>
              <h3 className="font-display text-lg font-bold text-ink break-words">{q.title}</h3>
              <p className="text-xs text-ink-muted flex flex-wrap items-center gap-x-2 gap-y-1">
                <span>
                  Submitted by{' '}
                  {canModerate && onOpenDossier ? (
                    <button
                      type="button"
                      onClick={() => onOpenDossier(q.author_id)}
                      className="text-accent-ink hover:underline font-semibold"
                    >
                      {q.author_name}
                    </button>
                  ) : (
                    <span className="text-ink font-semibold">{q.author_name}</span>
                  )}
                </span>
                <span>·</span>
                <TimeDisplay value={q.created_at} />
                <span>·</span>
                <span className="font-mono tabular-nums">{q.vote_score} votes</span>
                <span>·</span>
                <span className="font-mono tabular-nums">{q.view_count} views</span>
                <span>·</span>
                <span className="font-mono tabular-nums">{q.answer_count} answers</span>
              </p>
            </div>
          )}
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-40"
            aria-label="Close details"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        {!loading && q && (
          <div className="overflow-y-auto divide-y divide-line flex-1 bg-card">
            <div className="p-5 space-y-4">
              <div className="text-sm text-ink whitespace-pre-wrap leading-relaxed">
                {q.body}
              </div>

              {q.moderation_reason && (
                <div className="bg-clay-bg border border-clay-border rounded-lg p-3.5 text-xs text-clay-ink">
                  <strong className="block mb-0.5 font-semibold">Moderation feedback:</strong>
                  {q.moderation_reason}
                </div>
              )}

              {q.close_reason && (
                <div className="bg-inset/55 border border-line rounded-lg p-3.5 text-xs text-ink space-y-1">
                  <div>
                    <strong className="font-semibold">Public close reason:</strong> {q.close_reason}
                  </div>
                  {q.internal_close_note && (
                    <div className="text-ochre-ink">
                      <strong className="font-semibold">Internal staff note:</strong>{' '}
                      {q.internal_close_note}
                    </div>
                  )}
                </div>
              )}
            </div>

            {/* Tag management */}
            <div className="bg-inset/30 px-5 py-4 space-y-2.5">
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted inline-flex items-center gap-1.5 tabular-nums">
                  <TagIcon className="h-4 w-4" aria-hidden="true" /> Tags ({selectedTagIds.length}/5)
                </span>
                {canModerate && tagsDirty && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onSaveTags(q.id, selectedTagIds)}
                    className="wlm-pressable px-3 py-1 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                  >
                    Save Tags
                  </button>
                )}
              </div>
              {allTags.length === 0 ? (
                <p className="text-xs text-ink-muted">No tags created yet.</p>
              ) : (
                <div className="flex flex-wrap gap-1.5">
                  {allTags.map((tag) => {
                    const active = selectedTagIds.includes(tag.id);
                    return (
                      <button
                        key={tag.id}
                        type="button"
                        disabled={!canModerate || busy}
                        onClick={() => toggleTag(tag.id)}
                        className={`px-2.5 py-1 rounded-md text-xs font-semibold border transition-colors ${
                          active
                            ? 'bg-accent-soft text-accent-ink border-accent-border'
                            : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
                        } disabled:cursor-default`}
                      >
                        #{tag.name}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Staff action buttons */}
            {canModerate && (
              <div className="px-5 py-3.5 bg-card flex flex-wrap items-center gap-2">
                {q.status === 'pending' && (
                  <>
                    <button
                      type="button"
                      disabled={busy || isSelfQuestion}
                      title={
                        isSelfQuestion
                          ? 'You cannot moderate your own question.'
                          : 'Approve question'
                      }
                      onClick={() => onApproveQuestion(q)}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                    >
                      <CheckCircleIcon className="h-4 w-4" aria-hidden="true" /> Approve Question
                    </button>
                    <button
                      type="button"
                      disabled={busy || isSelfQuestion}
                      title={
                        isSelfQuestion
                          ? 'You cannot moderate your own question.'
                          : 'Reject question'
                      }
                      onClick={() => onRejectQuestion(q)}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                    >
                      <XCircleIcon className="h-4 w-4" aria-hidden="true" /> Reject
                    </button>
                  </>
                )}
                {q.status !== 'closed' && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onCloseQuestion(q)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    <LockClosedIcon className="h-4 w-4" aria-hidden="true" /> Close Question
                  </button>
                )}
                {(q.status === 'approved' || q.status === 'closed') && onSyncForum && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onSyncForum(q)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border disabled:opacity-40"
                  >
                    <ArrowPathIcon className="h-4 w-4" aria-hidden="true" />
                    {q.forum_thread_id ? 'Refresh Forum Post' : 'Publish to Forum'}
                  </button>
                )}
                {isSelfQuestion && q.status === 'pending' && (
                  <span className="text-xs font-medium text-ochre-ink">
                    Self-review is blocked. Another moderator must review your submission.
                  </span>
                )}
              </div>
            )}

            {/* Answers */}
            <div className="divide-y divide-line">
              <div className="bg-inset/35 px-5 py-3 flex flex-wrap items-center justify-between gap-2">
                <h4 className="font-display text-sm font-bold text-ink">
                  Answers{' '}
                  <span className="font-mono text-ink-muted tabular-nums">
                    ({answersTotal})
                  </span>
                </h4>
                {hasMoreAnswers && (
                  <span className="text-xs font-mono text-ink-muted tabular-nums">
                    Showing {allAnswers.length} of {answersTotal}
                  </span>
                )}
              </div>
              {allAnswers.length === 0 ? (
                <p className="px-5 py-6 text-xs text-ink-muted">No answers submitted yet.</p>
              ) : (
                allAnswers.map((ans) => {
                  const isSelfAns =
                    currentUserId && String(ans.author_id) === String(currentUserId);
                  const isTimedOut = Boolean(ans.author_timed_out_until);
                  return (
                    <div key={ans.id} className="px-5 py-4 space-y-2.5 bg-card">
                      <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
                        <span className="font-mono tabular-nums">#{ans.id}</span>
                        <StatusBadge status={ans.status} />
                        {ans.source === 'forum' &&
                          (() => {
                            const forumReplyUrl =
                              q.forum_thread_id && ans.forum_message_id
                                ? safeHttpsUrl(
                                    `https://discord.com/channels/${q.guild_id}/${q.forum_thread_id}/${ans.forum_message_id}`
                                  )
                                : null;
                            return forumReplyUrl ? (
                              <a
                                href={forumReplyUrl}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border hover:bg-accent-soft-hover font-semibold"
                              >
                                Forum Reply{' '}
                                <ArrowTopRightOnSquareIcon className="h-3 w-3" aria-hidden="true" />
                              </a>
                            ) : (
                              <span className="px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border font-semibold">
                                Forum Reply
                              </span>
                            );
                          })()}
                        {ans.is_accepted && (
                          <span className="px-2 py-0.5 rounded-md bg-sage-bg text-sage-ink border border-sage-border font-semibold">
                            Accepted
                          </span>
                        )}
                        {canModerate && onOpenDossier ? (
                          <button
                            type="button"
                            onClick={() => onOpenDossier(ans.author_id, ans.author_name)}
                            className="text-accent-ink hover:underline font-semibold"
                          >
                            {ans.author_name}
                          </button>
                        ) : (
                          <span className="text-ink font-semibold">{ans.author_name}</span>
                        )}
                        <span>({ans.show_author_name ? 'Name shown' : 'Anonymous'})</span>
                        {isTimedOut && (
                          <span className="px-2 py-0.5 rounded-md bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                            Timed Out
                          </span>
                        )}
                        {ans.author_active_warnings > 0 && (
                          <span className="px-2 py-0.5 rounded-md bg-ochre-bg text-ochre-ink border border-ochre-border font-mono font-semibold tabular-nums">
                            {ans.author_active_warnings} warn
                            {ans.author_active_warnings === 1 ? '' : 's'}
                          </span>
                        )}
                        <span className="font-mono tabular-nums">· {ans.vote_score} votes</span>
                        <span>
                          · <TimeDisplay value={ans.created_at} />
                        </span>
                      </div>

                      <p className="text-sm text-ink whitespace-pre-wrap leading-relaxed">
                        {ans.body}
                      </p>
                      {ans.moderation_reason && (
                        <p className="text-xs text-clay-ink font-medium">
                          Feedback: {ans.moderation_reason}
                        </p>
                      )}

                      {canModerate && (
                        <div className="flex flex-wrap items-center justify-between gap-2 pt-2.5 border-t border-line">
                          {/* Response content controls */}
                          <div className="flex flex-wrap items-center gap-1.5">
                            {ans.status === 'pending' && (
                              <>
                                <button
                                  type="button"
                                  disabled={busy || isSelfAns}
                                  title={
                                    isSelfAns ? 'Cannot moderate your own answer' : 'Approve answer'
                                  }
                                  onClick={() => onApproveAnswer(ans)}
                                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                                >
                                  <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" /> Approve
                                </button>
                                <button
                                  type="button"
                                  disabled={busy || isSelfAns}
                                  title={
                                    isSelfAns ? 'Cannot moderate your own answer' : 'Reject answer'
                                  }
                                  onClick={() => onRejectAnswer(ans)}
                                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                                >
                                  <XCircleIcon className="h-3.5 w-3.5" aria-hidden="true" /> Reject
                                </button>
                              </>
                            )}
                            {ans.status === 'approved' && (
                              <button
                                type="button"
                                disabled={busy || isSelfAns}
                                title={
                                  isSelfAns
                                    ? 'Cannot moderate your own answer'
                                    : 'Hide/reject this response from Q&A'
                                }
                                onClick={() => onRejectAnswer(ans)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border disabled:opacity-40"
                              >
                                <XCircleIcon className="h-3.5 w-3.5" aria-hidden="true" /> Hide / Reject
                              </button>
                            )}
                            {ans.status === 'rejected' && (
                              <button
                                type="button"
                                disabled={busy || isSelfAns}
                                title={
                                  isSelfAns
                                    ? 'Cannot moderate your own answer'
                                    : 'Restore and approve answer'
                                }
                                onClick={() => onApproveAnswer(ans)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-sage-bg hover:opacity-90 text-sage-ink border border-sage-border disabled:opacity-40"
                              >
                                <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" /> Restore
                              </button>
                            )}
                            <button
                              type="button"
                              disabled={busy}
                              title="Permanently delete this response (and optionally its Discord Forum message)"
                              onClick={() => onModerateResponseAction?.('delete', q, ans)}
                              className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-clay-bg text-clay-ink border border-line hover:border-clay-border disabled:opacity-40"
                            >
                              <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" /> Delete
                            </button>
                          </div>

                          {/* Member moderation controls */}
                          <div className="flex flex-wrap items-center gap-1.5">
                            <button
                              type="button"
                              disabled={busy || isSelfAns}
                              title={
                                isSelfAns
                                  ? 'Cannot warn yourself'
                                  : `Issue a Yellow or Red warning to ${ans.author_name}`
                              }
                              onClick={() => onModerateResponseAction?.('warn', q, ans)}
                              className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border disabled:opacity-40"
                            >
                              <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" /> Warn
                            </button>
                            <button
                              type="button"
                              disabled={busy || isSelfAns || !ans.author_in_guild}
                              title={
                                isSelfAns
                                  ? 'Cannot time out yourself'
                                  : !ans.author_in_guild
                                    ? 'Member is not currently in the server'
                                    : isTimedOut
                                      ? `Manage or lift active timeout for ${ans.author_name}`
                                      : `Time out ${ans.author_name}`
                              }
                              onClick={() => onModerateResponseAction?.('timeout', q, ans)}
                              className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border disabled:opacity-40"
                            >
                              <ClockIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              {isTimedOut ? 'Manage Timeout' : 'Timeout'}
                            </button>
                            <button
                              type="button"
                              disabled={busy}
                              title={`Add private staff note on ${ans.author_name}`}
                              onClick={() => onModerateResponseAction?.('note', q, ans)}
                              className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-40"
                            >
                              <DocumentTextIcon className="h-3.5 w-3.5" aria-hidden="true" /> Note
                            </button>
                            <button
                              type="button"
                              onClick={() => onOpenDossier?.(ans.author_id, ans.author_name)}
                              title={`Open full staff dossier for ${ans.author_name} (history, roles, kick/ban)`}
                              className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-accent-ink border border-line"
                            >
                              <UserCircleIcon className="h-3.5 w-3.5" aria-hidden="true" /> Dossier
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })
              )}
              {loadMoreError && (
                <p className="px-5 py-2.5 text-xs text-clay-ink font-medium bg-card">
                  {loadMoreError}
                </p>
              )}
              {hasMoreAnswers && (
                <div className="px-5 py-3.5 bg-inset/20 flex justify-center">
                  <button
                    type="button"
                    disabled={loadingMoreAnswers || busy}
                    onClick={handleLoadMoreAnswers}
                    className="wlm-pressable px-4 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
                  >
                    {loadingMoreAnswers
                      ? 'Loading responses...'
                      : `Load more responses (${answersTotal - allAnswers.length} remaining)`}
                  </button>
                </div>
              )}
            </div>

            {/* Escalation log */}
            {detail.escalation_logs && detail.escalation_logs.length > 0 && (
              <div className="divide-y divide-line">
                <div className="bg-inset/35 px-5 py-3">
                  <h4 className="font-display text-sm font-bold text-ink">
                    Stale Escalation History
                  </h4>
                </div>
                {detail.escalation_logs.map((log) => (
                  <div
                    key={log.id}
                    className="px-5 py-2.5 text-xs text-ink-secondary bg-card flex items-center justify-between gap-2"
                  >
                    <span className="font-mono tabular-nums">
                      Level {log.level} ·{' '}
                      <code className="font-mono text-accent-ink">{log.action}</code>
                    </span>
                    <span className="text-ink-muted">
                      <TimeDisplay value={log.created_at} />
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
      </div>
    </ModalPortal>
  );
}
