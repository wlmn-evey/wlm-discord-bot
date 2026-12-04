import React, { useCallback, useEffect, useState } from 'react';
import { ClipboardDocumentListIcon, MagnifyingGlassIcon } from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useDossier } from '../../context/DossierContext';
import { formatNumber } from '../../utils/format';
import { xpSourceBadge } from '../../utils/xp';
import TimeDisplay from '../TimeDisplay';

const PAGE_SIZE = 30;

const SOURCE_FILTERS = [
  { id: 'all', label: 'All Sources' },
  { id: 'message', label: '💬 Message' },
  { id: 'voice', label: '🎙️ Voice' },
  { id: 'reaction', label: '✨ Reaction' },
  { id: 'admin_award', label: '🛡️ Admin' },
  { id: 'system', label: '⚙️ System' },
  { id: 'reset', label: '🔄 Reset' },
];

export default function XpLedgerTab({ canModerate, refreshKey }) {
  const { openDossier } = useDossier();

  const [sourceFilter, setSourceFilter] = useState('all');
  const [userIdInput, setUserIdInput] = useState('');
  const [appliedUserId, setAppliedUserId] = useState('');
  const [offset, setOffset] = useState(0);
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  const loadLedger = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const params = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(offset),
      });
      if (sourceFilter !== 'all') params.set('source', sourceFilter);
      if (appliedUserId.trim()) params.set('user_id', appliedUserId.trim());
      const res = await apiFetch(`/api/xp/ledger?${params.toString()}`);
      setData(res);
    } catch (err) {
      setError(err.message);
    } finally {
      setLoading(false);
    }
  }, [sourceFilter, appliedUserId, offset]);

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
    <section className="rounded-xl bg-gray-800 border border-gray-700 overflow-hidden">
      <div className="px-5 py-4 border-b border-gray-700 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <ClipboardDocumentListIcon className="h-5 w-5 text-indigo-400" />
            <div>
              <h3 className="text-base font-semibold text-white">Immutable XP Audit Ledger</h3>
              <p className="text-xs text-gray-400">
                Append-only history of every XP award, deduction, and reset ({formatNumber(total)} matching rows).
              </p>
            </div>
          </div>

          <form onSubmit={handleApplyUserFilter} className="flex items-center gap-1.5">
            <div className="relative">
              <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
              <input
                type="text"
                inputMode="numeric"
                value={userIdInput}
                onChange={(e) => setUserIdInput(e.target.value)}
                placeholder="Filter by Discord User ID"
                aria-label="Filter ledger by Discord User ID"
                className="w-52 rounded-lg bg-gray-900 border border-gray-700 pl-8 pr-3 py-1.5 text-xs text-white placeholder-gray-500"
              />
            </div>
            <button
              type="submit"
              className="px-2.5 py-1.5 rounded-lg text-xs font-medium bg-indigo-600 hover:bg-indigo-500 text-white"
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
                className="px-2 py-1.5 rounded-lg text-xs font-medium bg-gray-900 border border-gray-700 text-gray-300 hover:text-white"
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
                className={`px-3 py-1.5 rounded-lg text-xs font-medium border transition ${
                  sourceFilter === f.id
                    ? 'bg-indigo-600/25 border-indigo-500 text-indigo-200'
                    : 'bg-gray-900 border-gray-700 text-gray-300 hover:bg-gray-700'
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
                className="px-2.5 py-1.5 rounded bg-gray-900 border border-gray-700 text-white disabled:opacity-40"
              >
                Previous
              </button>
              <span className="text-gray-400">
                {total === 0
                  ? '0 entries'
                  : `${Math.min(offset + 1, total)}–${Math.min(offset + PAGE_SIZE, total)} of ${formatNumber(total)}`}
              </span>
              <button
                type="button"
                disabled={offset + PAGE_SIZE >= total || loading}
                onClick={() => setOffset((o) => o + PAGE_SIZE)}
                className="px-2.5 py-1.5 rounded bg-gray-900 border border-gray-700 text-white disabled:opacity-40"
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
          className="m-4 rounded-lg bg-red-950/60 border border-red-700 px-4 py-3 text-xs text-red-200 flex items-center justify-between gap-2"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={loadLedger}
            className="px-2.5 py-1 rounded bg-clay-fill hover:opacity-90 text-on-accent font-medium"
          >
            Retry
          </button>
        </div>
      )}

      <div className="overflow-x-auto">
        {loading && !data ? (
          <p className="p-8 text-center text-sm text-gray-400">Loading immutable XP ledger...</p>
        ) : entries.length === 0 ? (
          <p className="p-8 text-center text-sm text-gray-400">
            No XP ledger entries match the current filters yet.
          </p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
              <tr>
                <th className="py-3 px-4">When</th>
                <th className="py-3 px-4">Member</th>
                <th className="py-3 px-4">Source</th>
                <th className="py-3 px-4 text-right">Delta</th>
                <th className="py-3 px-4">Reason</th>
                <th className="py-3 px-4 hidden md:table-cell">Actor</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-700/70">
              {entries.map((row) => {
                const badge = xpSourceBadge(row.source);
                const positive = row.amount >= 0;
                return (
                  <tr key={row.id} className="hover:bg-gray-700/35">
                    <td className="py-2.5 px-4 text-xs text-gray-400 whitespace-nowrap">
                      <TimeDisplay value={row.created_at} />
                    </td>
                    <td className="py-2.5 px-4">
                      <div className="flex items-center gap-2">
                        {row.user_avatar_url && (
                          <img
                            src={row.user_avatar_url}
                            alt={row.user_name}
                            className="h-6 w-6 rounded-full border border-gray-600 shrink-0"
                          />
                        )}
                        {canModerate ? (
                          <button
                            type="button"
                            onClick={() => openDossier(row.user_id, row.user_name)}
                            className="text-xs font-medium text-indigo-300 hover:underline truncate max-w-[160px]"
                          >
                            {row.user_name}
                          </button>
                        ) : (
                          <span className="text-xs font-medium text-white truncate max-w-[160px]">
                            {row.user_name}
                          </span>
                        )}
                      </div>
                    </td>
                    <td className="py-2.5 px-4 whitespace-nowrap">
                      <span
                        className={`inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-medium border ${badge.classes}`}
                      >
                        {badge.label}
                      </span>
                    </td>
                    <td
                      className={`py-2.5 px-4 text-right font-semibold text-xs whitespace-nowrap ${
                        positive ? 'text-emerald-300' : 'text-red-300'
                      }`}
                    >
                      {positive ? `+${formatNumber(row.amount)}` : formatNumber(row.amount)} XP
                    </td>
                    <td className="py-2.5 px-4 text-xs text-gray-200 max-w-xs truncate" title={row.reason}>
                      {row.reason || '—'}
                    </td>
                    <td className="py-2.5 px-4 text-xs text-gray-400 whitespace-nowrap hidden md:table-cell">
                      {row.actor_name || (row.actor_id ? row.actor_id : 'Automatic')}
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
