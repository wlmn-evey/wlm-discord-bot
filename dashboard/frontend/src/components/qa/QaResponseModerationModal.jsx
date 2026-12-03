import React, { useEffect, useState } from 'react';
import {
  ClockIcon,
  DocumentTextIcon,
  ExclamationTriangleIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useToast } from '../../context/ToastContext';
import { useModalEscape } from '../modalStack';

const TIMEOUT_PRESETS = [
  { label: '10 min', minutes: 10 },
  { label: '1 hour', minutes: 60 },
  { label: '6 hours', minutes: 360 },
  { label: '1 day', minutes: 1440 },
  { label: '7 days', minutes: 10080 },
];

export default function QaResponseModerationModal({
  action,
  onClose,
  onComplete,
}) {
  const toast = useToast();
  const [busy, setBusy] = useState(false);

  // Warn fields
  const [severity, setSeverity] = useState('yellow');
  const [reason, setReason] = useState('');
  const [dmUser, setDmUser] = useState(true);

  // Timeout fields
  const [durationMinutes, setDurationMinutes] = useState('60');

  // Response disposition (for warn / timeout combo actions)
  const [responseDisposition, setResponseDisposition] = useState('keep');

  // Delete Discord message checkbox (for delete / hide)
  const [deleteDiscordMessage, setDeleteDiscordMessage] = useState(true);

  // Note text
  const [noteContent, setNoteContent] = useState('');

  const mode = action?.mode;
  const answer = action?.answer;
  const question = action?.question;
  const isTimedOut = Boolean(answer?.author_timed_out_until);
  const hasForumMessage = Boolean(answer?.forum_message_id);

  useEffect(() => {
    if (!action?.answer) return;
    const qId = action.question?.id ?? action.answer.question_id;
    const aId = action.answer.id;

    setSeverity('yellow');
    setDmUser(true);
    setDurationMinutes('60');
    setDeleteDiscordMessage(Boolean(action.answer.forum_message_id));

    if (action.mode === 'timeout') {
      setReason(`Inappropriate Q&A response (#${aId}) on Question #${qId}`);
      setResponseDisposition('delete');
    } else if (action.mode === 'warn') {
      setReason(`Inappropriate Q&A response (#${aId}) on Question #${qId}`);
      setResponseDisposition('keep');
    } else if (action.mode === 'delete') {
      setReason('');
    } else if (action.mode === 'note') {
      setNoteContent(`[Q&A #${qId} · Response #${aId}] `);
    }
  }, [action]);

  useModalEscape(Boolean(action && answer), onClose, busy);

  if (!action || !answer) return null;

  const qId = question?.id ?? answer.question_id;
  const authorName = answer.author_name || `User ${answer.author_id}`;

  const applyResponseDisposition = async (effectiveReason) => {
    if (responseDisposition === 'delete') {
      await apiFetch(`/api/qa/answers/${answer.id}`, {
        method: 'DELETE',
        body: JSON.stringify({
          reason: effectiveReason || null,
          delete_discord_message: true,
        }),
      });
    } else if (responseDisposition === 'reject' && answer.status !== 'rejected') {
      await apiFetch(`/api/qa/answers/${answer.id}/moderate`, {
        method: 'POST',
        body: JSON.stringify({
          status: 'rejected',
          reason: effectiveReason || null,
          delete_discord_message: hasForumMessage,
        }),
      });
    }
  };

  const handleSubmitWarn = async (e) => {
    e.preventDefault();
    if (!reason.trim()) return;
    setBusy(true);
    try {
      const res = await apiFetch('/api/warnings', {
        method: 'POST',
        body: JSON.stringify({
          user_id: String(answer.author_id),
          severity,
          reason: reason.trim(),
          dm_user: dmUser,
        }),
      });
      let followUpError = null;
      if (responseDisposition !== 'keep') {
        try {
          await applyResponseDisposition(reason.trim());
        } catch (err) {
          followUpError = err.message || 'Could not update response status.';
        }
      }
      if (followUpError) {
        toast.warning(
          `Issued ${severity === 'red' ? 'Red' : 'Yellow'} warning to ${authorName}, but failed to update response: ${followUpError}`
        );
      } else {
        const extra =
          responseDisposition === 'delete'
            ? ' and deleted the response'
            : responseDisposition === 'reject'
              ? ' and hid the response'
              : '';
        toast.success(
          `Issued ${severity === 'red' ? 'Red' : 'Yellow'} warning to ${authorName} (${res.dm_sent ? 'DM sent' : 'no DM sent'})${extra}.`
        );
      }
      await onComplete?.(qId);
      onClose();
    } catch (err) {
      toast.error(err.message || 'Failed to issue warning.');
    } finally {
      setBusy(false);
    }
  };

  const handleSubmitTimeout = async (e) => {
    e.preventDefault();
    if (!reason.trim() || !Number(durationMinutes)) return;
    setBusy(true);
    try {
      const res = await apiFetch(
        `/api/members/${encodeURIComponent(String(answer.author_id))}/timeout`,
        {
          method: 'POST',
          body: JSON.stringify({
            duration_minutes: Number(durationMinutes),
            reason: reason.trim(),
            dm_user: dmUser,
          }),
        }
      );
      let followUpError = null;
      if (responseDisposition !== 'keep') {
        try {
          await applyResponseDisposition(reason.trim());
        } catch (err) {
          followUpError = err.message || 'Could not update response status.';
        }
      }
      if (followUpError) {
        toast.warning(
          `Timed out ${authorName}, but failed to update response: ${followUpError}`
        );
      } else {
        const extra =
          responseDisposition === 'delete'
            ? ' and deleted the response'
            : responseDisposition === 'reject'
              ? ' and hid the response'
              : '';
        toast.success(
          `Timed out ${authorName} (${res.dm_sent ? 'DM sent' : 'no DM sent'})${extra}.`
        );
      }
      await onComplete?.(qId);
      onClose();
    } catch (err) {
      toast.error(err.message || 'Failed to apply timeout.');
    } finally {
      setBusy(false);
    }
  };

  const handleLiftTimeout = async () => {
    setBusy(true);
    try {
      await apiFetch(
        `/api/members/${encodeURIComponent(String(answer.author_id))}/timeout`,
        {
          method: 'DELETE',
          body: JSON.stringify({ reason: reason.trim() || undefined }),
        }
      );
      toast.success(`Lifted timeout for ${authorName}.`);
      await onComplete?.(qId);
      onClose();
    } catch (err) {
      toast.error(err.message || 'Failed to lift timeout.');
    } finally {
      setBusy(false);
    }
  };

  const handleSubmitNote = async (e) => {
    e.preventDefault();
    if (!noteContent.trim()) return;
    setBusy(true);
    try {
      await apiFetch(
        `/api/members/${encodeURIComponent(String(answer.author_id))}/notes`,
        {
          method: 'POST',
          body: JSON.stringify({ content: noteContent.trim() }),
        }
      );
      toast.success(`Added private staff note on ${authorName}.`);
      await onComplete?.(qId);
      onClose();
    } catch (err) {
      toast.error(err.message || 'Failed to save staff note.');
    } finally {
      setBusy(false);
    }
  };

  const handleSubmitDelete = async (e) => {
    e.preventDefault();
    setBusy(true);
    try {
      const res = await apiFetch(`/api/qa/answers/${answer.id}`, {
        method: 'DELETE',
        body: JSON.stringify({
          reason: reason.trim() || null,
          delete_discord_message: Boolean(deleteDiscordMessage),
        }),
      });
      toast.success(
        res.discord_message_deleted
          ? `Deleted Response #${answer.id} from Q&A and Discord Forum.`
          : `Deleted Response #${answer.id} from Q&A.`
      );
      await onComplete?.(qId);
      onClose();
    } catch (err) {
      toast.error(err.message || 'Failed to delete response.');
    } finally {
      setBusy(false);
    }
  };

  const headerConfig = {
    timeout: {
      icon: <ClockIcon className="h-5 w-5 text-orange-400" />,
      title: isTimedOut ? `Manage Timeout — ${authorName}` : `Time Out ${authorName}`,
      subtitle: `Response #${answer.id} on Question #${qId}`,
    },
    warn: {
      icon: <ExclamationTriangleIcon className="h-5 w-5 text-amber-400" />,
      title: `Warn ${authorName}`,
      subtitle: `Response #${answer.id} on Question #${qId}${
        answer.author_active_warnings > 0
          ? ` · ${answer.author_active_warnings} active warning${answer.author_active_warnings === 1 ? '' : 's'}`
          : ''
      }`,
    },
    note: {
      icon: <DocumentTextIcon className="h-5 w-5 text-indigo-400" />,
      title: `Add Staff Note — ${authorName}`,
      subtitle: `Private staff-only note linked to Response #${answer.id}`,
    },
    delete: {
      icon: <TrashIcon className="h-5 w-5 text-rose-400" />,
      title: `Delete Response #${answer.id}`,
      subtitle: `Authored by ${authorName} on Question #${qId}`,
    },
  }[mode];

  if (!headerConfig) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby="qa-response-mod-title"
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) onClose?.();
      }}
    >
      <div className="bg-gray-900 border border-gray-700 rounded-xl max-w-lg w-full p-6 shadow-2xl space-y-4 max-h-[90vh] overflow-y-auto">
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <div className="mt-0.5 shrink-0">{headerConfig.icon}</div>
            <div className="min-w-0">
              <h3 id="qa-response-mod-title" className="text-base font-semibold text-white truncate">
                {headerConfig.title}
              </h3>
              <p className="text-xs text-gray-400 mt-0.5">{headerConfig.subtitle}</p>
            </div>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            className="text-gray-400 hover:text-white p-1"
            aria-label="Close moderation dialog"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        {/* Quoted response preview */}
        <div className="bg-gray-800/70 border border-gray-700/80 rounded-lg p-3 space-y-1">
          <div className="flex items-center justify-between text-[11px] text-gray-400">
            <span>
              {answer.source === 'forum' ? 'Forum Reply' : 'Official Answer'} #{answer.id} by{' '}
              <strong className="text-gray-200">{authorName}</strong>
            </span>
            <span className="capitalize">{answer.status}</span>
          </div>
          <p className="text-xs text-gray-200 whitespace-pre-wrap line-clamp-4">{answer.body}</p>
        </div>

        {/* Mode: Timeout */}
        {mode === 'timeout' && (
          <div className="space-y-4">
            {isTimedOut && (
              <div className="rounded-lg bg-emerald-950/40 border border-emerald-700/50 p-3 space-y-2">
                <p className="text-xs text-emerald-200">
                  {authorName} is currently timed out. You can lift their timeout early or replace
                  it with a new duration below.
                </p>
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleLiftTimeout}
                  className="w-full py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
                >
                  {busy ? 'Lifting…' : 'Lift Timeout Early'}
                </button>
              </div>
            )}

            <form onSubmit={handleSubmitTimeout} className="space-y-3.5">
              <div className="space-y-2">
                <span className="block text-xs font-medium text-gray-300">Timeout duration</span>
                <div className="flex flex-wrap gap-1.5">
                  {TIMEOUT_PRESETS.map((p) => (
                    <button
                      key={p.minutes}
                      type="button"
                      aria-pressed={Number(durationMinutes) === p.minutes}
                      onClick={() => setDurationMinutes(String(p.minutes))}
                      className={`px-2.5 py-1 rounded-md text-xs font-medium border transition ${
                        Number(durationMinutes) === p.minutes
                          ? 'bg-orange-600/30 border-orange-500 text-orange-200'
                          : 'bg-gray-800 border-gray-700 text-gray-300 hover:text-white'
                      }`}
                    >
                      {p.label}
                    </button>
                  ))}
                </div>
                <div className="flex items-center gap-2">
                  <label htmlFor="qa-timeout-mins" className="text-xs text-gray-400">
                    Custom minutes (1–40,320):
                  </label>
                  <input
                    id="qa-timeout-mins"
                    type="number"
                    min={1}
                    max={40320}
                    value={durationMinutes}
                    onChange={(e) => setDurationMinutes(e.target.value)}
                    className="w-28 rounded-lg bg-gray-800 border border-gray-700 px-2.5 py-1 text-sm text-white"
                  />
                </div>
              </div>

              <div>
                <label htmlFor="qa-timeout-reason" className="block text-xs font-medium text-gray-300 mb-1">
                  Reason <span className="text-rose-400">*</span>
                </label>
                <textarea
                  id="qa-timeout-reason"
                  rows={2}
                  required
                  maxLength={450}
                  value={reason}
                  onChange={(e) => setReason(e.target.value)}
                  className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-orange-500"
                />
              </div>

              <div>
                <label htmlFor="qa-timeout-disposition" className="block text-xs font-medium text-gray-300 mb-1">
                  Action on this response
                </label>
                <select
                  id="qa-timeout-disposition"
                  value={responseDisposition}
                  onChange={(e) => setResponseDisposition(e.target.value)}
                  className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-xs text-white"
                >
                  <option value="delete">
                    Delete response from Q&amp;A{hasForumMessage ? ' & Discord Forum' : ''}
                  </option>
                  <option value="reject">
                    Hide / reject response from Q&amp;A{hasForumMessage ? ' & remove from Forum' : ''}
                  </option>
                  <option value="keep">Keep response as-is</option>
                </select>
              </div>

              <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={dmUser}
                  onChange={(e) => setDmUser(e.target.checked)}
                  className="rounded border-gray-600 bg-gray-800"
                />
                Send a private DM letting them know when their timeout ends
              </label>

              <div className="flex justify-end gap-2 pt-2">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="px-4 py-2 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy || !reason.trim() || !Number(durationMinutes)}
                  className="px-4 py-2 rounded-lg text-sm font-medium bg-orange-600 hover:bg-orange-500 text-white disabled:opacity-50"
                >
                  {busy ? 'Applying…' : 'Apply Timeout'}
                </button>
              </div>
            </form>
          </div>
        )}

        {/* Mode: Warn */}
        {mode === 'warn' && (
          <form onSubmit={handleSubmitWarn} className="space-y-3.5">
            <div className="flex gap-2">
              <button
                type="button"
                aria-pressed={severity === 'yellow'}
                onClick={() => setSeverity('yellow')}
                className={`flex-1 py-1.5 rounded-lg text-xs font-semibold border transition ${
                  severity === 'yellow'
                    ? 'bg-amber-600/30 border-amber-500 text-amber-200'
                    : 'bg-gray-800 border-gray-700 text-gray-400'
                }`}
              >
                Yellow Warning
              </button>
              <button
                type="button"
                aria-pressed={severity === 'red'}
                onClick={() => setSeverity('red')}
                className={`flex-1 py-1.5 rounded-lg text-xs font-semibold border transition ${
                  severity === 'red'
                    ? 'bg-rose-600/30 border-rose-500 text-rose-200'
                    : 'bg-gray-800 border-gray-700 text-gray-400'
                }`}
              >
                Red Warning
              </button>
            </div>

            <div>
              <label htmlFor="qa-warn-reason" className="block text-xs font-medium text-gray-300 mb-1">
                Warning reason <span className="text-rose-400">*</span>
              </label>
              <textarea
                id="qa-warn-reason"
                rows={3}
                required
                maxLength={450}
                value={reason}
                onChange={(e) => setReason(e.target.value)}
                className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-amber-500"
              />
            </div>

            <div>
              <label htmlFor="qa-warn-disposition" className="block text-xs font-medium text-gray-300 mb-1">
                Action on this response
              </label>
              <select
                id="qa-warn-disposition"
                value={responseDisposition}
                onChange={(e) => setResponseDisposition(e.target.value)}
                className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-xs text-white"
              >
                <option value="keep">Keep response as-is</option>
                <option value="reject">
                  Hide / reject response from Q&amp;A{hasForumMessage ? ' & remove from Forum' : ''}
                </option>
                <option value="delete">
                  Delete response from Q&amp;A{hasForumMessage ? ' & Discord Forum' : ''}
                </option>
              </select>
            </div>

            <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
              <input
                type="checkbox"
                checked={dmUser}
                onChange={(e) => setDmUser(e.target.checked)}
                className="rounded border-gray-600 bg-gray-800"
              />
              Send a polite private DM notice to this member
            </label>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                disabled={busy}
                onClick={onClose}
                className="px-4 py-2 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={busy || !reason.trim()}
                className="px-4 py-2 rounded-lg text-sm font-medium bg-amber-600 hover:bg-amber-500 text-white disabled:opacity-50"
              >
                {busy ? 'Issuing…' : 'Issue Warning'}
              </button>
            </div>
          </form>
        )}

        {/* Mode: Staff Note */}
        {mode === 'note' && (
          <form onSubmit={handleSubmitNote} className="space-y-3.5">
            <div>
              <label htmlFor="qa-staff-note" className="block text-xs font-medium text-gray-300 mb-1">
                Private staff note <span className="text-rose-400">*</span>
              </label>
              <textarea
                id="qa-staff-note"
                rows={4}
                required
                maxLength={450}
                value={noteContent}
                onChange={(e) => setNoteContent(e.target.value)}
                placeholder="Record private staff context on this member's dossier..."
                className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-indigo-500"
              />
              <p className="text-xs text-gray-500 mt-1">
                Visible only to staff in the member&apos;s dossier — never shown or DM&apos;d to the member.
              </p>
            </div>
            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                disabled={busy}
                onClick={onClose}
                className="px-4 py-2 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={busy || !noteContent.trim()}
                className="px-4 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
              >
                {busy ? 'Saving…' : 'Save Staff Note'}
              </button>
            </div>
          </form>
        )}

        {/* Mode: Delete Response */}
        {mode === 'delete' && (
          <form onSubmit={handleSubmitDelete} className="space-y-3.5">
            <p className="text-xs text-rose-200 bg-rose-950/40 border border-rose-700/50 rounded-lg p-3">
              This permanently removes Response #{answer.id} from the Q&amp;A database (and clears its
              votes/accepted status). The deletion and response text are preserved in the staff moderation log.
            </p>

            <div>
              <label htmlFor="qa-delete-reason" className="block text-xs font-medium text-gray-300 mb-1">
                Reason for deletion (optional — logged to #mod-log)
              </label>
              <input
                id="qa-delete-reason"
                type="text"
                maxLength={500}
                value={reason}
                onChange={(e) => setReason(e.target.value)}
                placeholder="e.g. Off-topic spam, harassment, personal info..."
                className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500 focus:outline-none focus:ring-2 focus:ring-rose-500"
              />
            </div>

            {hasForumMessage && (
              <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={deleteDiscordMessage}
                  onChange={(e) => setDeleteDiscordMessage(e.target.checked)}
                  className="rounded border-gray-600 bg-gray-800"
                />
                Also delete this message from the Discord Forum thread
              </label>
            )}

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                disabled={busy}
                onClick={onClose}
                className="px-4 py-2 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={busy}
                className="px-4 py-2 rounded-lg text-sm font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-50"
              >
                {busy ? 'Deleting…' : 'Delete Response'}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
