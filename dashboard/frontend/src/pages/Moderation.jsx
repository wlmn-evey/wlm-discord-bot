import React, { useEffect, useState, useCallback } from 'react';
import { apiFetch } from '../api';

function Moderation() {
  const [flagsData, setFlagsData] = useState({ active_count: 0, warnings: [] });
  const [logs, setLogs] = useState([]);
  const [activeOnly, setActiveOnly] = useState(true);
  const [loading, setLoading] = useState(true);
  const [busyId, setBusyId] = useState(null);
  const [error, setError] = useState(null);

  const loadData = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      const [flagsRes, logsRes] = await Promise.all([
        apiFetch(`/api/flags?active_only=${activeOnly ? 'true' : 'false'}`),
        apiFetch('/api/moderation/logs'),
      ]);
      setFlagsData(flagsRes);
      setLogs(logsRes.logs || []);
    } catch (e) {
      setError(e.message);
    } finally {
      setLoading(false);
    }
  }, [activeOnly]);

  useEffect(() => {
    loadData();
  }, [loadData]);

  const toggleFlag = async (flag) => {
    try {
      setBusyId(flag.id);
      const endpoint = flag.is_active
        ? `/api/flags/${flag.id}/resolve`
        : `/api/flags/${flag.id}/reopen`;
      await apiFetch(endpoint, { method: 'POST' });
      await loadData();
    } catch (e) {
      setError(e.message);
      if (e.status === 409) {
        await loadData();
      }
    } finally {
      setBusyId(null);
    }
  };

  return (
    <main className="flex-1 p-6 md:p-8 space-y-8">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-3xl font-bold text-white">Flags & Moderation</h1>
          <p className="text-sm text-gray-400 mt-1">
            Currently active flags & warnings:{' '}
            <span className="font-semibold text-red-400">{flagsData.active_count}</span>
          </p>
        </div>
        <div className="flex items-center gap-3">
          <label className="inline-flex items-center gap-2 text-sm text-gray-300 cursor-pointer">
            <input
              type="checkbox"
              checked={activeOnly}
              onChange={(e) => setActiveOnly(e.target.checked)}
              className="rounded border-gray-600 bg-gray-800 text-indigo-500"
            />
            Active only
          </label>
          <button
            onClick={loadData}
            className="bg-gray-700 hover:bg-gray-600 text-white text-sm font-medium px-4 py-2 rounded"
          >
            Refresh
          </button>
        </div>
      </div>

      {error && (
        <div className="bg-red-900/50 border border-red-600 text-red-200 px-4 py-3 rounded text-sm">
          Error: {error}
        </div>
      )}

      <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
        <h2 className="text-lg font-semibold text-white mb-4">Channel Flags & User Warnings</h2>
        {loading ? (
          <p className="text-gray-300">Loading flags...</p>
        ) : flagsData.warnings.length === 0 ? (
          <p className="text-gray-400 text-sm">
            {activeOnly ? 'No active flags or warnings—everything looks calm!' : 'No flags recorded yet.'}
          </p>
        ) : (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-3 pr-4">ID</th>
                  <th className="py-3 pr-4">Severity</th>
                  <th className="py-3 pr-4">Target</th>
                  <th className="py-3 pr-4">Reason</th>
                  <th className="py-3 pr-4">Status</th>
                  <th className="py-3 pr-4">Logged (UTC)</th>
                  <th className="py-3">Action</th>
                </tr>
              </thead>
              <tbody>
                {flagsData.warnings.map((w) => (
                  <tr key={w.id} className="border-b border-gray-700/60 hover:bg-gray-700/30">
                    <td className="py-3 pr-4 font-mono text-xs text-gray-400">#{w.id}</td>
                    <td className="py-3 pr-4">
                      <span
                        className={`px-2 py-0.5 rounded text-xs font-semibold uppercase ${
                          w.warning_type === 'red'
                            ? 'bg-red-900/70 text-red-200'
                            : 'bg-yellow-900/70 text-yellow-200'
                        }`}
                      >
                        {w.warning_type}
                      </span>
                    </td>
                    <td className="py-3 pr-4 text-xs text-gray-300">
                      {w.user_id
                        ? `${w.user_name || `User ${w.user_id}`}${w.channel_name ? ` (${w.channel_name})` : ''}`
                        : w.channel_id
                        ? w.channel_name || `Channel ${w.channel_id}`
                        : 'Server'}
                    </td>
                    <td className="py-3 pr-4 max-w-md">{w.reason}</td>
                    <td className="py-3 pr-4">
                      <span
                        className={`px-2 py-0.5 rounded text-xs font-medium ${
                          w.is_active
                            ? 'bg-red-900/40 text-red-300 border border-red-700/60'
                            : 'bg-green-900/40 text-green-300 border border-green-700/60'
                        }`}
                      >
                        {w.is_active ? 'Active' : 'Resolved'}
                      </span>
                    </td>
                    <td className="py-3 pr-4 text-xs text-gray-400">{w.created_at}</td>
                    <td className="py-3">
                      <button
                        disabled={busyId === w.id}
                        onClick={() => toggleFlag(w)}
                        className={`px-3 py-1 rounded text-xs font-semibold disabled:opacity-50 ${
                          w.is_active
                            ? 'bg-green-600 hover:bg-green-500 text-white'
                            : 'bg-gray-600 hover:bg-gray-500 text-gray-100'
                        }`}
                      >
                        {busyId === w.id
                          ? 'Saving...'
                          : w.is_active
                          ? 'Resolve'
                          : 'Reopen'}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
        <h2 className="text-lg font-semibold text-white mb-4">Moderation Audit Log</h2>
        {logs.length === 0 ? (
          <p className="text-gray-400 text-sm">No moderation actions recorded yet.</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-3 pr-4">Action</th>
                  <th className="py-3 pr-4">Target / Channel</th>
                  <th className="py-3 pr-4">Moderator</th>
                  <th className="py-3 pr-4">Reason</th>
                  <th className="py-3">Timestamp (UTC)</th>
                </tr>
              </thead>
              <tbody>
                {logs.map((entry) => (
                  <tr key={entry.id} className="border-b border-gray-700/60">
                    <td className="py-3 pr-4">
                      <span className="px-2 py-0.5 rounded bg-gray-700 text-indigo-300 font-mono text-xs">
                        {entry.action}
                      </span>
                    </td>
                    <td className="py-3 pr-4 text-xs text-gray-300">
                      {entry.target_user_id
                        ? `${entry.target_user_name || `User ${entry.target_user_id}`}${entry.channel_name ? ` (${entry.channel_name})` : ''}`
                        : entry.channel_id
                        ? entry.channel_name || `Channel ${entry.channel_id}`
                        : '—'}
                    </td>
                    <td className="py-3 pr-4 text-xs text-gray-300">
                      {entry.moderator_name || entry.moderator_id}
                    </td>
                    <td className="py-3 pr-4">{entry.reason || '—'}</td>
                    <td className="py-3 text-xs text-gray-400">{entry.created_at}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </main>
  );
}

export default Moderation;
