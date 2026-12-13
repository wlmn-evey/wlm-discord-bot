import React, { useEffect, useState } from 'react';
import ConfirmDialog from '../ConfirmDialog';

function BulkRoleModal({ open, selectedCount, roles, failures = [], busy, onConfirm, onCancel }) {
  const [mode, setMode] = useState('add');
  const [roleId, setRoleId] = useState('');
  const [reason, setReason] = useState('');

  useEffect(() => {
    if (open) {
      setMode('add');
      setRoleId('');
      setReason('');
    }
  }, [open]);

  if (!open) return null;

  const assignableRoles = (roles || []).filter((r) => !r.managed);
  const tooMany = selectedCount > 25;

  return (
    <ConfirmDialog
      open={open}
      variant={mode === 'remove' ? 'warning' : 'success'}
      title={`${mode === 'add' ? 'Add' : 'Remove'} a Role for ${selectedCount} Selected Member${
        selectedCount === 1 ? '' : 's'
      }`}
      description="Applies the chosen role change to each selected member while enforcing Discord role hierarchy, staff-role guardrails, and full moderation audit logging."
      confirmLabel={mode === 'add' ? 'Add Role to Selected' : 'Remove Role from Selected'}
      busy={busy}
      confirmDisabled={!roleId || tooMany || selectedCount === 0}
      onConfirm={() =>
        onConfirm({
          role_id: roleId,
          mode,
          reason: reason.trim() || undefined,
        })
      }
      onCancel={onCancel}
    >
      <div className="space-y-3">
        {failures.length > 0 && (
          <div role="alert" className="wlm-inset p-3 text-sm">
            <p>These members remain selected for retry.</p>
            <ul className="list-disc pl-5">
              {failures.map(({ user_id, name, error }) => (
                <li key={user_id}>{name ? `${name} (${user_id})` : user_id} — {error}</li>
              ))}
            </ul>
          </div>
        )}
        {tooMany && (
          <div className="rounded-xl bg-clay-bg border border-clay-border p-3 text-xs text-clay-ink">
            Bulk role updates support up to 25 members at a time. Please unselect a few members
            first.
          </div>
        )}

        <div className="grid grid-cols-2 gap-2">
          <button
            type="button"
            aria-pressed={mode === 'add'}
            onClick={() => setMode('add')}
            className={`wlm-pressable px-3 py-2 rounded-lg text-xs font-semibold border transition-colors ${
              mode === 'add'
                ? 'bg-sage-bg text-sage-ink border-sage-border'
                : 'bg-inset text-ink-secondary border-line hover:bg-hover hover:text-ink'
            }`}
          >
            Add Role
          </button>
          <button
            type="button"
            aria-pressed={mode === 'remove'}
            onClick={() => setMode('remove')}
            className={`wlm-pressable px-3 py-2 rounded-lg text-xs font-semibold border transition-colors ${
              mode === 'remove'
                ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                : 'bg-inset text-ink-secondary border-line hover:bg-hover hover:text-ink'
            }`}
          >
            Remove Role
          </button>
        </div>

        <div>
          <label htmlFor="bulk-role-select" className="block text-xs font-medium text-ink-secondary mb-1">
            Role
          </label>
          <select
            id="bulk-role-select"
            value={roleId}
            onChange={(e) => setRoleId(e.target.value)}
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink"
          >
            <option value="">Choose a role...</option>
            {assignableRoles.map((r) => (
              <option key={r.id} value={r.id}>
                @{r.name}
              </option>
            ))}
          </select>
        </div>

        <div>
          <label htmlFor="bulk-role-reason" className="block text-xs font-medium text-ink-secondary mb-1">
            Audit Log Reason (optional)
          </label>
          <input
            id="bulk-role-reason"
            type="text"
            maxLength={300}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="e.g., Community event role assignment"
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>
      </div>
    </ConfirmDialog>
  );
}

export default BulkRoleModal;
