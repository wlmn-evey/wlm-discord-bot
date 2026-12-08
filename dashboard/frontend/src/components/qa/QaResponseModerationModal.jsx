import React, { useEffect, useRef, useState } from 'react';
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
import { useFocusTrap } from '../../hooks/useFocusTrap';
import ModalPortal from '../ModalPortal';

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
  const dialogRef = useRef(null);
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

  useFocusTrap(dialogRef, Boolean(action && answer));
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
      icon: <ClockIcon className="h-5 w-5 text-ochre-ink" aria-hidden="true" />,
      title: isTimedOut ? `Manage Timeout: ${authorName}` : `Time Out ${authorName}`,
      subtitle: `Response #${answer.id} on Question #${qId}`,
    },
    warn: {
      icon: <ExclamationTriangleIcon className="h-5 w-5 text-ochre-ink" aria-hidden="true" />,
      title: `Warn ${authorName}`,
      subtitle: `Response #${answer.id} on Question #${qId}${
        answer.author_active_warnings > 0
          ? ` · ${answer.author_active_warnings} active warning${answer.author_active_warnings === 1 ? '' : 's'}`
          : ''
      }`,
    },
    note: {
      icon: <DocumentTextIcon className="h-5 w-5 text-accent-ink" aria-hidden="true" />,
      title: `Add Staff Note: ${authorName}`,
      subtitle: `Private staff-only note linked to Response #${answer.id}`,
    },
    delete: {
      icon: <TrashIcon className="h-5 w-5 text-clay-ink" aria-hidden="true" />,
      title: `Delete Response #${answer.id}`,
      subtitle: `Authored by ${authorName} on Question #${qId}`,
    },
  }[mode];

  if (!headerConfig) return null;

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[62] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="qa-response-mod-title"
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
        className="relative z-10 bg-card border border-line rounded-2xl max-w-lg w-full max-h-[90vh] flex flex-col overflow-hidden focus:outline-none"
        style={{ boxShadow: 'var(--shadow-dialog)' }}
      >
        <div className="flex items-start justify-between gap-3 px-5 py-4 border-b border-line bg-card">
          <div className="flex items-start gap-2.5 min-w-0">
            <div className="mt-0.5 shrink-0">{headerConfig.icon}</div>
            <div className="min-w-0">
              <h3
                id="qa-response-mod-title"
                className="font-display text-base font-bold text-ink truncate"
              >
                {headerConfig.title}
              </h3>
              <p className="text-xs font-mono text-ink-muted mt-0.5 tabular-nums">
                {headerConfig.subtitle}
              </p>
            </div>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover disabled:opacity-40"
            aria-label="Close moderation dialog"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        {/* Quoted response preview */}
        <div className="bg-inset/45 border-b border-line px-5 py-3.5 space-y-1">
          <div className="flex items-center justify-between text-[11px] text-ink-muted">
            <span>
              {answer.source === 'forum' ? 'Forum Reply' : 'Official Answer'}{' '}
              <span className="font-mono tabular-nums">#{answer.id}</span> by{' '}
              <strong className="text-ink font-semibold">{authorName}</strong>
            </span>
            <span className="capitalize font-mono">{answer.status}</span>
          </div>
          <p className="text-xs text-ink-secondary whitespace-pre-wrap line-clamp-4">{answer.body}</p>
        </div>

        <div className="p-5 overflow-y-auto flex-1 bg-card">
          {/* Mode: Timeout */}
          {mode === 'timeout' && (
            <div className="space-y-4">
              {isTimedOut && (
                <div className="rounded-lg bg-sage-bg border border-sage-border p-3.5 space-y-2.5">
                  <p className="text-xs text-sage-ink">
                    {authorName} is currently timed out. You can lift their timeout early or replace
                    it with a new duration below.
                  </p>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={handleLiftTimeout}
                    className="wlm-pressable w-full py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                  >
                    {busy ? 'Lifting...' : 'Lift Timeout Early'}
                  </button>
                </div>
              )}

              <form onSubmit={handleSubmitTimeout} className="space-y-4">
                <div className="space-y-2">
                  <span className="block text-xs font-semibold text-ink-secondary">
                    Timeout duration
                  </span>
                  <div className="flex flex-wrap gap-1.5">
                    {TIMEOUT_PRESETS.map((p) => (
                      <button
                        key={p.minutes}
                        type="button"
                        aria-pressed={Number(durationMinutes) === p.minutes}
                        onClick={() => setDurationMinutes(String(p.minutes))}
                        className={`px-2.5 py-1 rounded-lg text-xs font-semibold border transition-colors ${
                          Number(durationMinutes) === p.minutes
                            ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                            : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                        }`}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>
                  <div className="flex items-center gap-2 pt-0.5">
                    <label htmlFor="qa-timeout-mins" className="text-xs text-ink-muted">
                      Custom minutes (1-40,320):
                    </label>
                    <input
                      id="qa-timeout-mins"
                      type="number"
                      min={1}
                      max={40320}
                      value={durationMinutes}
                      onChange={(e) => setDurationMinutes(e.target.value)}
                      className="w-28 rounded-lg bg-canvas border border-line px-2.5 py-1 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
                    />
                  </div>
                </div>

                <div>
                  <label htmlFor="qa-timeout-reason" className="block text-xs font-semibold text-ink-secondary mb-1.5">
                    Reason <span className="text-clay-ink">*</span>
                  </label>
                  <textarea
                    id="qa-timeout-reason"
                    rows={2}
                    required
                    maxLength={450}
                    value={reason}
                    onChange={(e) => setReason(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>

                <div>
                  <label htmlFor="qa-timeout-disposition" className="block text-xs font-semibold text-ink-secondary mb-1.5">
                    Action on this response
                  </label>
                  <select
                    id="qa-timeout-disposition"
                    value={responseDisposition}
                    onChange={(e) => setResponseDisposition(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink"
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

                <label className="flex items-center gap-2 text-xs text-ink cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={dmUser}
                    onChange={(e) => setDmUser(e.target.checked)}
                    className="h-4 w-4 rounded border-line bg-card accent-accent"
                  />
                  Send a private DM letting them know when their timeout ends
                </label>

                <div className="flex justify-end gap-2 pt-2 border-t border-line">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={onClose}
                    className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
                  >
                    Cancel
                  </button>
                  <button
                    type="submit"
                    disabled={busy || !reason.trim() || !Number(durationMinutes)}
                    className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                  >
                    {busy ? 'Applying...' : 'Apply Timeout'}
                  </button>
                </div>
              </form>
            </div>
          )}

          {/* Mode: Warn */}
          {mode === 'warn' && (
            <form onSubmit={handleSubmitWarn} className="space-y-4">
              <div className="flex gap-2">
                <button
                  type="button"
                  aria-pressed={severity === 'yellow'}
                  onClick={() => setSeverity('yellow')}
                  className={`flex-1 py-2 rounded-lg text-xs font-semibold border transition-colors ${
                    severity === 'yellow'
                      ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                      : 'bg-canvas border-line text-ink-muted hover:bg-hover hover:text-ink'
                  }`}
                >
                  Yellow Warning
                </button>
                <button
                  type="button"
                  aria-pressed={severity === 'red'}
                  onClick={() => setSeverity('red')}
                  className={`flex-1 py-2 rounded-lg text-xs font-semibold border transition-colors ${
                    severity === 'red'
                      ? 'bg-clay-bg border-clay-border text-clay-ink'
                      : 'bg-canvas border-line text-ink-muted hover:bg-hover hover:text-ink'
                  }`}
                >
                  Red Warning
                </button>
              </div>

              <div>
                <label htmlFor="qa-warn-reason" className="block text-xs font-semibold text-ink-secondary mb-1.5">
                  Warning reason <span className="text-clay-ink">*</span>
                </label>
                <textarea
                  id="qa-warn-reason"
                  rows={3}
                  required
                  maxLength={450}
                  value={reason}
                  onChange={(e) => setReason(e.target.value)}
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <div>
                <label htmlFor="qa-warn-disposition" className="block text-xs font-semibold text-ink-secondary mb-1.5">
                  Action on this response
                </label>
                <select
                  id="qa-warn-disposition"
                  value={responseDisposition}
                  onChange={(e) => setResponseDisposition(e.target.value)}
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink"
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

              <label className="flex items-center gap-2 text-xs text-ink cursor-pointer select-none">
                <input
                  type="checkbox"
                  checked={dmUser}
                  onChange={(e) => setDmUser(e.target.checked)}
                  className="h-4 w-4 rounded border-line bg-card accent-accent"
                />
                Send a polite private DM notice to this member
              </label>

              <div className="flex justify-end gap-2 pt-2 border-t border-line">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy || !reason.trim()}
                  className={`wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold text-on-accent hover:opacity-90 disabled:opacity-50 ${
                    severity === 'red' ? 'bg-clay-fill' : 'bg-ochre-fill'
                  }`}
                >
                  {busy ? 'Issuing...' : 'Issue Warning'}
                </button>
              </div>
            </form>
          )}

          {/* Mode: Staff Note */}
          {mode === 'note' && (
            <form onSubmit={handleSubmitNote} className="space-y-4">
              <div>
                <label htmlFor="qa-staff-note" className="block text-xs font-semibold text-ink-secondary mb-1.5">
                  Private staff note <span className="text-clay-ink">*</span>
                </label>
                <textarea
                  id="qa-staff-note"
                  rows={4}
                  required
                  maxLength={450}
                  value={noteContent}
                  onChange={(e) => setNoteContent(e.target.value)}
                  placeholder="Record private staff context on this member's dossier..."
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
                <p className="text-xs text-ink-muted mt-1">
                  Visible only to staff in the member&apos;s dossier; never shown or DM&apos;d to the member.
                </p>
              </div>
              <div className="flex justify-end gap-2 pt-2 border-t border-line">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy || !noteContent.trim()}
                  className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  {busy ? 'Saving...' : 'Save Staff Note'}
                </button>
              </div>
            </form>
          )}

          {/* Mode: Delete Response */}
          {mode === 'delete' && (
            <form onSubmit={handleSubmitDelete} className="space-y-4">
              <p className="text-xs text-clay-ink bg-clay-bg border border-clay-border rounded-lg p-3.5">
                This permanently removes Response{' '}
                <span className="font-mono tabular-nums">#{answer.id}</span> from the Q&amp;A database
                (and clears its votes/accepted status). The deletion and response text are preserved in the staff moderation log.
              </p>

              <div>
                <label htmlFor="qa-delete-reason" className="block text-xs font-semibold text-ink-secondary mb-1.5">
                  Reason for deletion (optional, logged to #mod-log)
                </label>
                <input
                  id="qa-delete-reason"
                  type="text"
                  maxLength={500}
                  value={reason}
                  onChange={(e) => setReason(e.target.value)}
                  placeholder="e.g. Off-topic spam, harassment, personal info..."
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              {hasForumMessage && (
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

              <div className="flex justify-end gap-2 pt-2 border-t border-line">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                >
                  {busy ? 'Deleting...' : 'Delete Response'}
                </button>
              </div>
            </form>
          )}
        </div>
      </div>
      </div>
    </ModalPortal>
  );
}
