import React, { useEffect, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  CheckCircleIcon,
  LockClosedIcon,
  TagIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import TimeDisplay from '../TimeDisplay';

export function StatusBadge({ status }) {
  const styles = {
    pending: 'bg-amber-500/20 text-amber-200 border-amber-500/40',
    approved: 'bg-emerald-500/20 text-emerald-200 border-emerald-500/40',
    rejected: 'bg-rose-500/20 text-rose-200 border-rose-500/40',
    closed: 'bg-gray-600/30 text-gray-300 border-gray-500/40',
  };
  return (
    <span
      className={`inline-flex items-center px-2 py-0.5 rounded-full text-xs font-medium border capitalize ${
        styles[status] || styles.closed
      }`}
    >
      {status}
    </span>
  );
}

export function RejectFeedbackModal({ target, busy, onCancel, onSubmit }) {
  const [reason, setReason] = useState('');

  useEffect(() => {
    setReason('');
  }, [target]);

  if (!target) return null;

  const isQuestion = target.kind === 'question';

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="qa-reject-modal-title"
    >
      <div className="bg-gray-900 border border-gray-700 rounded-xl max-w-lg w-full p-6 shadow-2xl space-y-4">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 id="qa-reject-modal-title" className="text-lg font-semibold text-white">
              Reject {isQuestion ? `Question #${target.id}` : `Answer #${target.id}`}
            </h3>
            <p className="text-xs text-gray-400 mt-1">
              {target.preview}
            </p>
          </div>
          <button
            type="button"
            onClick={onCancel}
            className="text-gray-400 hover:text-white p-1"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div>
          <label htmlFor="qa-reject-reason" className="block text-sm font-medium text-gray-200 mb-1">
            Feedback for the author (optional)
          </label>
          <textarea
            id="qa-reject-reason"
            rows={4}
            maxLength={500}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="Explain gently why this wasn't approved (sent privately via DM)..."
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
          />
          <p className="text-xs text-gray-400 mt-1">
            {isQuestion
              ? 'The author can edit and resubmit from /qa mine.'
              : 'The author will receive this feedback privately if their DMs are open.'}
          </p>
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

export function CloseQuestionModal({ question, busy, onCancel, onSubmit }) {
  const [reason, setReason] = useState('');
  const [internalNote, setInternalNote] = useState('');

  useEffect(() => {
    setReason('');
    setInternalNote('');
  }, [question]);

  if (!question) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="qa-close-modal-title"
    >
      <div className="bg-gray-900 border border-gray-700 rounded-xl max-w-lg w-full p-6 shadow-2xl space-y-4">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h3 id="qa-close-modal-title" className="text-lg font-semibold text-white">
              Close Question #{question.id}
            </h3>
            <p className="text-xs text-gray-400 mt-1">{question.title}</p>
          </div>
          <button
            type="button"
            onClick={onCancel}
            className="text-gray-400 hover:text-white p-1"
            aria-label="Close modal"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div>
          <label htmlFor="qa-close-reason" className="block text-sm font-medium text-gray-200 mb-1">
            Public close reason <span className="text-rose-400">*</span>
          </label>
          <textarea
            id="qa-close-reason"
            rows={3}
            maxLength={500}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="Shown publicly on the closed question and DM'd to the author..."
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
          />
        </div>

        <div>
          <label htmlFor="qa-close-internal" className="block text-sm font-medium text-gray-200 mb-1">
            Internal staff note (optional — never shown publicly)
          </label>
          <textarea
            id="qa-close-internal"
            rows={2}
            maxLength={500}
            value={internalNote}
            onChange={(e) => setInternalNote(e.target.value)}
            placeholder="Private staff context..."
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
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
            disabled={busy || !reason.trim()}
            onClick={() => onSubmit(reason.trim(), internalNote.trim() || null)}
            className="px-4 py-2 rounded-lg text-sm font-medium bg-amber-600 hover:bg-amber-500 text-white disabled:opacity-50"
          >
            {busy ? 'Closing…' : 'Close Question'}
          </button>
        </div>
      </div>
    </div>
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
}) {
  const [selectedTagIds, setSelectedTagIds] = useState([]);
  const [tagsDirty, setTagsDirty] = useState(false);

  useEffect(() => {
    if (detail?.question) {
      setSelectedTagIds((detail.question.tags || []).map((t) => t.id));
      setTagsDirty(false);
    }
  }, [detail]);

  if (!detail && !loading) return null;

  const q = detail?.question;
  const isSelfQuestion = q && currentUserId && String(q.author_id) === String(currentUserId);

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
    <div
      className="fixed inset-0 z-40 flex items-center justify-center bg-black/70 p-4"
      role="dialog"
      aria-modal="true"
      aria-label="Question details"
    >
      <div className="bg-gray-900 border border-gray-700 rounded-xl max-w-3xl w-full max-h-[90vh] flex flex-col shadow-2xl">
        <div className="flex items-start justify-between gap-4 px-6 py-4 border-b border-gray-800">
          {loading ? (
            <p className="text-sm text-gray-400">Loading question…</p>
          ) : (
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2 mb-1">
                <span className="text-xs font-mono text-gray-400">#{q.id}</span>
                <StatusBadge status={q.status} />
                <span className="text-xs px-2 py-0.5 rounded bg-gray-800 text-gray-300 border border-gray-700">
                  {q.category_name}
                </span>
                <span className="text-xs text-gray-400">
                  {q.show_author_name ? 'Public: Name shown' : 'Public: Anonymous'}
                </span>
                {q.forum_thread_id && (
                  <a
                    href={`https://discord.com/channels/${q.guild_id}/${q.forum_thread_id}`}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1 text-xs px-2 py-0.5 rounded bg-indigo-500/15 text-indigo-300 border border-indigo-500/30 hover:bg-indigo-500/25"
                  >
                    Forum Post <ArrowTopRightOnSquareIcon className="h-3 w-3" />
                  </a>
                )}
              </div>
              <h3 className="text-lg font-semibold text-white">{q.title}</h3>
              <p className="text-xs text-gray-400 mt-1">
                Submitted by{' '}
                <button
                  type="button"
                  onClick={() => onOpenDossier?.(q.author_id)}
                  className="text-indigo-300 hover:underline font-medium"
                >
                  {q.author_name}
                </button>{' '}
                · <TimeDisplay iso={q.created_at} /> · ▲ {q.vote_score} · 👀 {q.view_count} · 💬{' '}
                {q.answer_count}
              </p>
            </div>
          )}
          <button
            type="button"
            onClick={onClose}
            className="text-gray-400 hover:text-white p-1"
            aria-label="Close details"
          >
            <XMarkIcon className="h-6 w-6" />
          </button>
        </div>

        {!loading && q && (
          <div className="p-6 overflow-y-auto space-y-6">
            <div className="bg-gray-800/60 border border-gray-700/80 rounded-lg p-4 text-sm text-gray-100 whitespace-pre-wrap">
              {q.body}
            </div>

            {q.moderation_reason && (
              <div className="bg-rose-950/40 border border-rose-700/40 rounded-lg p-3 text-xs text-rose-200">
                <strong className="block mb-0.5">Moderation feedback:</strong>
                {q.moderation_reason}
              </div>
            )}

            {q.close_reason && (
              <div className="bg-gray-800 border border-gray-700 rounded-lg p-3 text-xs text-gray-200 space-y-1">
                <div>
                  <strong>Public close reason:</strong> {q.close_reason}
                </div>
                {q.internal_close_note && (
                  <div className="text-amber-300">
                    <strong>Internal staff note:</strong> {q.internal_close_note}
                  </div>
                )}
              </div>
            )}

            {/* Tag management */}
            <div className="bg-gray-800/40 border border-gray-800 rounded-lg p-4 space-y-2">
              <div className="flex items-center justify-between">
                <span className="text-xs font-semibold uppercase tracking-wider text-gray-400 flex items-center gap-1.5">
                  <TagIcon className="h-4 w-4" /> Tags ({selectedTagIds.length}/5)
                </span>
                {canModerate && tagsDirty && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onSaveTags(q.id, selectedTagIds)}
                    className="px-3 py-1 rounded-md text-xs font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
                  >
                    Save Tags
                  </button>
                )}
              </div>
              {allTags.length === 0 ? (
                <p className="text-xs text-gray-500">No tags created yet.</p>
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
                        className={`px-2.5 py-1 rounded-full text-xs font-medium border transition ${
                          active
                            ? 'bg-indigo-600/30 text-indigo-200 border-indigo-400/60'
                            : 'bg-gray-800 text-gray-400 border-gray-700 hover:text-white'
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
              <div className="flex flex-wrap items-center gap-2">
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
                      className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-40"
                    >
                      <CheckCircleIcon className="h-4 w-4" /> Approve Question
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
                      className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-40"
                    >
                      <XCircleIcon className="h-4 w-4" /> Reject
                    </button>
                  </>
                )}
                {q.status !== 'closed' && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onCloseQuestion(q)}
                    className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-40"
                  >
                    <LockClosedIcon className="h-4 w-4" /> Close Question
                  </button>
                )}
                {(q.status === 'approved' || q.status === 'closed') && onSyncForum && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => onSyncForum(q)}
                    className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-indigo-600/20 hover:bg-indigo-600/30 text-indigo-200 border border-indigo-500/40 disabled:opacity-40"
                  >
                    <ArrowPathIcon className="h-4 w-4" />
                    {q.forum_thread_id ? 'Refresh Forum Post' : 'Publish to Forum'}
                  </button>
                )}
                {isSelfQuestion && q.status === 'pending' && (
                  <span className="text-xs text-amber-300">
                    Self-review is blocked — another moderator must review your submission.
                  </span>
                )}
              </div>
            )}

            {/* Answers */}
            <div className="space-y-3">
              <h4 className="text-sm font-semibold text-white">
                Answers ({detail.answers?.length || 0})
              </h4>
              {(!detail.answers || detail.answers.length === 0) ? (
                <p className="text-xs text-gray-400">No answers submitted yet.</p>
              ) : (
                detail.answers.map((ans) => {
                  const isSelfAns =
                    currentUserId && String(ans.author_id) === String(currentUserId);
                  return (
                    <div
                      key={ans.id}
                      className="bg-gray-800/50 border border-gray-700/70 rounded-lg p-4 space-y-2"
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex flex-wrap items-center gap-2 text-xs text-gray-400">
                          <span className="font-mono">#{ans.id}</span>
                          <StatusBadge status={ans.status} />
                          {ans.source === 'forum' && (
                            q.forum_thread_id && ans.forum_message_id ? (
                              <a
                                href={`https://discord.com/channels/${q.guild_id}/${q.forum_thread_id}/${ans.forum_message_id}`}
                                target="_blank"
                                rel="noreferrer"
                                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-indigo-500/15 text-indigo-300 border border-indigo-500/30 hover:bg-indigo-500/25 font-medium"
                              >
                                Forum Reply <ArrowTopRightOnSquareIcon className="h-3 w-3" />
                              </a>
                            ) : (
                              <span className="px-2 py-0.5 rounded-full bg-indigo-500/15 text-indigo-300 border border-indigo-500/30 font-medium">
                                Forum Reply
                              </span>
                            )
                          )}
                          {ans.is_accepted && (
                            <span className="px-2 py-0.5 rounded-full bg-emerald-500/20 text-emerald-200 border border-emerald-500/40 font-medium">
                              Accepted
                            </span>
                          )}
                          <button
                            type="button"
                            onClick={() => onOpenDossier?.(ans.author_id)}
                            className="text-indigo-300 hover:underline font-medium"
                          >
                            {ans.author_name}
                          </button>
                          <span>({ans.show_author_name ? 'Name shown' : 'Anonymous'})</span>
                          <span>· ▲ {ans.vote_score}</span>
                          <span>
                            · <TimeDisplay iso={ans.created_at} />
                          </span>
                        </div>
                        {canModerate && ans.status === 'pending' && (
                          <div className="flex items-center gap-1.5">
                            <button
                              type="button"
                              disabled={busy || isSelfAns}
                              title={isSelfAns ? 'Cannot moderate your own answer' : 'Approve answer'}
                              onClick={() => onApproveAnswer(ans)}
                              className="px-2.5 py-1 rounded-md text-xs font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-40"
                            >
                              Approve
                            </button>
                            <button
                              type="button"
                              disabled={busy || isSelfAns}
                              title={isSelfAns ? 'Cannot moderate your own answer' : 'Reject answer'}
                              onClick={() => onRejectAnswer(ans)}
                              className="px-2.5 py-1 rounded-md text-xs font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-40"
                            >
                              Reject
                            </button>
                          </div>
                        )}
                        {canModerate && ans.status === 'approved' && (
                          <div className="flex items-center gap-1.5">
                            <button
                              type="button"
                              disabled={busy || isSelfAns}
                              title={
                                isSelfAns
                                  ? 'Cannot moderate your own answer'
                                  : 'Hide/reject this answer from Q&A'
                              }
                              onClick={() => onRejectAnswer(ans)}
                              className="px-2.5 py-1 rounded-md text-xs font-medium bg-rose-600/20 hover:bg-rose-600/35 text-rose-200 border border-rose-500/40 disabled:opacity-40"
                            >
                              Hide / Reject
                            </button>
                          </div>
                        )}
                        {canModerate && ans.status === 'rejected' && (
                          <div className="flex items-center gap-1.5">
                            <button
                              type="button"
                              disabled={busy || isSelfAns}
                              title={isSelfAns ? 'Cannot moderate your own answer' : 'Restore and approve answer'}
                              onClick={() => onApproveAnswer(ans)}
                              className="px-2.5 py-1 rounded-md text-xs font-medium bg-emerald-600/20 hover:bg-emerald-600/35 text-emerald-200 border border-emerald-500/40 disabled:opacity-40"
                            >
                              Restore
                            </button>
                          </div>
                        )}
                      </div>
                      <p className="text-sm text-gray-100 whitespace-pre-wrap">{ans.body}</p>
                      {ans.moderation_reason && (
                        <p className="text-xs text-rose-300">
                          Feedback: {ans.moderation_reason}
                        </p>
                      )}
                    </div>
                  );
                })
              )}
            </div>

            {/* Escalation log */}
            {detail.escalation_logs && detail.escalation_logs.length > 0 && (
              <div className="space-y-2">
                <h4 className="text-sm font-semibold text-white">Stale Escalation History</h4>
                <div className="space-y-1.5">
                  {detail.escalation_logs.map((log) => (
                    <div
                      key={log.id}
                      className="text-xs text-gray-300 bg-gray-800/40 border border-gray-800 rounded px-3 py-2 flex items-center justify-between"
                    >
                      <span>
                        Level {log.level} · <code className="text-indigo-300">{log.action}</code>
                      </span>
                      <TimeDisplay iso={log.created_at} />
                    </div>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
