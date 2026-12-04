import React, { useState } from 'react';
import {
  ClockIcon,
  PencilSquareIcon,
  PlusIcon,
  ScaleIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useToast } from '../../context/ToastContext';
import { actionBadgeClasses, formatNumber, humanizeAction } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';
import ConfirmDialog from '../ConfirmDialog';
import { useModalEscape } from '../modalStack';

const APPEAL_BADGES = {
  pending: 'bg-amber-500/15 text-amber-300 border-amber-500/40',
  upheld: 'bg-rose-500/15 text-rose-300 border-rose-500/40',
  reduced: 'bg-sky-500/15 text-sky-300 border-sky-500/40',
  overturned: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40',
};

export function AppealsQueueTab({
  appealsData,
  statusFilter,
  onStatusFilterChange,
  offset = 0,
  setOffset,
  pageSize = 50,
  currentUserId,
  onOpenDossier,
  onInspectCase,
  onResolved,
}) {
  const toast = useToast();
  const [activeAppeal, setActiveAppeal] = useState(null);
  const [decision, setDecision] = useState('overturned');
  const [decisionReason, setDecisionReason] = useState('');
  const [reverseAction, setReverseAction] = useState(true);
  const [dmUser, setDmUser] = useState(true);
  const [busy, setBusy] = useState(false);

  useModalEscape(Boolean(activeAppeal), () => setActiveAppeal(null), busy);

  const openResolve = (appeal) => {
    setActiveAppeal(appeal);
    setDecision('overturned');
    setDecisionReason('');
    setReverseAction(true);
    setDmUser(true);
  };

  const handleResolve = async (e) => {
    e.preventDefault();
    if (!activeAppeal || !decisionReason.trim() || busy) return;
    setBusy(true);
    try {
      const res = await apiFetch(`/api/moderation/appeals/${activeAppeal.id}/resolve`, {
        method: 'POST',
        body: JSON.stringify({
          status: decision,
          reason: decisionReason.trim(),
          reverse_action: reverseAction,
          dm_user: dmUser,
        }),
      });
      toast.success(
        `Appeal #${activeAppeal.id} marked ${res.appeal.status}${
          res.reversal_status ? ` · ${res.reversal_status}` : ''
        }.`
      );
      setActiveAppeal(null);
      await onResolved?.();
    } catch (err) {
      toast.error(err.message || 'Could not resolve appeal.');
    } finally {
      setBusy(false);
    }
  };

  const isCoiBlocked =
    activeAppeal &&
    currentUserId &&
    String(currentUserId) !== '0' &&
    String(currentUserId) === String(activeAppeal.original_moderator_id);

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        {['pending', '', 'upheld', 'reduced', 'overturned'].map((st) => (
          <button
            key={st || 'all'}
            type="button"
            onClick={() => onStatusFilterChange(st)}
            className={`rounded-full px-3 py-1 text-xs font-semibold border transition capitalize ${
              statusFilter === st
                ? 'bg-indigo-600/25 border-indigo-500 text-indigo-200'
                : 'bg-gray-800 border-gray-700 text-gray-300 hover:text-white'
            }`}
          >
            {st || 'All Appeals'}
          </button>
        ))}
      </div>

      <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
        {!appealsData ? (
          <p className="p-6 text-sm text-gray-400">Loading appeals...</p>
        ) : appealsData.appeals.length === 0 ? (
          <p className="p-8 text-center text-sm text-gray-400">
            No moderation appeals match this filter.
          </p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
              <tr>
                <th className="py-3 px-4">Appeal / Case</th>
                <th className="py-3 px-4">Member</th>
                <th className="py-3 px-4">Appeal Reason</th>
                <th className="py-3 px-4">Issued By</th>
                <th className="py-3 px-4">Status</th>
                <th className="py-3 px-4 text-right">Actions</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-700/70">
              {appealsData.appeals.map((a) => {
                const selfIssued =
                  currentUserId &&
                  String(currentUserId) !== '0' &&
                  String(currentUserId) === String(a.original_moderator_id);
                return (
                  <tr key={a.id} className="hover:bg-gray-700/40">
                    <td className="py-3 px-4 whitespace-nowrap">
                      <div className="font-mono text-xs text-gray-300">Appeal #{a.id}</div>
                      <button
                        type="button"
                        onClick={() => onInspectCase(a.case_id)}
                        className="text-xs text-indigo-300 hover:underline"
                      >
                        Case #{a.case_id} ({humanizeAction(a.action)})
                      </button>
                    </td>
                    <td className="py-3 px-4 whitespace-nowrap">
                      <button
                        type="button"
                        onClick={() => onOpenDossier(a.appellant_id, a.appellant_name)}
                        className="text-indigo-300 hover:underline font-medium text-xs"
                      >
                        {a.appellant_name}
                      </button>
                    </td>
                    <td className="py-3 px-4 text-xs text-gray-300 max-w-md">
                      <p className="line-clamp-2">{a.reason}</p>
                      {a.reviewer_reason && (
                        <p className="text-gray-400 mt-1">
                          <strong>Decision ({a.reviewer_name}):</strong> {a.reviewer_reason}
                        </p>
                      )}
                    </td>
                    <td className="py-3 px-4 text-xs text-gray-400 whitespace-nowrap">
                      {a.original_moderator_name}
                    </td>
                    <td className="py-3 px-4 whitespace-nowrap">
                      <span
                        className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold capitalize ${
                          APPEAL_BADGES[a.status] || 'bg-gray-700 text-gray-200 border-gray-600'
                        }`}
                      >
                        {a.status}
                      </span>
                      {a.status === 'pending' && (
                        <div className="text-[11px] text-gray-400 mt-0.5">
                          Due <TimeDisplay value={a.timeout_at} />
                        </div>
                      )}
                    </td>
                    <td className="py-3 px-4 text-right whitespace-nowrap">
                      {a.status === 'pending' ? (
                        <button
                          type="button"
                          onClick={() => openResolve(a)}
                          title={
                            selfIssued
                              ? 'Conflict of interest: another moderator must resolve this appeal'
                              : 'Review and resolve this appeal'
                          }
                          className={`rounded-lg px-3 py-1.5 text-xs font-semibold transition ${
                            selfIssued
                              ? 'bg-gray-700 text-amber-300 border border-amber-500/40'
                              : 'bg-indigo-600 hover:bg-indigo-500 text-white'
                          }`}
                        >
                          {selfIssued ? 'COI Locked' : 'Review'}
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => onInspectCase(a.case_id)}
                          className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3 py-1.5 text-xs font-semibold text-gray-200"
                        >
                          Case
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>

      {appealsData && setOffset && (offset > 0 || (appealsData.total ?? 0) > pageSize) && (
        <div className="flex items-center justify-between text-xs text-gray-400">
          <span>
            {(appealsData.total ?? 0) === 0
              ? 'No matching appeals'
              : `Showing ${Math.min(offset + 1, appealsData.total)} to ${Math.min(
                  offset + pageSize,
                  appealsData.total
                )} of ${formatNumber(appealsData.total)}`}
          </span>
          <div className="flex gap-2">
            <button
              type="button"
              disabled={offset === 0}
              onClick={() => setOffset((o) => Math.max(0, o - pageSize))}
              className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
            >
              Previous
            </button>
            <button
              type="button"
              disabled={offset + pageSize >= (appealsData.total ?? 0)}
              onClick={() => setOffset((o) => o + pageSize)}
              className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
            >
              Next
            </button>
          </div>
        </div>
      )}

      {activeAppeal && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label={`Review Appeal #${activeAppeal.id}`}
        >
          <div
            className="fixed inset-0 bg-black/70 backdrop-blur-xs"
            onClick={() => !busy && setActiveAppeal(null)}
            aria-hidden="true"
          />
          <div className="relative z-10 bg-gray-800 border border-gray-700 rounded-2xl max-w-lg w-full p-6 space-y-4 shadow-2xl">
            <div className="flex items-start justify-between gap-3">
              <h3 className="text-base font-bold text-white flex items-center gap-2">
                <ScaleIcon className="h-5 w-5 text-indigo-400" />
                Review Appeal #{activeAppeal.id} (Case #{activeAppeal.case_id})
              </h3>
              <button
                type="button"
                disabled={busy}
                onClick={() => !busy && setActiveAppeal(null)}
                aria-label="Close appeal review dialog"
                className="text-gray-400 hover:text-white p-1 disabled:opacity-50"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            <div className="rounded-lg bg-gray-900 border border-gray-700 p-3.5 text-xs text-gray-200 space-y-1">
              <p className="text-gray-400">
                Appellant: <strong className="text-white">{activeAppeal.appellant_name}</strong> ·
                Original Moderator:{' '}
                <strong className="text-white">{activeAppeal.original_moderator_name}</strong>
              </p>
              <p className="whitespace-pre-wrap pt-1">{activeAppeal.reason}</p>
            </div>

            {isCoiBlocked ? (
              <div className="rounded-lg bg-amber-950/50 border border-amber-600/60 p-4 text-xs text-amber-200">
                <strong>Conflict of interest lock:</strong> You issued the original moderation action on Case #{activeAppeal.case_id}. Another moderator or administrator must review this appeal.
              </div>
            ) : (
              <form onSubmit={handleResolve} className="space-y-3">
                <div>
                  <label className="block text-xs font-medium text-gray-300 mb-1">Decision</label>
                  <select
                    value={decision}
                    onChange={(e) => setDecision(e.target.value)}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                  >
                    <option value="overturned">Overturned (voids case &amp; optionally reverses penalty)</option>
                    <option value="reduced">Reduced (partial relief noted on case)</option>
                    <option value="upheld">Upheld (original action stands)</option>
                  </select>
                </div>
                <div>
                  <label className="block text-xs font-medium text-gray-300 mb-1">
                    Explanation (sent to member if DM enabled)
                  </label>
                  <textarea
                    rows={3}
                    required
                    maxLength={1000}
                    value={decisionReason}
                    onChange={(e) => setDecisionReason(e.target.value)}
                    placeholder="Explain the review outcome clearly..."
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
                {decision === 'overturned' && (
                  <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={reverseAction}
                      onChange={(e) => setReverseAction(e.target.checked)}
                      className="rounded border-gray-600 bg-gray-900 accent-emerald-500"
                    />
                    Automatically unban or lift active timeout in Discord
                  </label>
                )}
                <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={dmUser}
                    onChange={(e) => setDmUser(e.target.checked)}
                    className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
                  />
                  Send plain-English decision DM to the member
                </label>
                <div className="flex justify-end gap-2 pt-1">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => !busy && setActiveAppeal(null)}
                    className="rounded-lg bg-gray-700 hover:bg-gray-600 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-gray-100"
                  >
                    Cancel
                  </button>
                  <button
                    type="submit"
                    disabled={busy || !decisionReason.trim()}
                    className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
                  >
                    {busy ? 'Saving...' : 'Confirm Decision'}
                  </button>
                </div>
              </form>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

export function TempBansTab({ tempBans, onOpenDossier, onInspectCase, onLifted }) {
  const toast = useToast();
  const [busyId, setBusyId] = useState(null);
  const [liftTarget, setLiftTarget] = useState(null);

  const handleLiftEarly = async () => {
    if (!liftTarget || busyId) return;
    const tb = liftTarget;
    setBusyId(tb.user_id);
    try {
      const res = await apiFetch(`/api/moderation/temp-bans/${encodeURIComponent(tb.user_id)}`, {
        method: 'DELETE',
      });
      toast.success(`Lifted temporary ban for ${tb.user_name} (${res.discord_status}).`);
      setLiftTarget(null);
      await onLifted?.();
    } catch (err) {
      toast.error(err.message || 'Could not lift temporary ban.');
    } finally {
      setBusyId(null);
    }
  };

  return (
    <>
      <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
        {(tempBans || []).length === 0 ? (
          <div className="p-8 text-center text-sm text-gray-400">
            No active temporary bans right now. Use <code>/ban duration_hours:...</code> or the Member Dossier Ban form to schedule an auto-expiring ban.
          </div>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
              <tr>
                <th className="py-3 px-4">User</th>
                <th className="py-3 px-4">Reason</th>
                <th className="py-3 px-4">Issued By</th>
                <th className="py-3 px-4">Auto-Unbans</th>
                <th className="py-3 px-4 text-right">Actions</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-700/70">
              {tempBans.map((tb) => (
                <tr key={tb.id} className="hover:bg-gray-700/40">
                  <td className="py-3 px-4 whitespace-nowrap">
                    <button
                      type="button"
                      onClick={() => onOpenDossier(tb.user_id, tb.user_name)}
                      className="text-indigo-300 hover:underline font-medium text-xs"
                    >
                      {tb.user_name}
                    </button>
                    {tb.case_id && (
                      <button
                        type="button"
                        onClick={() => onInspectCase(tb.case_id)}
                        className="block text-[11px] text-gray-400 hover:text-indigo-300"
                      >
                        Case #{tb.case_id}
                      </button>
                    )}
                  </td>
                  <td className="py-3 px-4 text-xs text-gray-300 max-w-md">{tb.reason}</td>
                  <td className="py-3 px-4 text-xs text-gray-400 whitespace-nowrap">
                    {tb.moderator_name}
                  </td>
                  <td className="py-3 px-4 text-xs text-amber-300 whitespace-nowrap">
                    <span className="inline-flex items-center gap-1">
                      <ClockIcon className="h-3.5 w-3.5" />
                      <TimeDisplay value={tb.expires_at} mode="local" />
                    </span>
                  </td>
                  <td className="py-3 px-4 text-right whitespace-nowrap">
                    <button
                      type="button"
                      disabled={Boolean(busyId)}
                      onClick={() => setLiftTarget(tb)}
                      className="rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-on-accent"
                    >
                      {busyId === tb.user_id ? 'Lifting...' : 'Unban Early'}
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <ConfirmDialog
        open={Boolean(liftTarget)}
        variant="warning"
        title={`Lift temporary ban for ${liftTarget?.user_name}?`}
        description="This immediately unbans this user in Discord before their scheduled expiration and records the early unban in the moderation log."
        confirmLabel="Unban Early"
        busy={Boolean(busyId)}
        onConfirm={handleLiftEarly}
        onCancel={() => setLiftTarget(null)}
      />
    </>
  );
}

const EMPTY_TEMPLATE = {
  id: null,
  name: '',
  action: 'warn_yellow',
  track: 'conduct',
  reason: '',
  default_duration_minutes: '',
};

export function TemplatesTab({ templates, onChanged }) {
  const toast = useToast();
  const [form, setForm] = useState(EMPTY_TEMPLATE);
  const [busy, setBusy] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState(null);

  const isTimedAction = (action) => action === 'timeout' || action === 'tempban';

  const handleSubmit = async (e) => {
    e.preventDefault();
    setBusy(true);
    try {
      const payload = {
        name: form.name.trim(),
        action: form.action,
        track: form.track,
        reason: form.reason.trim(),
        default_duration_minutes:
          isTimedAction(form.action) && form.default_duration_minutes
            ? Number(form.default_duration_minutes)
            : null,
      };
      if (form.id) {
        await apiFetch(`/api/moderation/templates/${form.id}`, {
          method: 'PUT',
          body: JSON.stringify(payload),
        });
        toast.success(`Updated template "${payload.name}".`);
      } else {
        await apiFetch('/api/moderation/templates', {
          method: 'POST',
          body: JSON.stringify(payload),
        });
        toast.success(`Created template "${payload.name}".`);
      }
      setForm(EMPTY_TEMPLATE);
      await onChanged?.();
    } catch (err) {
      toast.error(err.message || 'Could not save template.');
    } finally {
      setBusy(false);
    }
  };

  const handleDelete = async () => {
    if (!deleteTarget || busy) return;
    const tpl = deleteTarget;
    setBusy(true);
    try {
      await apiFetch(`/api/moderation/templates/${tpl.id}`, { method: 'DELETE' });
      toast.success(`Deleted template "${tpl.name}".`);
      if (form.id === tpl.id) setForm(EMPTY_TEMPLATE);
      setDeleteTarget(null);
      await onChanged?.();
    } catch (err) {
      toast.error(err.message || 'Could not delete template.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <div className="grid grid-cols-1 lg:grid-cols-5 gap-6">
        <form
          onSubmit={handleSubmit}
          className="lg:col-span-2 bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3.5 h-fit"
        >
          <h3 className="text-sm font-semibold text-white flex items-center gap-1.5">
            <PlusIcon className="h-4 w-4 text-indigo-400" />
            {form.id ? `Edit Template #${form.id}` : 'New Moderation Reason Template'}
          </h3>
          <div>
            <label className="block text-xs font-medium text-gray-300 mb-1">Template Name</label>
            <input
              type="text"
              required
              maxLength={80}
              value={form.name}
              onChange={(e) => setForm((p) => ({ ...p, name: e.target.value }))}
              placeholder="e.g. Off-topic spam reminder"
              className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-xs font-medium text-gray-300 mb-1">Action</label>
              <select
                value={form.action}
                onChange={(e) => {
                  const nextAction = e.target.value;
                  setForm((p) => ({
                    ...p,
                    action: nextAction,
                    default_duration_minutes: isTimedAction(nextAction)
                      ? p.default_duration_minutes
                      : '',
                  }));
                }}
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
              >
                <option value="warn_yellow">Yellow Warning</option>
                <option value="warn_red">Red Warning</option>
                <option value="timeout">Timeout</option>
                <option value="kick">Kick</option>
                <option value="ban">Permanent Ban</option>
                <option value="tempban">Temporary Ban</option>
              </select>
            </div>
            <div>
              <label className="block text-xs font-medium text-gray-300 mb-1">Escalation Track</label>
              <select
                value={form.track}
                onChange={(e) => setForm((p) => ({ ...p, track: e.target.value }))}
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
              >
                <option value="conduct">Conduct (180d)</option>
                <option value="content">Content (90d)</option>
              </select>
            </div>
          </div>
          {isTimedAction(form.action) && (
            <div>
              <label className="block text-xs font-medium text-gray-300 mb-1">
                Default Duration (minutes, optional)
              </label>
              <input
                type="number"
                min={1}
                max={525600}
                value={form.default_duration_minutes}
                onChange={(e) =>
                  setForm((p) => ({ ...p, default_duration_minutes: e.target.value }))
                }
                placeholder="e.g. 60 for 1h, 1440 for 1d"
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
              />
            </div>
          )}
          <div>
            <label className="block text-xs font-medium text-gray-300 mb-1">Canned Reason Text</label>
            <textarea
              rows={3}
              required
              maxLength={450}
              value={form.reason}
              onChange={(e) => setForm((p) => ({ ...p, reason: e.target.value }))}
              placeholder="Consistent, calm explanation shown in mod-log and member DMs..."
              className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
            />
          </div>
          <div className="flex gap-2">
            <button
              type="submit"
              disabled={busy}
              className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
            >
              {busy ? 'Saving...' : form.id ? 'Update Template' : 'Create Template'}
            </button>
            {form.id && (
              <button
                type="button"
                onClick={() => setForm(EMPTY_TEMPLATE)}
                className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3 py-2 text-xs font-semibold text-gray-100"
              >
                Cancel Edit
              </button>
            )}
          </div>
        </form>

        <div className="lg:col-span-3 bg-gray-800 border border-gray-700 rounded-xl divide-y divide-gray-700/70">
          {(templates || []).length === 0 ? (
            <p className="p-8 text-center text-sm text-gray-400">
              No reason templates saved yet. Create reusable templates to keep warnings, timeouts, and bans consistent across staff.
            </p>
          ) : (
            templates.map((tpl) => (
              <div key={tpl.id} className="p-4 flex items-start justify-between gap-3">
                <div className="space-y-1 min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <p className="text-sm font-semibold text-white">{tpl.name}</p>
                    <span
                      className={`px-2 py-0.5 rounded-full text-[11px] font-medium ${actionBadgeClasses(tpl.action)}`}
                    >
                      {humanizeAction(tpl.action)}
                    </span>
                    <span className="text-[11px] text-gray-400 capitalize">{tpl.track} track</span>
                    {tpl.default_duration_minutes != null && (
                      <span className="text-[11px] text-indigo-300">
                        {tpl.default_duration_minutes}m default
                      </span>
                    )}
                  </div>
                  <p className="text-xs text-gray-300 break-words">{tpl.reason}</p>
                </div>
                <div className="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    onClick={() =>
                      setForm({
                        id: tpl.id,
                        name: tpl.name,
                        action: tpl.action,
                        track: tpl.track,
                        reason: tpl.reason,
                        default_duration_minutes: isTimedAction(tpl.action)
                          ? tpl.default_duration_minutes ?? ''
                          : '',
                      })
                    }
                    className="p-1.5 rounded-lg bg-gray-700 hover:bg-gray-600 text-gray-200"
                    title="Edit template"
                    aria-label={`Edit template ${tpl.name}`}
                  >
                    <PencilSquareIcon className="h-4 w-4" />
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => setDeleteTarget(tpl)}
                    className="p-1.5 rounded-lg bg-rose-900/50 hover:bg-rose-800/70 text-rose-200 disabled:opacity-50"
                    title="Delete template"
                    aria-label={`Delete template ${tpl.name}`}
                  >
                    <TrashIcon className="h-4 w-4" />
                  </button>
                </div>
              </div>
            ))
          )}
        </div>
      </div>

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        variant="danger"
        title={`Delete template "${deleteTarget?.name}"?`}
        description="This permanently removes this moderation reason template. Existing cases that used it will not be affected."
        confirmLabel="Delete Template"
        busy={busy}
        onConfirm={handleDelete}
        onCancel={() => setDeleteTarget(null)}
      />
    </>
  );
}
