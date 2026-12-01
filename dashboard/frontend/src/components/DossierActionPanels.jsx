import React, { useState } from 'react';
import { apiFetch } from '../api';
import { useToast } from '../context/ToastContext';

const TIMEOUT_PRESETS = [
  { label: '10 min', minutes: 10 },
  { label: '1 hour', minutes: 60 },
  { label: '6 hours', minutes: 360 },
  { label: '1 day', minutes: 1440 },
  { label: '7 days', minutes: 10080 },
];

export function DossierActionPanels({
  userId,
  displayName,
  isApproved,
  isTimedOut,
  inGuild,
  isAdmin,
  activeTool,
  onCloseTool,
  onSuccess,
}) {
  const toast = useToast();
  const [busy, setBusy] = useState(false);

  // Warn form
  const [severity, setSeverity] = useState('yellow');
  const [warnReason, setWarnReason] = useState('');
  const [warnDm, setWarnDm] = useState(true);

  // Timeout form
  const [durationMinutes, setDurationMinutes] = useState('60');
  const [timeoutReason, setTimeoutReason] = useState('');
  const [timeoutDm, setTimeoutDm] = useState(true);

  // Approve form
  const [pronouns, setPronouns] = useState('');
  const [preferredName, setPreferredName] = useState('');

  // XP form
  const [xpAction, setXpAction] = useState('add');
  const [xpAmount, setXpAmount] = useState('100');
  const [xpReason, setXpReason] = useState('');

  if (!activeTool) return null;

  const submitWarn = async (e) => {
    e.preventDefault();
    if (!warnReason.trim()) return;
    try {
      setBusy(true);
      const res = await apiFetch('/api/warnings', {
        method: 'POST',
        body: JSON.stringify({
          user_id: userId,
          severity,
          reason: warnReason.trim(),
          dm_user: warnDm,
        }),
      });
      toast.success(
        `Issued ${severity === 'red' ? 'Red' : 'Yellow'} warning to ${displayName} (${res.dm_sent ? 'DM sent' : 'no DM sent'}).`
      );
      setWarnReason('');
      onCloseTool();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const submitTimeout = async (e) => {
    e.preventDefault();
    if (!timeoutReason.trim()) return;
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/timeout`, {
        method: 'POST',
        body: JSON.stringify({
          duration_minutes: Number(durationMinutes),
          reason: timeoutReason.trim(),
          dm_user: timeoutDm,
        }),
      });
      toast.success(
        `Timed out ${displayName} (${res.dm_sent ? 'DM sent' : 'no DM sent'}).`
      );
      setTimeoutReason('');
      onCloseTool();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleLiftTimeout = async () => {
    try {
      setBusy(true);
      await apiFetch(`/api/members/${encodeURIComponent(userId)}/timeout`, {
        method: 'DELETE',
        body: JSON.stringify({ reason: timeoutReason.trim() || undefined }),
      });
      toast.success(`Lifted timeout for ${displayName}.`);
      setTimeoutReason('');
      onCloseTool();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const submitApprove = async (e) => {
    e.preventDefault();
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/approve`, {
        method: 'POST',
        body: JSON.stringify({
          pronouns: pronouns.trim() || undefined,
          preferred_name: preferredName.trim() || undefined,
        }),
      });
      if (res.pronoun_warning) {
        toast.warning(res.pronoun_warning, 9000);
      } else {
        toast.success(
          res.status === 'already_approved'
            ? `${displayName} is already approved.`
            : `Approved ${res.display_name}!`
        );
      }
      setPronouns('');
      setPreferredName('');
      onCloseTool();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const submitXp = async (e) => {
    e.preventDefault();
    try {
      setBusy(true);
      const body = {
        action: xpAction,
        reason: xpReason.trim() || undefined,
      };
      if (xpAction !== 'reset') {
        body.amount = Number(xpAmount);
      }
      const res = await apiFetch(`/api/community/xp/${encodeURIComponent(userId)}`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      toast.success(
        `Updated ${displayName}: ${res.old_xp.toLocaleString()} XP (Lv ${res.old_level}) to ${res.new_xp.toLocaleString()} XP (Lv ${res.new_level}).`
      );
      setXpReason('');
      onCloseTool();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="rounded-xl bg-gray-900 border border-indigo-500/40 p-4 space-y-3">
      {activeTool === 'warn' && (
        <form onSubmit={submitWarn} className="space-y-3">
          <div className="flex items-center justify-between">
            <h4 className="text-sm font-semibold text-white">Issue Warning</h4>
            <button type="button" onClick={onCloseTool} className="text-xs text-gray-400 hover:text-white">
              Cancel
            </button>
          </div>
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
                  ? 'bg-red-600/30 border-red-500 text-red-200'
                  : 'bg-gray-800 border-gray-700 text-gray-400'
              }`}
            >
              Red Warning
            </button>
          </div>
          <textarea
            rows={2}
            required
            maxLength={450}
            aria-label="Warning reason"
            value={warnReason}
            onChange={(e) => setWarnReason(e.target.value)}
            placeholder="Explain what happened clearly so staff and the member understand..."
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
          <label className="flex items-center gap-2 text-xs text-gray-300">
            <input
              type="checkbox"
              checked={warnDm}
              onChange={(e) => setWarnDm(e.target.checked)}
              className="rounded border-gray-600 bg-gray-800"
            />
            Send a polite private DM notice to this member
          </label>
          <button
            type="submit"
            disabled={busy || !warnReason.trim()}
            className="w-full py-2 rounded-lg text-sm font-semibold bg-amber-600 hover:bg-amber-500 text-white disabled:opacity-50"
          >
            {busy ? 'Issuing Warning...' : 'Issue Warning'}
          </button>
        </form>
      )}

      {activeTool === 'timeout' && inGuild && (
        <div className="space-y-3">
          <div className="flex items-center justify-between">
            <h4 className="text-sm font-semibold text-white">
              {isTimedOut ? 'Lift or Replace Timeout' : 'Time Out Member'}
            </h4>
            <button type="button" onClick={onCloseTool} className="text-xs text-gray-400 hover:text-white">
              Cancel
            </button>
          </div>
          {isTimedOut && (
            <div className="rounded-lg bg-emerald-950/40 border border-emerald-700/50 p-3 space-y-2">
              <p className="text-xs text-emerald-200">
                This member is currently timed out. You can lift their timeout right away below.
              </p>
              <button
                type="button"
                disabled={busy}
                onClick={handleLiftTimeout}
                className="w-full py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
              >
                {busy ? 'Lifting...' : 'Lift Timeout Early'}
              </button>
            </div>
          )}
          <form onSubmit={submitTimeout} className="space-y-3">
            <div className="flex flex-wrap gap-1.5">
              {TIMEOUT_PRESETS.map((p) => (
                <button
                  key={p.minutes}
                  type="button"
                  aria-pressed={Number(durationMinutes) === p.minutes}
                  onClick={() => setDurationMinutes(String(p.minutes))}
                  className={`px-2.5 py-1 rounded-md text-xs font-medium border ${
                    Number(durationMinutes) === p.minutes
                      ? 'bg-indigo-600/30 border-indigo-500 text-indigo-200'
                      : 'bg-gray-800 border-gray-700 text-gray-300'
                  }`}
                >
                  {p.label}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-2">
              <label className="text-xs text-gray-400 shrink-0" htmlFor="dossier-timeout-mins">
                Minutes:
              </label>
              <input
                id="dossier-timeout-mins"
                type="number"
                min={1}
                max={40320}
                value={durationMinutes}
                onChange={(e) => setDurationMinutes(e.target.value)}
                className="w-28 rounded-lg bg-gray-800 border border-gray-700 px-2.5 py-1 text-sm text-white"
              />
            </div>
            <textarea
              rows={2}
              required
              maxLength={450}
              aria-label="Timeout reason"
              value={timeoutReason}
              onChange={(e) => setTimeoutReason(e.target.value)}
              placeholder="Reason for the timeout..."
              className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
            />
            <label className="flex items-center gap-2 text-xs text-gray-300">
              <input
                type="checkbox"
                checked={timeoutDm}
                onChange={(e) => setTimeoutDm(e.target.checked)}
                className="rounded border-gray-600 bg-gray-800"
              />
              Send a private DM letting them know when their timeout ends
            </label>
            <button
              type="submit"
              disabled={busy || !timeoutReason.trim() || !Number(durationMinutes)}
              className="w-full py-2 rounded-lg text-sm font-semibold bg-orange-600 hover:bg-orange-500 text-white disabled:opacity-50"
            >
              {busy ? 'Applying Timeout...' : 'Apply Timeout'}
            </button>
          </form>
        </div>
      )}

      {activeTool === 'approve' && inGuild && !isApproved && (
        <form onSubmit={submitApprove} className="space-y-3">
          <div className="flex items-center justify-between">
            <h4 className="text-sm font-semibold text-white">Approve Waiting-Room Member</h4>
            <button type="button" onClick={onCloseTool} className="text-xs text-gray-400 hover:text-white">
              Cancel
            </button>
          </div>
          <p className="text-xs text-gray-400">
            Optionally add their pronouns now so hourly checks do not return them to the waiting room.
          </p>
          <input
            type="text"
            maxLength={28}
            aria-label="Member pronouns"
            value={pronouns}
            onChange={(e) => setPronouns(e.target.value)}
            placeholder="Pronouns (optional, e.g. she/her, none, or she/her, they/them)"
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
          <input
            type="text"
            maxLength={24}
            aria-label="Preferred name"
            value={preferredName}
            onChange={(e) => setPreferredName(e.target.value)}
            placeholder="Shorter preferred name (optional)"
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
          <button
            type="submit"
            disabled={busy}
            className="w-full py-2 rounded-lg text-sm font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
          >
            {busy ? 'Approving...' : 'Approve Member'}
          </button>
        </form>
      )}

      {activeTool === 'xp' && isAdmin && (
        <form onSubmit={submitXp} className="space-y-3">
          <div className="flex items-center justify-between">
            <h4 className="text-sm font-semibold text-white">Adjust Server XP</h4>
            <button type="button" onClick={onCloseTool} className="text-xs text-gray-400 hover:text-white">
              Cancel
            </button>
          </div>
          <div className="flex gap-2">
            {[
              { id: 'add', label: 'Add / Remove' },
              { id: 'set', label: 'Set Exact XP' },
              { id: 'reset', label: 'Reset to 0' },
            ].map((opt) => (
              <button
                key={opt.id}
                type="button"
                aria-pressed={xpAction === opt.id}
                onClick={() => setXpAction(opt.id)}
                className={`flex-1 py-1.5 rounded-lg text-xs font-medium border ${
                  xpAction === opt.id
                    ? 'bg-indigo-600/30 border-indigo-500 text-indigo-200'
                    : 'bg-gray-800 border-gray-700 text-gray-400'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
          {xpAction !== 'reset' && (
            <input
              type="number"
              required
              aria-label="XP amount"
              value={xpAmount}
              onChange={(e) => setXpAmount(e.target.value)}
              placeholder={xpAction === 'add' ? 'Amount (e.g. 250 or -100)' : 'Exact total XP'}
              className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white"
            />
          )}
          <input
            type="text"
            maxLength={200}
            aria-label="XP adjustment reason"
            value={xpReason}
            onChange={(e) => setXpReason(e.target.value)}
            placeholder="Reason for the audit log (optional)"
            className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
          <button
            type="submit"
            disabled={busy || (xpAction !== 'reset' && (xpAmount === '' || (xpAction === 'add' && Number(xpAmount) === 0)))}
            className="w-full py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
          >
            {busy ? 'Saving XP...' : 'Save XP Change'}
          </button>
        </form>
      )}
    </div>
  );
}
