import React, { useEffect, useState, useCallback } from 'react';
import { apiFetch } from '../api';

function Community() {
  const [stats, setStats] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  const loadStats = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/community/stats');
      setStats(data);
    } catch (e) {
      setError(e.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadStats();
  }, [loadStats]);

  if (loading) {
    return (
      <main className="flex-1 p-8">
        <p className="text-gray-300">Loading community stats...</p>
      </main>
    );
  }

  if (error) {
    return (
      <main className="flex-1 p-8">
        <p className="text-red-400">Error: {error}</p>
      </main>
    );
  }

  const eco = stats?.tomato_economy || {
    total_players: 0,
    total_coins: 0,
    total_thrown: 0,
    total_landed: 0,
    total_dodged: 0,
  };
  const accuracy =
    eco.total_thrown > 0 ? `${((eco.total_landed / eco.total_thrown) * 100).toFixed(1)}%` : '—';

  const medal = (rank) => {
    if (rank === 1) return '🥇';
    if (rank === 2) return '🥈';
    if (rank === 3) return '🥉';
    return `#${rank}`;
  };

  return (
    <main className="flex-1 p-6 md:p-8 space-y-8">
      <div className="flex items-center justify-between">
        <h1 className="text-3xl font-bold text-white">Community, Levels & Tomato Game</h1>
        <button
          onClick={loadStats}
          className="bg-gray-700 hover:bg-gray-600 text-white text-sm font-medium px-4 py-2 rounded"
        >
          Refresh
        </button>
      </div>

      <section className="grid grid-cols-2 lg:grid-cols-5 gap-4">
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Tomato Players</div>
          <div className="text-2xl font-bold text-white mt-1">{eco.total_players}</div>
        </div>
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Coins in Circulation</div>
          <div className="text-2xl font-bold text-amber-300 mt-1">{eco.total_coins}</div>
        </div>
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Tomatoes Thrown</div>
          <div className="text-2xl font-bold text-red-400 mt-1">{eco.total_thrown}</div>
        </div>
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Overall Accuracy</div>
          <div className="text-2xl font-bold text-green-400 mt-1">{accuracy}</div>
        </div>
        <div className="bg-gray-800 border border-gray-700 p-4 rounded-lg">
          <div className="text-xs text-gray-400">Total Dodged</div>
          <div className="text-2xl font-bold text-blue-400 mt-1">{eco.total_dodged}</div>
        </div>
      </section>

      <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
        <h2 className="text-xl font-semibold text-white mb-4">🏆 Server XP Leaderboard</h2>
        {stats?.xp_leaderboard?.length ? (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-3 pr-4">Rank</th>
                  <th className="py-3 pr-4">Member</th>
                  <th className="py-3 pr-4">Level</th>
                  <th className="py-3">Total XP</th>
                </tr>
              </thead>
              <tbody>
                {stats.xp_leaderboard.map((row) => (
                  <tr key={row.user_id} className="border-b border-gray-700/60">
                    <td className="py-3 pr-4 font-semibold">{medal(row.rank)}</td>
                    <td className="py-3 pr-4 flex items-center gap-3">
                      {row.avatar_url && (
                        <img
                          src={row.avatar_url}
                          alt={row.display_name}
                          className="h-8 w-8 rounded-full"
                        />
                      )}
                      <div>
                        <div className="font-medium">{row.display_name}</div>
                        <div className="text-xs text-gray-500 font-mono">{row.user_id}</div>
                      </div>
                    </td>
                    <td className="py-3 pr-4">
                      <span className="px-2.5 py-0.5 rounded-full bg-indigo-900/60 text-indigo-300 font-semibold text-xs">
                        Lvl {row.level}
                      </span>
                    </td>
                    <td className="py-3 font-mono">{row.xp.toLocaleString()} XP</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          <p className="text-gray-400 text-sm">No XP earned yet.</p>
        )}
      </section>

      <div className="grid grid-cols-1 lg:grid-cols-2 gap-6">
        <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
          <h2 className="text-lg font-semibold text-white mb-4">🍅 Top Tomato Throwers</h2>
          {stats?.top_throwers?.length ? (
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-2 pr-3">Rank</th>
                  <th className="py-2 pr-3">Player</th>
                  <th className="py-2 pr-3">Thrown</th>
                  <th className="py-2">Landed</th>
                </tr>
              </thead>
              <tbody>
                {stats.top_throwers.map((p) => (
                  <tr key={p.user_id} className="border-b border-gray-700/50">
                    <td className="py-2 pr-3 font-semibold">{medal(p.rank)}</td>
                    <td className="py-2 pr-3">{p.display_name}</td>
                    <td className="py-2 pr-3">{p.thrown}</td>
                    <td className="py-2 text-green-400">{p.landed}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <p className="text-gray-400 text-sm">No tomatoes thrown yet!</p>
          )}
        </section>

        <section className="bg-gray-800 border border-gray-700 rounded-lg shadow-lg p-6">
          <h2 className="text-lg font-semibold text-white mb-4">🏃 Top Tomato Dodgers</h2>
          {stats?.top_dodgers?.length ? (
            <table className="min-w-full text-left text-sm text-gray-200">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th className="py-2 pr-3">Rank</th>
                  <th className="py-2 pr-3">Player</th>
                  <th className="py-2 pr-3">Dodged</th>
                  <th className="py-2">Times Hit</th>
                </tr>
              </thead>
              <tbody>
                {stats.top_dodgers.map((p) => (
                  <tr key={p.user_id} className="border-b border-gray-700/50">
                    <td className="py-2 pr-3 font-semibold">{medal(p.rank)}</td>
                    <td className="py-2 pr-3">{p.display_name}</td>
                    <td className="py-2 pr-3 text-blue-400">{p.dodged}</td>
                    <td className="py-2 text-red-400">{p.times_hit}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <p className="text-gray-400 text-sm">No dodges recorded yet!</p>
          )}
        </section>
      </div>
    </main>
  );
}

export default Community;
