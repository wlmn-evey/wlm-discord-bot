import React, { useEffect, useState, useCallback } from 'react';
import { apiFetch } from '../api';

function SamReports() {
  const [data, setData] = useState({ reports: [], avg_score: null, underutilized_count: 0, sheets_configured: false });
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [notice, setNotice] = useState(null);
  const [filter, setFilter] = useState('');

  const loadReports = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      const res = await apiFetch('/api/sam/reports');
      setData(res);
    } catch (e) {
      setError(e.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadReports();
  }, [loadReports]);

  const handleRefresh = async () => {
    try {
      setRefreshing(true);
      setError(null);
      setNotice(null);
      const res = await apiFetch('/api/sam/refresh', { method: 'POST' });
      await loadReports();
      if (res.sheets_error) {
        setNotice(`Appraised ${res.reports.length} channels (Google Sheets sync warning: ${res.sheets_error}).`);
      } else if (res.sheets_synced) {
        setNotice(`Appraised ${res.reports.length} channels and synced to Google Sheets.`);
      } else {
        setNotice(`Appraised ${res.reports.length} channels and saved to dashboard.`);
      }
    } catch (e) {
      setError(e.message);
    } finally {
      setRefreshing(false);
    }
  };

  const scoreBadge = (score) => {
    if (score >= 80) return 'bg-green-900/70 text-green-300';
    if (score >= 50) return 'bg-amber-900/70 text-amber-300';
    return 'bg-red-900/70 text-red-300';
  };

  const filtered = (data.reports || []).filter(
    (r) =>
      r.channel_name.toLowerCase().includes(filter.toLowerCase()) ||
      r.category_name.toLowerCase().includes(filter.toLowerCase())
  );

  return (
    <main className="flex-1 p-8 space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 className="text-3xl font-bold text-white">SAM Channel Health Reports</h1>
          <p className="text-sm text-gray-400 mt-1">
            Google Sheets sync:{' '}
            <span className={data.sheets_configured ? 'text-green-400' : 'text-gray-300'}>
              {data.sheets_configured ? 'Enabled' : 'Not configured (SQLite only)'}
            </span>
          </p>
        </div>

        <div className="flex items-center gap-3">
          <input
            type="text"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="Filter channels..."
            className="bg-gray-800 border border-gray-700 rounded px-3 py-2 text-sm text-white placeholder-gray-400"
          />
          <button
            onClick={handleRefresh}
            disabled={refreshing}
            className="bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 text-white text-sm font-semibold px-4 py-2 rounded"
          >
            {refreshing ? 'Running Appraisal...' : 'Run Appraisal Now'}
          </button>
        </div>
      </div>

      {notice && (
        <div className="bg-green-900/50 border border-green-600 text-green-200 px-4 py-3 rounded text-sm">
          {notice}
        </div>
      )}
      {error && (
        <div className="bg-red-900/50 border border-red-600 text-red-200 px-4 py-3 rounded text-sm">
          Error: {error}
        </div>
      )}

      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Appraised Channels</div>
          <div className="text-2xl font-bold mt-1">{data.reports?.length ?? 0}</div>
        </div>
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Average Health Score</div>
          <div className="text-2xl font-bold text-amber-300 mt-1">
            {data.avg_score !== null && data.avg_score !== undefined ? data.avg_score : '—'}
          </div>
        </div>
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Under-utilized (&lt;10 msgs / 14d)</div>
          <div className="text-2xl font-bold text-red-400 mt-1">{data.underutilized_count ?? 0}</div>
        </div>
      </div>

      <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
        {loading ? (
          <p className="text-gray-300">Loading SAM reports...</p>
        ) : filtered.length === 0 ? (
          <p className="text-gray-400 text-sm">
            No channel health reports stored yet. Click &ldquo;Run Appraisal Now&rdquo; or run{' '}
            <code>/sam-update</code> in Discord.
          </p>
        ) : (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-3 pr-4">Channel</th>
                  <th className="py-3 pr-4">Category</th>
                  <th className="py-3 pr-4">Score</th>
                  <th className="py-3 pr-4">Msgs (14d)</th>
                  <th className="py-3 pr-4">Flags (14d)</th>
                  <th className="py-3 pr-4">Topic</th>
                  <th className="py-3 pr-4">Pins</th>
                  <th className="py-3 pr-4">Naming</th>
                  <th className="py-3">Perms</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((r) => (
                  <tr key={r.channel_id} className="border-b border-gray-700/60 hover:bg-gray-700/30">
                    <td className="py-3 pr-4 font-medium">#{r.channel_name}</td>
                    <td className="py-3 pr-4 text-gray-400">{r.category_name}</td>
                    <td className="py-3 pr-4">
                      <span className={`px-2 py-0.5 rounded font-semibold text-xs ${scoreBadge(r.health_score)}`}>
                        {r.health_score}
                      </span>
                    </td>
                    <td className="py-3 pr-4">{r.message_count_14d}</td>
                    <td className="py-3 pr-4">{r.moderation_actions_14d}</td>
                    <td className="py-3 pr-4">{r.has_topic ? '✅' : '❌'}</td>
                    <td className="py-3 pr-4">{r.has_pinned_messages ? '✅' : '❌'}</td>
                    <td className="py-3 pr-4">{r.naming_convention_ok ? '✅' : '❌'}</td>
                    <td className="py-3">{r.permissions_ok ? '✅' : '❌'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </main>
  );
}

export default SamReports;
