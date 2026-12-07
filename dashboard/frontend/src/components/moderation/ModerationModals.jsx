import React, { useEffect, useState } from 'react';
import { apiFetch } from '../../api';
import ConfirmDialog from '../ConfirmDialog';

export function IssueWarningModal({ open, busy, onSubmit, onCancel }) {
  const [search, setSearch] = useState('');
  const [matches, setMatches] = useState([]);
  const [selectedMember, setSelectedMember] = useState(null);
  const [severity, setSeverity] = useState('yellow');
  const [reason, setReason] = useState('');
  const [dmUser, setDmUser] = useState(true);

  useEffect(() => {
    if (!open) {
      setSearch('');
      setMatches([]);
      setSelectedMember(null);
      setSeverity('yellow');
      setReason('');
      setDmUser(true);
    }
  }, [open]);

  useEffect(() => {
    if (!open || !search.trim()) {
      setMatches([]);
      return undefined;
    }
    let cancelled = false;
    const timer = window.setTimeout(async () => {
      try {
        const res = await apiFetch(`/api/members?q=${encodeURIComponent(search.trim())}&limit=8`);
        if (!cancelled) setMatches(res.members || []);
      } catch {
        if (!cancelled) setMatches([]);
      }
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, search]);

  return (
    <ConfirmDialog
      open={open}
      variant={severity === 'red' ? 'danger' : 'warning'}
      title="Issue a Member Warning"
      description="Logs a formal warning on the member's dossier and posts an audit card in your moderation log."
      confirmLabel="Issue Warning"
      busy={busy}
      confirmDisabled={!selectedMember || !reason.trim()}
      onConfirm={() =>
        onSubmit({
          user_id: selectedMember.id,
          display_name: selectedMember.display_name,
          severity,
          reason: reason.trim(),
          dm_user: dmUser,
        })
      }
      onCancel={onCancel}
    >
      <div className="space-y-3">
        <div>
          <label htmlFor="warn-member-search" className="block text-xs font-medium text-ink-secondary mb-1">
            Find Member
          </label>
          {selectedMember ? (
            <div className="flex items-center justify-between rounded-xl bg-accent-soft/60 border border-accent-border px-3 py-2 text-sm">
              <div className="flex items-center gap-2 min-w-0">
                <img
                  src={selectedMember.avatar_url}
                  alt={selectedMember.display_name}
                  className="h-6 w-6 rounded-full border border-line"
                />
                <span className="text-ink font-medium truncate">{selectedMember.display_name}</span>
                <span className="font-mono text-xs text-ink-muted">@{selectedMember.username}</span>
              </div>
              <button
                type="button"
                onClick={() => setSelectedMember(null)}
                className="text-xs font-semibold text-accent-ink hover:underline ml-2 shrink-0"
              >
                Change
              </button>
            </div>
          ) : (
            <div className="space-y-1.5">
              <input
                id="warn-member-search"
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="Type a member's nickname or username..."
                className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
              />
              {matches.length > 0 && (
                <div className="max-h-40 overflow-y-auto rounded-xl bg-card border border-line divide-y divide-line">
                  {matches.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => setSelectedMember(m)}
                      className="w-full px-3 py-2 text-left hover:bg-hover flex items-center gap-2 text-xs transition-colors"
                    >
                      <img
                        src={m.avatar_url}
                        alt={m.display_name}
                        className="h-5 w-5 rounded-full border border-line"
                      />
                      <span className="text-ink font-medium truncate">{m.display_name}</span>
                      <span className="font-mono text-ink-muted">@{m.username}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>

        <div className="flex gap-2">
          <button
            type="button"
            aria-pressed={severity === 'yellow'}
            onClick={() => setSeverity('yellow')}
            className={`wlm-pressable flex-1 py-2 rounded-lg text-xs font-semibold border transition-colors ${
              severity === 'yellow'
                ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                : 'bg-inset border-line text-ink-muted hover:text-ink hover:bg-hover'
            }`}
          >
            Yellow Warning (Heads-up)
          </button>
          <button
            type="button"
            aria-pressed={severity === 'red'}
            onClick={() => setSeverity('red')}
            className={`wlm-pressable flex-1 py-2 rounded-lg text-xs font-semibold border transition-colors ${
              severity === 'red'
                ? 'bg-clay-bg border-clay-border text-clay-ink'
                : 'bg-inset border-line text-ink-muted hover:text-ink hover:bg-hover'
            }`}
          >
            Red Warning (Serious)
          </button>
        </div>

        <div>
          <label htmlFor="warn-reason-box" className="block text-xs font-medium text-ink-secondary mb-1">
            Reason
          </label>
          <textarea
            id="warn-reason-box"
            rows={3}
            maxLength={450}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="Describe what happened clearly..."
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>

        <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
          <input
            type="checkbox"
            checked={dmUser}
            onChange={(e) => setDmUser(e.target.checked)}
            className="rounded border-line-strong bg-card accent-accent"
          />
          Send the member a polite private DM notice
        </label>
      </div>
    </ConfirmDialog>
  );
}

const RESOLVE_OUTCOMES = [
  {
    id: 'addressed',
    label: 'Addressed',
    activeClass: 'bg-sage-bg border-sage-border text-sage-ink',
  },
  {
    id: 'false_alarm',
    label: 'False Alarm',
    activeClass: 'bg-ochre-bg border-ochre-border text-ochre-ink',
  },
  {
    id: 'escalated',
    label: 'Escalated',
    activeClass: 'bg-clay-bg border-clay-border text-clay-ink',
  },
];

export function ResolveFlagModal({ flag, busy, onSubmit, onCancel }) {
  const [note, setNote] = useState('');
  const [outcome, setOutcome] = useState('addressed');

  useEffect(() => {
    if (!flag) {
      setNote('');
      setOutcome('addressed');
    }
  }, [flag]);

  const isChannelFlag = Boolean(flag && !flag.user_id);

  return (
    <ConfirmDialog
      open={Boolean(flag)}
      variant="success"
      title={`Resolve #${flag?.id}?`}
      description="Marks this item as resolved while keeping it in the server history for future reference."
      confirmLabel="Mark Resolved"
      busy={busy}
      onConfirm={() => onSubmit(flag.id, note.trim() || undefined, outcome)}
      onCancel={onCancel}
    >
      <div className="space-y-3">
        <div>
          <span className="block text-xs font-medium text-ink-secondary mb-1.5">
            Outcome
          </span>
          <div className="grid grid-cols-3 gap-2" role="group" aria-label="Resolution outcome">
            {RESOLVE_OUTCOMES.map((opt) => {
              const selected = outcome === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setOutcome(opt.id)}
                  className={`wlm-pressable py-2 px-2.5 rounded-lg text-xs font-semibold border transition-colors ${
                    selected
                      ? opt.activeClass
                      : 'bg-inset border-line text-ink-muted hover:text-ink hover:bg-hover'
                  }`}
                >
                  {opt.label}
                </button>
              );
            })}
          </div>
          {isChannelFlag && (
            <p className="mt-1.5 text-[11px] text-ink-muted leading-relaxed">
              Selecting False Alarm counts toward repeat false-alarm detection and automatic flag abuse safeguards for the reporter.
            </p>
          )}
        </div>

        <div>
          <label htmlFor="resolve-note" className="block text-xs font-medium text-ink-secondary mb-1">
            Resolution Note (optional)
          </label>
          <textarea
            id="resolve-note"
            rows={2}
            maxLength={300}
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder="e.g. Talked it through in chat and everyone cooled down."
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
      </div>
    </ConfirmDialog>
  );
}

export function UnlockChannelModal({ lock, busy, onSubmit, onCancel }) {
  const [reason, setReason] = useState('');
  const [announce, setAnnounce] = useState(true);

  useEffect(() => {
    if (!lock) {
      setReason('');
      setAnnounce(true);
    }
  }, [lock]);

  return (
    <ConfirmDialog
      open={Boolean(lock)}
      variant="success"
      title={`Unlock ${lock?.channel_name}?`}
      description="Restores the exact role permissions that existed before the channel was locked."
      confirmLabel="Unlock Channel"
      busy={busy}
      onConfirm={() =>
        onSubmit(lock.channel_id, { reason: reason.trim() || undefined, announce })
      }
      onCancel={onCancel}
    >
      <div className="space-y-3">
        <div>
          <label htmlFor="unlock-reason" className="block text-xs font-medium text-ink-secondary mb-1">
            Note (optional)
          </label>
          <input
            id="unlock-reason"
            type="text"
            maxLength={400}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="e.g. Ready to reopen chat!"
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
        <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
          <input
            type="checkbox"
            checked={announce}
            onChange={(e) => setAnnounce(e.target.checked)}
            className="rounded border-line-strong bg-card accent-accent"
          />
          Post an &quot;open again&quot; notice inside {lock?.channel_name}
        </label>
      </div>
    </ConfirmDialog>
  );
}
