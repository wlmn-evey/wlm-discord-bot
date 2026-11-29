import React, { useEffect, useState, useCallback } from 'react';
import { Link } from 'react-router-dom';
import { apiFetch } from '../api';

function Dashboard({ user }) {
  const [overview, setOverview] = useState(null);
  const [loading, setLoading] = useState(true);
  const [busyFlagId, setBusyFlagId] = useState(null);
  const [error, setError] = useState(null);
  const [actionError, setActionError] = useState(null);

  const canModerate = !user?.capabilities || user.capabilities.is_admin || user.capabilities.is_moderator;
  const canManageWelcomeWagon =
    !user?.capabilities || user.capabilities.is_admin || user.capabilities.is_welcome_wagon;

  const load = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/overview');
      setOverview(data);
    } catch (e) {
      setError(e.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const handleResolveFlag = async (flagId) => {
    try {
      setBusyFlagId(flagId);
      setActionError(null);
      await apiFetch(`/api/flags/${flagId}/resolve`, { method: 'POST' });
      await load();
    } catch (e) {
      setActionError(e.message);
      if (e.status === 409) {
        await load();
      }
    } finally {
      setBusyFlagId(null);
    }
  };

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
    <main className="flex-1 p-6 md:p-8 space-y-8">
      <div className="flex items-baseline justify-between">
        <h1 className="text-3xl font-bold text-white">
          {overview?.guild_name ? `${overview.guild_name} Overview` : 'Dashboard Overview'}
        </h1>
        <button
          onClick={load}
          className="bg-gray-700 hover:bg-gray-600 text-white text-sm font-medium px-4 py-2 rounded"
        >
          Refresh
        </button>
      </div>

      {overview?.bot_error && (
        <div className="bg-yellow-900/50 border border-yellow-600 text-yellow-200 px-4 py-3 rounded text-sm">
          Bot connection notice: {overview.bot_error}
        </div>
      )}
      {actionError && (
        <div className="bg-red-900/50 border border-red-600 text-red-200 px-4 py-3 rounded text-sm">
          Action failed: {actionError}
        </div>
      )}

      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-6">
        <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
          <h2 className="text-sm font-medium text-gray-400">Total Members</h2>
          <p className="text-4xl font-bold text-green-400 mt-2">{overview?.total_members ?? 0}</p>
          <p className="text-xs text-gray-400 mt-1">{overview?.online_members ?? 0} currently online</p>
        </div>

        {canManageWelcomeWagon ? (
          <Link
            to="/welcome-wagon"
            className="bg-gray-800 border border-gray-700 hover:border-blue-500/60 p-6 rounded-lg shadow-lg transition"
          >
            <h2 className="text-sm font-medium text-gray-400">New In Town</h2>
            <p className="text-4xl font-bold text-blue-400 mt-2">{overview?.new_in_town_count ?? 0}</p>
            <p className="text-xs text-gray-400 mt-1">Manage in Welcome Wagon →</p>
          </Link>
        ) : (
          <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
            <h2 className="text-sm font-medium text-gray-400">New In Town</h2>
            <p className="text-4xl font-bold text-blue-400 mt-2">{overview?.new_in_town_count ?? 0}</p>
            <p className="text-xs text-gray-400 mt-1">Welcome Wagon access required</p>
          </div>
        )}

        {canModerate ? (
          <Link
            to="/moderation"
            className="bg-gray-800 border border-gray-700 hover:border-red-500/60 p-6 rounded-lg shadow-lg transition"
          >
            <h2 className="text-sm font-medium text-gray-400">Open Flags & Warnings</h2>
            <p className="text-4xl font-bold text-red-400 mt-2">{overview?.open_flags_count ?? 0}</p>
            <p className="text-xs text-gray-400 mt-1">Triage in Moderation →</p>
          </Link>
        ) : (
          <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
            <h2 className="text-sm font-medium text-gray-400">Open Flags & Warnings</h2>
            <p className="text-4xl font-bold text-red-400 mt-2">{overview?.open_flags_count ?? 0}</p>
            <p className="text-xs text-gray-400 mt-1">Moderator access required</p>
          </div>
        )}

        <Link
          to="/sam-reports"
          className="bg-gray-800 border border-gray-700 hover:border-amber-400/60 p-6 rounded-lg shadow-lg transition"
        >
          <h2 className="text-sm font-medium text-gray-400">Avg SAM Health Score</h2>
          <p className="text-4xl font-bold text-amber-300 mt-2">
            {overview?.avg_sam_health_score !== null && overview?.avg_sam_health_score !== undefined
              ? `${overview.avg_sam_health_score}`
              : '—'}
          </p>
          <p className="text-xs text-gray-400 mt-1">
            Across {overview?.sam_channels_count ?? 0} channels →
          </p>
        </Link>
      </div>

      <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
        <div className="flex items-center justify-between mb-4">
          <h2 className="text-xl font-semibold text-white">Recent Moderation Flags</h2>
          {canModerate && (
            <Link to="/moderation" className="text-sm text-indigo-400 hover:text-indigo-300">
              View all →
            </Link>
          )}
        </div>
        {overview?.recent_flags?.length ? (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-3 pr-4">Severity</th>
                  <th className="py-3 pr-4">Target</th>
                  <th className="py-3 pr-4">Reason</th>
                  <th className="py-3 pr-4">Status</th>
                  <th className="py-3 pr-4">Logged At (UTC)</th>
                  <th className="py-3">Action</th>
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
                    <td className="py-3 pr-4 text-xs text-gray-300">
                      {flag.user_id
                        ? `${flag.user_name || `User ${flag.user_id}`}${flag.channel_name ? ` (${flag.channel_name})` : ''}`
                        : flag.channel_id
                        ? flag.channel_name || `Channel ${flag.channel_id}`
                        : 'Server'}
                    </td>
                    <td className="py-3 pr-4">{flag.reason}</td>
                    <td className="py-3 pr-4 text-xs">
                      {flag.is_active ? (
                        <span className="text-red-300">Active</span>
                      ) : (
                        <span className="text-green-400">Resolved</span>
                      )}
                    </td>
                    <td className="py-3 pr-4 text-xs text-gray-400">{flag.created_at}</td>
                    <td className="py-3">
                      {flag.is_active && (
                        <button
                          disabled={busyFlagId === flag.id}
                          onClick={() => handleResolveFlag(flag.id)}
                          className="bg-green-600 hover:bg-green-500 disabled:opacity-50 text-white text-xs font-semibold px-2.5 py-1 rounded"
                        >
                          {busyFlagId === flag.id ? '...' : 'Resolve'}
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="text-gray-400 text-sm">
            {canModerate
              ? 'No moderation flags have been recorded yet.'
              : 'Detailed flag entries are visible to Moderators and Administrators.'}
          </p>
        )}
      </section>
    </main>
  );
}

export default Dashboard;
