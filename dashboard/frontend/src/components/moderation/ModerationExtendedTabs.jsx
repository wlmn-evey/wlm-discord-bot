import React, { useState } from 'react';
import {
  ClockIcon,
  PencilSquareIcon,
  PlusIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useToast } from '../../context/ToastContext';
import { actionBadgeClasses, formatNumber, humanizeAction } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';
import AppealResultBadge from '../AppealResultBadge';
import ConfirmDialog from '../ConfirmDialog';
import AppealDialog from './AppealDialog';

// An appeal that ran out is stored like one that was turned down: the penalty stands.
const APPEAL_FILTERS = [
  ['pending', 'Waiting'],
  ['', 'All Appeals'],
  ['overturned', 'Accepted'],
  ['reduced', 'Partly Accepted'],
  ['upheld', 'Penalty Stands'],
];

/** What someone should know about an appeal before they open it. */
function whatTheyCannotDo(cannot) {
  if (cannot?.turn_down) return cannot.turn_down;
  return cannot?.accept ? 'You can turn it down, but not accept it.' : null;
}

/** Who appeals what, in their own words, and how it stands. Side by side where there is room. */
function AppealItem({ appeal, onOpen, onOpenDossier, onInspectCase }) {
  const waiting = appeal.result === 'waiting';
  const limits = whatTheyCannotDo(appeal.cannot);
  const canDecide = waiting && !appeal.cannot?.turn_down;
  return (
    <li className="grid gap-x-6 gap-y-3 p-4 sm:px-5 text-sm hover:bg-hover/60 transition-colors @2xl:grid-cols-[minmax(0,2fr)_minmax(0,3fr)_14rem]">
      <div className="space-y-1 [overflow-wrap:anywhere]">
        <p className="text-ink">
          <strong>Appeal #{appeal.id}</strong> from{' '}
          <button
            type="button"
            onClick={() => onOpenDossier(appeal.appellant_id, appeal.appellant_name)}
            className="text-left font-semibold text-accent-ink hover:underline"
          >
            {appeal.appellant_name}
          </button>
        </p>
        <p className="text-xs text-ink-muted">
          <button
            type="button"
            onClick={() => onInspectCase(appeal.case_id)}
            className="text-left text-accent-ink hover:underline"
          >
            Case #{appeal.case_id} ({humanizeAction(appeal.action)})
          </button>{' '}
          by {appeal.original_moderator_name}
        </p>
      </div>
      <div className="space-y-1 text-ink-secondary [overflow-wrap:anywhere]">
        <p className="line-clamp-3">{appeal.reason}</p>
        {appeal.reviewer_reason && (
          <p className="text-xs text-ink-muted">
            <strong className="text-ink">Decision ({appeal.reviewer_name}):</strong> {appeal.reviewer_reason}
          </p>
        )}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="space-y-1 text-xs">
          <AppealResultBadge result={appeal.result} />
          {waiting && (
            <p className="text-ink-muted">
              Due <TimeDisplay value={appeal.timeout_at} />
            </p>
          )}
          {limits && <p className="text-ochre-ink">{limits}</p>}
        </div>
        {waiting && (
          <button
            type="button"
            onClick={onOpen}
            aria-label={`${canDecide ? 'Review' : 'Read'} appeal #${appeal.id}`}
            className={`wlm-pressable min-h-11 rounded-lg px-4 py-2 text-sm font-semibold transition-colors ${
              canDecide
                ? 'bg-accent hover:bg-accent-hover text-on-accent'
                : 'bg-canvas hover:bg-hover border border-line text-ink'
            }`}
          >
            {canDecide ? 'Review' : 'Read'}
          </button>
        )}
      </div>
    </li>
  );
}

export function AppealsQueueTab({
  queueState,
  appealsData,
  statusFilter,
  onStatusFilterChange,
  offset = 0,
  setOffset,
  pageSize = 50,
  onOpenDossier,
  onInspectCase,
  onResolved,
}) {
  const [openAppeal, setOpenAppeal] = useState(null);

  return (
    <div className="divide-y divide-line bg-card">
      <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center gap-2">
        {APPEAL_FILTERS.map(([status, label]) => (
          <button
            key={label}
            type="button"
            aria-pressed={statusFilter === status}
            onClick={() => onStatusFilterChange(status)}
            className={`rounded-lg px-3 py-1.5 text-xs font-semibold border transition-colors ${
              statusFilter === status
                ? 'bg-accent-soft border-accent text-accent-ink'
                : 'bg-card border-line text-ink-secondary hover:text-ink hover:bg-hover'
            }`}
          >
            {label}
          </button>
        ))}
      </div>

      <div className="@container bg-card">
        {!appealsData ? (
          queueState || <p className="p-6 text-sm text-ink-muted">Loading appeals...</p>
        ) : appealsData.appeals.length === 0 ? (
          <p className="p-8 text-center text-sm text-ink-muted">
            No moderation appeals match this filter.
          </p>
        ) : (
          <ul className="divide-y divide-line">
            {appealsData.appeals.map((a) => (
              <AppealItem
                key={a.id}
                appeal={a}
                onOpen={() => setOpenAppeal(a)}
                onOpenDossier={onOpenDossier}
                onInspectCase={onInspectCase}
              />
            ))}
          </ul>
        )}
      </div>

      {appealsData && setOffset && (offset > 0 || (appealsData.total ?? 0) > pageSize) && (
        <div className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
          <span className="font-mono tabular-nums">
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
              className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
            >
              Previous
            </button>
            <button
              type="button"
              disabled={offset + pageSize >= (appealsData.total ?? 0)}
              onClick={() => setOffset((o) => o + pageSize)}
              className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
            >
              Next
            </button>
          </div>
        </div>
      )}

      {openAppeal && (
        <AppealDialog
          key={openAppeal.id}
          appeal={openAppeal}
          onClose={() => setOpenAppeal(null)}
          onDecided={onResolved}
        />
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
      <div className="bg-card overflow-x-auto">
        {(tempBans || []).length === 0 ? (
          <div className="p-8 text-center text-sm text-ink-muted">
            No active temporary bans right now. Use{' '}
            <code className="font-mono text-ink">/ban duration_hours:...</code> or the Member Dossier Ban form to schedule an auto-expiring ban.
          </div>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
              <tr>
                <th className="py-3 px-4">User</th>
                <th className="py-3 px-4">Reason</th>
                <th className="py-3 px-4">Issued By</th>
                <th className="py-3 px-4">Auto-Unbans</th>
                <th className="py-3 px-4 text-right">Actions</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {tempBans.map((tb) => (
                <tr key={tb.id} className="hover:bg-hover/60 transition-colors">
                  <td className="py-3 px-4 whitespace-nowrap">
                    <button
                      type="button"
                      onClick={() => onOpenDossier(tb.user_id, tb.user_name)}
                      className="text-accent-ink hover:underline font-semibold text-xs"
                    >
                      {tb.user_name}
                    </button>
                    {tb.case_id && (
                      <button
                        type="button"
                        onClick={() => onInspectCase(tb.case_id)}
                        className="block font-mono text-[11px] text-ink-muted hover:text-accent-ink"
                      >
                        Case #{tb.case_id}
                      </button>
                    )}
                  </td>
                  <td className="py-3 px-4 text-xs text-ink-secondary max-w-md">
                    {tb.confirmation_pending && (
                      <p className="mb-1 font-semibold text-ochre-ink">
                        Awaiting verification. Check the current ban in Discord before taking action.
                      </p>
                    )}
                    {tb.reason}
                  </td>
                  <td className="py-3 px-4 text-xs text-ink-muted whitespace-nowrap">
                    {tb.moderator_name}
                  </td>
                  <td className="py-3 px-4 text-xs text-ochre-ink whitespace-nowrap">
                    <span className="inline-flex items-center gap-1">
                      <ClockIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      <TimeDisplay value={tb.expires_at} mode="local" />
                    </span>
                  </td>
                  <td className="py-3 px-4 text-right whitespace-nowrap">
                    <button
                      type="button"
                      disabled={Boolean(busyId) || tb.confirmation_pending}
                      onClick={() => setLiftTarget(tb)}
                      className="wlm-pressable rounded-lg bg-sage-fill disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-on-accent"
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

export function TemplatesTab({ templates, onChanged, queueState }) {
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
      <div className="grid grid-cols-1 lg:grid-cols-5 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card">
        <form onSubmit={handleSubmit} className="lg:col-span-2 bg-inset/25 p-5 space-y-3.5">
          <h3 className="font-display text-sm font-bold text-ink flex items-center gap-1.5">
            <PlusIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
            {form.id ? `Edit Template #${form.id}` : 'New Moderation Reason Template'}
          </h3>
          <div>
            <label className="block text-xs font-semibold text-ink-secondary mb-1">
              Template Name
            </label>
            <input
              type="text"
              required
              maxLength={80}
              value={form.name}
              onChange={(e) => setForm((p) => ({ ...p, name: e.target.value }))}
              placeholder="e.g. Off-topic spam reminder"
              className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-xs font-semibold text-ink-secondary mb-1">Action</label>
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
                className="w-full rounded-lg bg-card border border-line px-2.5 py-2 text-xs text-ink"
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
              <label className="block text-xs font-semibold text-ink-secondary mb-1">
                Escalation Track
              </label>
              <select
                value={form.track}
                onChange={(e) => setForm((p) => ({ ...p, track: e.target.value }))}
                className="w-full rounded-lg bg-card border border-line px-2.5 py-2 text-xs text-ink"
              >
                <option value="conduct">Conduct (180d)</option>
                <option value="content">Content (90d)</option>
              </select>
            </div>
          </div>
          {isTimedAction(form.action) && (
            <div>
              <label className="block text-xs font-semibold text-ink-secondary mb-1">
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
                className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
              />
            </div>
          )}
          <div>
            <label className="block text-xs font-semibold text-ink-secondary mb-1">
              Canned Reason Text
            </label>
            <textarea
              rows={3}
              required
              maxLength={450}
              value={form.reason}
              onChange={(e) => setForm((p) => ({ ...p, reason: e.target.value }))}
              placeholder="Clear, consistent explanation shown in mod-log and member DMs..."
              className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
            />
          </div>
          <div className="flex gap-2">
            <button
              type="submit"
              disabled={busy}
              className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-4 py-2 text-xs font-semibold text-on-accent"
            >
              {busy ? 'Saving...' : form.id ? 'Update Template' : 'Create Template'}
            </button>
            {form.id && (
              <button
                type="button"
                onClick={() => setForm(EMPTY_TEMPLATE)}
                className="wlm-pressable rounded-lg bg-card hover:bg-hover border border-line px-3 py-2 text-xs font-semibold text-ink"
              >
                Cancel Edit
              </button>
            )}
          </div>
        </form>

        <div className="lg:col-span-3 divide-y divide-line bg-card">
          {queueState ? queueState : (templates || []).length === 0 ? (
            <p className="p-8 text-center text-sm text-ink-muted">
              No reason templates saved yet. Create reusable templates to keep warnings, timeouts, and bans consistent across staff.
            </p>
          ) : (
            templates.map((tpl) => (
              <div
                key={tpl.id}
                className="p-4 sm:px-5 flex items-start justify-between gap-3 hover:bg-hover/60 transition-colors"
              >
                <div className="space-y-1 min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <p className="text-sm font-semibold text-ink">{tpl.name}</p>
                    <span
                      className={`px-2 py-0.5 rounded-md text-[11px] font-medium ${actionBadgeClasses(tpl.action)}`}
                    >
                      {humanizeAction(tpl.action)}
                    </span>
                    <span className="font-mono text-[11px] text-ink-muted capitalize">
                      {tpl.track} track
                    </span>
                    {tpl.default_duration_minutes != null && (
                      <span className="font-mono text-[11px] text-accent-ink">
                        {tpl.default_duration_minutes}m default
                      </span>
                    )}
                  </div>
                  <p className="text-xs text-ink-secondary break-words">{tpl.reason}</p>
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
                    className="p-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink-secondary hover:text-ink"
                    title="Edit template"
                    aria-label={`Edit template ${tpl.name}`}
                  >
                    <PencilSquareIcon className="h-4 w-4" aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => setDeleteTarget(tpl)}
                    className="p-1.5 rounded-lg bg-clay-bg hover:opacity-85 border border-clay-border text-clay-ink disabled:opacity-50"
                    title="Delete template"
                    aria-label={`Delete template ${tpl.name}`}
                  >
                    <TrashIcon className="h-4 w-4" aria-hidden="true" />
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
