import React, { useEffect, useState } from 'react';
import ConfirmDialog from '../ConfirmDialog';

function BulkRoleModal({ open, selectedCount, roles, busy, onConfirm, onCancel }) {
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
        {tooMany && (
          <div className="rounded-lg bg-red-950/60 border border-red-700 p-3 text-xs text-red-200">
            Bulk role updates support up to 25 members at a time. Please unselect a few members
            first.
          </div>
        )}

        <div className="grid grid-cols-2 gap-2">
          <button
            type="button"
            onClick={() => setMode('add')}
            className={`px-3 py-2 rounded-lg text-xs font-semibold border transition ${
              mode === 'add'
                ? 'bg-emerald-600 text-white border-emerald-500'
                : 'bg-gray-900 text-gray-300 border-gray-700 hover:bg-gray-800'
            }`}
          >
            Add Role
          </button>
          <button
            type="button"
            onClick={() => setMode('remove')}
            className={`px-3 py-2 rounded-lg text-xs font-semibold border transition ${
              mode === 'remove'
                ? 'bg-amber-600 text-white border-amber-500'
                : 'bg-gray-900 text-gray-300 border-gray-700 hover:bg-gray-800'
            }`}
          >
            Remove Role
          </button>
        </div>

        <div>
          <label htmlFor="bulk-role-select" className="block text-xs font-medium text-gray-300 mb-1">
            Role
          </label>
          <select
            id="bulk-role-select"
            value={roleId}
            onChange={(e) => setRoleId(e.target.value)}
            className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
          <label htmlFor="bulk-role-reason" className="block text-xs font-medium text-gray-300 mb-1">
            Audit Log Reason (optional)
          </label>
          <input
            id="bulk-role-reason"
            type="text"
            maxLength={300}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="e.g., Community event role assignment"
            className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
          />
        </div>
      </div>
    </ConfirmDialog>
  );
}

export default BulkRoleModal;
