import React, { useEffect, useState } from 'react';
import { apiFetch } from '../api';

function Dashboard() {
  const [overview, setOverview] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  useEffect(() => {
    let active = true;
    const load = async () => {
      try {
        setLoading(true);
        const data = await apiFetch('/api/overview');
        if (active) setOverview(data);
      } catch (e) {
        if (active) setError(e.message);
      } finally {
        if (active) setLoading(false);
      }
    };
    load();
    return () => {
      active = false;
    };
  }, []);

  if (loading) {
    return (
      <main className="flex-1 p-8">
        <p className="text-gray-300">Loading server overview...</p>
      </main>
    );
  }

  if (error) {
    return (
      <main className="flex-1 p-8">
        <p className="text-red-400">Failed to load overview: {error}</p>
      </main>
    );
  }

  return (
    <main className="flex-1 p-8 space-y-8">
      <div className="flex items-baseline justify-between">
        <h1 className="text-3xl font-bold text-white">
          {overview?.guild_name ? `${overview.guild_name} Overview` : 'Dashboard Overview'}
        </h1>
      </div>

      <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-4 gap-6">
        <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
          <h2 className="text-sm font-medium text-gray-400">Total Members</h2>
          <p className="text-4xl font-bold text-green-400 mt-2">{overview?.total_members ?? 0}</p>
          <p className="text-xs text-gray-400 mt-1">{overview?.online_members ?? 0} currently online</p>
        </div>

        <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
          <h2 className="text-sm font-medium text-gray-400">New In Town</h2>
          <p className="text-4xl font-bold text-blue-400 mt-2">{overview?.new_in_town_count ?? 0}</p>
          <p className="text-xs text-gray-400 mt-1">Awaiting Welcome Wagon graduation</p>
        </div>

        <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
          <h2 className="text-sm font-medium text-gray-400">Open Channel Flags</h2>
          <p className="text-4xl font-bold text-red-400 mt-2">{overview?.open_flags_count ?? 0}</p>
          <p className="text-xs text-gray-400 mt-1">Logged via /yellow and /red</p>
        </div>

        <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
          <h2 className="text-sm font-medium text-gray-400">Avg SAM Health Score</h2>
          <p className="text-4xl font-bold text-amber-300 mt-2">
            {overview?.avg_sam_health_score !== null && overview?.avg_sam_health_score !== undefined
              ? `${overview.avg_sam_health_score}`
              : '—'}
          </p>
          <p className="text-xs text-gray-400 mt-1">
            Across {overview?.sam_channels_count ?? 0} appraised channels
          </p>
        </div>
      </div>

      <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
        <h2 className="text-xl font-semibold text-white mb-4">Recent Moderation Flags</h2>
        {overview?.recent_flags?.length ? (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-3 pr-4">Severity</th>
                  <th className="py-3 pr-4">Channel ID</th>
                  <th className="py-3 pr-4">Reason</th>
                  <th className="py-3">Logged At (UTC)</th>
                </tr>
              </thead>
              <tbody>
                {overview.recent_flags.map((flag) => (
                  <tr key={flag.id} className="border-b border-gray-700/60">
                    <td className="py-3 pr-4">
                      <span
                        className={`px-2 py-0.5 rounded text-xs font-semibold uppercase ${
                          flag.warning_type === 'red'
                            ? 'bg-red-900/70 text-red-200'
                            : 'bg-yellow-900/70 text-yellow-200'
                        }`}
                      >
                        {flag.warning_type}
                      </span>
                    </td>
                    <td className="py-3 pr-4 font-mono text-xs text-gray-300">
                      {flag.channel_id ?? 'N/A'}
                    </td>
                    <td className="py-3 pr-4">{flag.reason}</td>
                    <td className="py-3 text-xs text-gray-400">{flag.created_at}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="text-gray-400 text-sm">No moderation flags have been recorded yet.</p>
        )}
      </section>
    </main>
  );
}

export default Dashboard;
