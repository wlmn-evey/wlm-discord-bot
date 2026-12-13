import React, { useCallback, useEffect, useState } from 'react';
import { ClipboardDocumentListIcon, MagnifyingGlassIcon } from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useDossier } from '../../context/DossierContext';
import { formatNumber } from '../../utils/format';
import { xpSourceBadge } from '../../utils/xp';
import TimeDisplay from '../TimeDisplay';

const PAGE_SIZE = 30;

const SOURCE_FILTERS = [
  { id: 'all', label: 'All Sources' },
  { id: 'message', label: 'Message' },
  { id: 'voice', label: 'Voice' },
  { id: 'reaction', label: 'Reaction' },
  { id: 'admin_award', label: 'Admin' },
  { id: 'system', label: 'System' },
  { id: 'user_reset', label: 'Member Reset' },
  { id: 'reset', label: 'Server Reset' },
];

const SOURCE_BADGE_CLASSES = {
  message: 'bg-accent-soft text-accent-ink border-accent-border',
  voice: 'bg-sage-bg text-sage-ink border-sage-border',
  reaction: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  admin_award: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border',
  system: 'bg-sky-bg text-sky-ink border-sky-border',
  reset: 'bg-clay-bg text-clay-ink border-clay-border',
  user_reset: 'bg-clay-bg text-clay-ink border-clay-border',
};

export default function XpLedgerTab({ canModerate, refreshKey }) {
  const { openDossier } = useDossier();

  const [sourceFilter, setSourceFilter] = useState('all');
  const [userIdInput, setUserIdInput] = useState('');
  const [appliedUserId, setAppliedUserId] = useState('');
  const [offset, setOffset] = useState(0);
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const ledgerGuard = useAbortableRequest();

  const loadLedger = useCallback(async () => {
    const { signal, isCurrent } = ledgerGuard.begin();
    setLoading(true);
    setData(null);
    setError(null);
    try {
      const params = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(offset),
      });
      if (sourceFilter !== 'all') params.set('source', sourceFilter);
      if (appliedUserId.trim()) params.set('user_id', appliedUserId.trim());
      const res = await apiFetch(`/api/xp/ledger?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      if (!Array.isArray(res?.entries) || !Number.isInteger(res.total)) {
        throw new Error('The server returned an incomplete XP ledger.');
      }
      setData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setError(err.message);
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [sourceFilter, appliedUserId, offset, ledgerGuard]);

  useEffect(() => {
    loadLedger();
  }, [loadLedger, refreshKey]);

  const handleApplyUserFilter = (e) => {
    e.preventDefault();
    setOffset(0);
    setAppliedUserId(userIdInput.trim());
  };

  const entries = data?.entries || [];
  const total = data?.total || 0;

  return (
    <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
      <div className="bg-card px-5 py-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <ClipboardDocumentListIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
            <div>
              <h2 className="font-display text-base font-bold text-ink">
                XP Audit Ledger
              </h2>
              <p className="text-xs text-ink-muted">
                Full history of every XP award, deduction, and reset (
                <span className="font-mono tabular-nums">{formatNumber(total)}</span> matching rows).
              </p>
            </div>
          </div>

          <form onSubmit={handleApplyUserFilter} className="flex flex-wrap items-center gap-1.5">
            <div className="relative">
              <MagnifyingGlassIcon
                className="h-4 w-4 text-ink-muted absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
                aria-hidden="true"
              />
              <input
                type="text"
                inputMode="numeric"
                pattern="[0-9]{15,22}"
                title="Enter a Discord user ID with 15 to 22 digits."
                value={userIdInput}
                onChange={(e) => setUserIdInput(e.target.value)}
                placeholder="Filter by Discord User ID"
                aria-label="Filter ledger by Discord User ID"
                className="w-52 rounded-lg bg-canvas border border-line pl-8 pr-3 py-1.5 text-xs font-mono text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <button
              type="submit"
              className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
            >
              Filter
            </button>
            {appliedUserId && (
              <button
                type="button"
                onClick={() => {
                  setUserIdInput('');
                  setAppliedUserId('');
                  setOffset(0);
                }}
                className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover border border-line text-ink-secondary hover:text-ink"
              >
                Clear
              </button>
            )}
          </form>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap gap-1.5">
            {SOURCE_FILTERS.map((f) => (
              <button
                key={f.id}
                type="button"
                aria-pressed={sourceFilter === f.id}
                onClick={() => {
                  setSourceFilter(f.id);
                  setOffset(0);
                }}
                className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                  sourceFilter === f.id
                    ? 'bg-accent-soft border-accent text-accent-ink'
                    : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                }`}
              >
                {f.label}
              </button>
            ))}
          </div>

          {(offset > 0 || total > PAGE_SIZE) && (
            <div className="flex items-center gap-2 text-xs">
              <button
                type="button"
                disabled={offset === 0 || loading}
                onClick={() => setOffset((o) => Math.max(0, o - PAGE_SIZE))}
                className="wlm-pressable px-2.5 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
              >
                Previous
              </button>
              <span className="font-mono text-ink-muted tabular-nums">
                {total === 0
                  ? '0 entries'
                  : `${Math.min(offset + 1, total)}-${Math.min(offset + PAGE_SIZE, total)} of ${formatNumber(total)}`}
              </span>
              <button
                type="button"
                disabled={offset + PAGE_SIZE >= total || loading}
                onClick={() => setOffset((o) => o + PAGE_SIZE)}
                className="wlm-pressable px-2.5 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
              >
                Next
              </button>
            </div>
          )}
        </div>
      </div>

      {error && (
        <div
          role="alert"
          className="bg-clay-bg px-5 py-3.5 text-xs text-clay-ink flex flex-wrap items-center justify-between gap-2"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={loadLedger}
            className="wlm-pressable px-3 py-1 rounded-lg bg-clay-fill hover:opacity-90 text-on-accent font-semibold"
          >
            Retry
          </button>
        </div>
      )}

      <div className="bg-card overflow-x-auto">
        {error ? null : loading ? (
          <p role="status" className="p-8 text-center text-sm text-ink-muted">Loading XP ledger...</p>
        ) : entries.length === 0 ? (
          <p className="p-8 text-center text-sm text-ink-muted">
            No XP ledger entries match the current filters yet.
          </p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
              <tr>
                <th className="py-3 px-4">When</th>
                <th className="py-3 px-4">Member</th>
                <th className="py-3 px-4">Source</th>
                <th className="py-3 px-4 text-right">Delta</th>
                <th className="py-3 px-4">Reason</th>
                <th className="py-3 px-4 hidden md:table-cell">Actor</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {entries.map((row) => {
                const badge = xpSourceBadge(row.source);
                const badgeClasses =
                  SOURCE_BADGE_CLASSES[row.source] || 'bg-inset text-ink-secondary border-line';
                const positive = row.amount >= 0;
                return (
                  <tr key={row.id} className="hover:bg-hover/60 transition-colors">
                    <td className="py-2.5 px-4 text-xs text-ink-muted whitespace-nowrap">
                      <TimeDisplay value={row.created_at} />
                    </td>
                    <td className="py-2.5 px-4">
                      <div className="flex items-center gap-2">
                        {row.user_avatar_url && (
                          <img
                            src={row.user_avatar_url}
                            alt=""
                            className="h-6 w-6 rounded-full border border-line shrink-0"
                          />
                        )}
                        {canModerate ? (
                          <button
                            type="button"
                            onClick={() => openDossier(row.user_id, row.user_name)}
                            className="text-xs font-semibold text-accent-ink hover:underline truncate max-w-[160px]"
                          >
                            {row.user_name}
                          </button>
                        ) : (
                          <span className="text-xs font-semibold text-ink truncate max-w-[160px]">
                            {row.user_name}
                          </span>
                        )}
                      </div>
                    </td>
                    <td className="py-2.5 px-4 whitespace-nowrap">
                      <span
                        className={`inline-flex items-center px-2 py-0.5 rounded-md text-[11px] font-semibold border ${badgeClasses}`}
                      >
                        {SOURCE_FILTERS.find((source) => source.id === row.source)?.label || badge.label}
                      </span>
                    </td>
                    <td
                      className={`py-2.5 px-4 text-right font-mono font-semibold text-xs whitespace-nowrap tabular-nums ${
                        positive ? 'text-sage-ink' : 'text-clay-ink'
                      }`}
                    >
                      {positive ? `+${formatNumber(row.amount)}` : formatNumber(row.amount)} XP
                    </td>
                    <td
                      className="py-2.5 px-4 text-xs text-ink-secondary max-w-xs truncate"
                      title={row.reason}
                    >
                      {row.reason || <span className="text-ink-muted">None</span>}
                    </td>
                    <td className="py-2.5 px-4 text-xs text-ink-muted whitespace-nowrap hidden md:table-cell">
                      {row.actor_name || (row.actor_id ? <span className="font-mono tabular-nums">{row.actor_id}</span> : 'Automatic')}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
    </section>
  );
}
