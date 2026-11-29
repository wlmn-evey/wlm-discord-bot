import React, { useState, useEffect, useCallback } from 'react';
import { apiFetch } from '../api';

function WelcomeWagon() {
  const [newMembers, setNewMembers] = useState([]);
  const [pendingQueue, setPendingQueue] = useState([]);
  const [botConnected, setBotConnected] = useState(true);
  const [threshold, setThreshold] = useState(50);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState(null);
  const [actionError, setActionError] = useState(null);
  const [busyId, setBusyId] = useState(null);
  const [notice, setNotice] = useState(null);
  const [selectedMember, setSelectedMember] = useState(null);

  const fetchNewMembers = useCallback(async () => {
    try {
      setLoading(true);
      setLoadError(null);
      const data = await apiFetch('/api/welcome-wagon/new-members');
      setBotConnected(data.bot_connected !== false);
      setNewMembers(data.members || []);
      setPendingQueue(data.pending_queue || []);
      setThreshold(data.graduation_threshold || 50);
    } catch (e) {
      setLoadError(e.message);
      console.error('Failed to fetch new members:', e);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    fetchNewMembers();
  }, [fetchNewMembers]);

  const handleGraduate = async (member) => {
    try {
      setBusyId(member.id);
      setNotice(null);
      setActionError(null);
      const result = await apiFetch(`/api/welcome-wagon/graduate/${member.id}`, {
        method: 'POST',
      });
      setNewMembers((prev) => prev.filter((m) => m.id !== member.id));
      setSelectedMember((prev) => (prev?.id === member.id ? null : prev));
      setNotice(
        result.status === 'graduated'
          ? `Graduated ${member.display_name} from the New In Town program.`
          : `Queued ${member.display_name} for graduation once the bot reconnects.`
      );
    } catch (e) {
      setActionError(`Failed to graduate ${member.display_name}: ${e.message}`);
    } finally {
      setBusyId(null);
    }
  };

  const formatDate = (isoString) => {
    if (!isoString) return 'N/A';
    return new Date(isoString).toLocaleDateString('en-US', {
      year: 'numeric',
      month: 'long',
      day: 'numeric',
    });
  };

  return (
    <main className="flex-1 p-8 space-y-6">
      <div className="flex items-center justify-between">
        <div>
          <h1 className="text-3xl font-bold text-white">Welcome Wagon</h1>
          <p className="text-sm text-gray-400 mt-1">
            Graduation threshold: <span className="font-semibold text-gray-200">{threshold}</span> messages
          </p>
        </div>
        <button
          onClick={fetchNewMembers}
          className="bg-gray-700 hover:bg-gray-600 text-white text-sm font-medium px-4 py-2 rounded"
        >
          Refresh
        </button>
      </div>

      {notice && (
        <div className="bg-green-900/50 border border-green-600 text-green-200 px-4 py-3 rounded">
          {notice}
        </div>
      )}
      {actionError && (
        <div className="bg-red-900/50 border border-red-600 text-red-200 px-4 py-3 rounded">
          {actionError}
        </div>
      )}

      {!loading && !loadError && !botConnected && (
        <div className="bg-yellow-900/50 border border-yellow-600 text-yellow-200 px-4 py-3 rounded text-sm">
          Bot is currently disconnected from Discord — live New In Town members cannot be listed until it reconnects.
          {pendingQueue.length > 0 && ` (${pendingQueue.length} graduation(s) queued to run automatically on reconnect.)`}
        </div>
      )}

      <div className="bg-gray-800 border border-gray-700 p-6 rounded-lg shadow-lg">
        {loading && <p className="text-white">Loading new members...</p>}
        {loadError && <p className="text-red-400">Error: {loadError}</p>}
        {!loading && !loadError && (
          <div className="overflow-x-auto">
            <table className="min-w-full text-left text-sm text-white">
              <thead className="border-b border-gray-700 text-gray-400">
                <tr>
                  <th scope="col" className="px-4 py-3">Member</th>
                  <th scope="col" className="px-4 py-3">Messages</th>
                  <th scope="col" className="px-4 py-3">Joined Server</th>
                  <th scope="col" className="px-4 py-3">Actions</th>
                </tr>
              </thead>
              <tbody>
                {newMembers.length > 0 ? (
                  newMembers.map((member) => (
                    <tr
                      key={member.id}
                      className="border-b border-gray-700/70 hover:bg-gray-700/40"
                    >
                      <td className="px-4 py-3 flex items-center gap-3">
                        <img
                          src={member.avatar_url || 'https://cdn.discordapp.com/embed/avatars/0.png'}
                          alt={`${member.display_name}'s avatar`}
                          className="h-10 w-10 rounded-full"
                        />
                        <div>
                          <div className="font-medium">{member.display_name}</div>
                          <div className="text-xs text-gray-400">@{member.name}</div>
                        </div>
                      </td>
                      <td className="px-4 py-3">
                        <span
                          className={`inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-semibold ${
                            member.ready_for_graduation
                              ? 'bg-green-900/70 text-green-300'
                              : 'bg-gray-700 text-gray-200'
                          }`}
                        >
                          {member.message_count} / {threshold}
                        </span>
                      </td>
                      <td className="px-4 py-3 text-gray-300">{formatDate(member.joined_at)}</td>
                      <td className="px-4 py-3 space-x-2">
                        <button
                          disabled={busyId === member.id}
                          onClick={() => handleGraduate(member)}
                          className="bg-green-600 hover:bg-green-500 disabled:opacity-50 text-white font-semibold py-1.5 px-3 rounded text-xs"
                        >
                          {busyId === member.id ? 'Graduating...' : 'Graduate'}
                        </button>
                        <button
                          onClick={() => setSelectedMember(member)}
                          className="bg-blue-600 hover:bg-blue-500 text-white font-semibold py-1.5 px-3 rounded text-xs"
                        >
                          View Details
                        </button>
                      </td>
                    </tr>
                  ))
                ) : (
                  <tr>
                    <td colSpan="4" className="text-center py-6 text-gray-400">
                      {botConnected
                        ? 'No members are currently in the Welcome Wagon.'
                        : 'Waiting for Discord bot connection to load New In Town members.'}
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {selectedMember && (
        <div className="bg-gray-800 border border-indigo-500/60 p-6 rounded-lg shadow-lg flex items-center justify-between">
          <div className="flex items-center gap-4">
            <img
              src={selectedMember.avatar_url || 'https://cdn.discordapp.com/embed/avatars/0.png'}
              alt={selectedMember.display_name}
              className="h-14 w-14 rounded-full"
            />
            <div>
              <h2 className="text-lg font-semibold">{selectedMember.display_name}</h2>
              <p className="text-xs text-gray-400 font-mono">ID: {selectedMember.id}</p>
              <p className="text-sm text-gray-300 mt-1">
                Username: @{selectedMember.name} · Messages: {selectedMember.message_count} · Joined:{' '}
                {formatDate(selectedMember.joined_at)}
              </p>
            </div>
          </div>
          <button
            onClick={() => setSelectedMember(null)}
            className="text-sm text-gray-400 hover:text-white px-3 py-1"
          >
            Close
          </button>
        </div>
      )}
    </main>
  );
}

export default WelcomeWagon;
