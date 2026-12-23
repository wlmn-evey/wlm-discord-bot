import React, { useRef, useState } from 'react';
import { ScaleIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useToast } from '../../context/ToastContext';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { announceDecision, appealResult, lastsOnDiscord, penaltyName } from '../../utils/appeals';
import { humanizeAction } from '../../utils/format';
import ModalPortal from '../ModalPortal';
import TimeDisplay from '../TimeDisplay';
import { useModalEscape } from '../modalStack';

// `asks` is the part of `cannot` that says why someone can't choose it.
const DECISIONS = [
  {
    status: 'overturned',
    asks: 'accept',
    label: 'Accept',
    meaning: (penalty) => `The ${penalty} doesn’t count against them anymore.`,
  },
  {
    status: 'reduced',
    asks: 'accept',
    label: 'Partly accept',
    meaning: (penalty) =>
      `The ${penalty} stays on their record, and nothing changes by itself. Write below what you will change.`,
  },
  {
    status: 'upheld',
    asks: 'turn_down',
    label: 'Turn down',
    meaning: (penalty) => `The ${penalty} stands.`,
  },
];

/** Shows an appeal, and lets someone who wasn't involved decide about it. */
export default function AppealDialog({ appeal, onClose, onDecided }) {
  const toast = useToast();
  const [decision, setDecision] = useState('');
  const [why, setWhy] = useState('');
  const [lift, setLift] = useState(true);
  const [tell, setTell] = useState(true);
  const [busy, setBusy] = useState(false);
  const dialogRef = useRef(null);
  useFocusTrap(dialogRef, true);
  useModalEscape(true, onClose, busy);

  const penalty = penaltyName(appeal.action);
  const cannot = appeal.cannot ?? {};

  const handleSubmit = async (event) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    try {
      const answer = await apiFetch(`/api/moderation/appeals/${appeal.id}/resolve`, {
        method: 'POST',
        body: JSON.stringify({
          status: decision,
          reason: why.trim(),
          reverse_action: lift && !cannot.lift,
          dm_user: tell,
        }),
      });
      const result = appealResult(answer.appeal.result).label;
      const untold = tell && !answer.dm_sent ? ' They couldn’t get a private message.' : '';
      announceDecision(toast, `Appeal #${appeal.id}: ${result}.${untold}`, answer);
      onClose();
      await onDecided?.();
    } catch (err) {
      toast.error(err.message || 'Could not save the decision.');
      setBusy(false);
      if (err.status === 409) {
        // Someone else was faster, so there is nothing left to decide here.
        onClose();
        await onDecided?.();
      }
    }
  };

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-50 flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-label={`Review Appeal #${appeal.id}`}
      >
        <div
          className="fixed inset-0 backdrop-blur-xs"
          style={{ backgroundColor: 'var(--scrim)' }}
          onClick={() => !busy && onClose()}
          aria-hidden="true"
        />
        <div
          ref={dialogRef}
          tabIndex={-1}
          className="wlm-popover relative z-10 rounded-2xl max-w-xl w-full max-h-[90vh] overflow-y-auto scroll-pb-24 p-6 space-y-4 focus:outline-none"
        >
          <div className="flex items-start justify-between gap-3">
            <h3 className="font-display text-base font-bold text-ink flex items-center gap-2 min-w-0">
              <ScaleIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
              <span className="[overflow-wrap:anywhere]">
                Appeal #{appeal.id} from {appeal.appellant_name}
              </span>
            </h3>
            <button
              type="button"
              disabled={busy}
              onClick={onClose}
              aria-label="Close appeal"
              className="wlm-pressable -m-2 p-3 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50 shrink-0"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          </div>

          <dl className="rounded-lg bg-inset border border-line p-3.5 text-sm space-y-3 [overflow-wrap:anywhere]">
            <div>
              <dt className="font-semibold text-ink">
                Case #{appeal.case_id}: {humanizeAction(appeal.action)} by {appeal.original_moderator_name}
              </dt>
              <dd className="text-ink-secondary">{appeal.case_reason}</dd>
            </div>
            <div>
              <dt className="font-semibold text-ink">What {appeal.appellant_name} says</dt>
              <dd className="whitespace-pre-wrap text-ink-secondary">{appeal.reason}</dd>
            </div>
          </dl>
          <p className="text-sm text-ink-secondary">
            Someone has to decide by <TimeDisplay value={appeal.timeout_at} mode="local" />, or the {penalty} stands.
          </p>

          {cannot.turn_down ? (
            <p className="rounded-lg bg-ochre-bg border border-ochre-border p-4 text-sm text-ochre-ink">
              {cannot.turn_down}
            </p>
          ) : (
            <form onSubmit={handleSubmit} className="space-y-4">
              <fieldset className="space-y-2">
                <legend className="text-sm font-semibold text-ink mb-1">Your decision</legend>
                {DECISIONS.map(({ status, asks, label, meaning }) => (
                  <label
                    key={status}
                    className={`flex items-start gap-3 rounded-lg border p-3 text-sm transition-colors ${
                      decision === status ? 'bg-accent-soft border-accent' : 'bg-card border-line'
                    } ${cannot[asks] ? 'opacity-60' : 'cursor-pointer hover:bg-hover'}`}
                  >
                    <input
                      type="radio"
                      name="decision"
                      required
                      value={status}
                      checked={decision === status}
                      disabled={Boolean(cannot[asks])}
                      onChange={() => setDecision(status)}
                      className="mt-0.5 accent-accent"
                    />
                    <span>
                      <span className="block font-semibold text-ink">{label}</span>
                      <span className="text-ink-secondary">{meaning(penalty)}</span>
                    </span>
                  </label>
                ))}
                {cannot.accept && <p className="text-sm text-ochre-ink">{cannot.accept}</p>}
              </fieldset>

              {decision === 'overturned' && lastsOnDiscord(appeal.action) && (
                <div className="space-y-1">
                  <label className="flex items-center gap-2 min-h-11 text-sm text-ink cursor-pointer">
                    <input
                      type="checkbox"
                      checked={lift && !cannot.lift}
                      disabled={Boolean(cannot.lift)}
                      onChange={(event) => setLift(event.target.checked)}
                      className="rounded border-line bg-canvas accent-sage-fill"
                    />
                    Lift the {penalty} on Discord too
                  </label>
                  {cannot.lift && <p className="text-sm text-ochre-ink">{cannot.lift}</p>}
                </div>
              )}

              <div>
                <label htmlFor="appeal-why" className="block text-sm font-semibold text-ink mb-1">
                  Why (the member can read this)
                </label>
                <textarea
                  id="appeal-why"
                  rows={3}
                  required
                  maxLength={1000}
                  value={why}
                  onChange={(event) => setWhy(event.target.value)}
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink"
                />
              </div>
              <label className="flex items-center gap-2 min-h-11 text-sm text-ink cursor-pointer">
                <input
                  type="checkbox"
                  checked={tell}
                  onChange={(event) => setTell(event.target.checked)}
                  className="rounded border-line bg-canvas accent-accent"
                />
                Tell them in a private message too
              </label>
              <div className="sticky -bottom-6 -mx-6 -mb-6 flex justify-end gap-2 border-t border-line bg-[var(--surface-elevated)] px-6 py-4">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="wlm-pressable min-h-11 rounded-lg bg-canvas hover:bg-hover border border-line disabled:opacity-50 px-4 py-2 text-sm font-semibold text-ink"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable min-h-11 rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-4 py-2 text-sm font-semibold text-on-accent"
                >
                  {busy ? 'Saving...' : 'Save Decision'}
                </button>
              </div>
            </form>
          )}
        </div>
      </div>
    </ModalPortal>
  );
}
