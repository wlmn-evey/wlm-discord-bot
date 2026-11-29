import React from 'react';
import { ArrowUturnLeftIcon, CheckBadgeIcon } from '@heroicons/react/24/outline';
import TimeDisplay from '../TimeDisplay';

export function WaitingRoomTab({ members, canModerate, onOpenDossier, onQuickApprove }) {
  return (
    <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
      {(members || []).length === 0 ? (
        <div className="p-8 text-center text-sm text-gray-400">
          The waiting room is empty right now. Everyone has been approved!
        </div>
      ) : (
        <table className="w-full text-left text-sm">
          <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
            <tr>
              <th className="py-3 px-4">Member</th>
              <th className="py-3 px-4">Arrived</th>
              <th className="py-3 px-4 text-right">Action</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-700/70">
            {members.map((m) => (
              <tr key={m.id} className="hover:bg-gray-700/40">
                <td className="py-3 px-4">
                  <div className="flex items-center gap-2.5">
                    <img
                      src={m.avatar_url}
                      alt={m.display_name}
                      className="h-8 w-8 rounded-full border border-gray-600"
                    />
                    <div>
                      {canModerate ? (
                        <button
                          type="button"
                          onClick={() => onOpenDossier(m.id, m.display_name)}
                          className="font-medium text-indigo-300 hover:underline block"
                        >
                          {m.display_name}
                        </button>
                      ) : (
                        <span className="font-medium text-white block">{m.display_name}</span>
                      )}
                      <span className="text-xs text-gray-500">@{m.username}</span>
                    </div>
                  </div>
                </td>
                <td className="py-3 px-4 text-xs text-gray-300">
                  <TimeDisplay value={m.joined_at} />
                </td>
                <td className="py-3 px-4 text-right">
                  {canModerate ? (
                    <button
                      type="button"
                      onClick={() => onQuickApprove(m)}
                      className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white"
                    >
                      <CheckBadgeIcon className="h-4 w-4" />
                      Quick Approve
                    </button>
                  ) : (
                    <span className="text-xs text-gray-500">Waiting for pronouns</span>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

export function GraduationHistoryTab({ logs, canModerate, onOpenDossier, onUngraduate }) {
  return (
    <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-x-auto">
      {(logs || []).length === 0 ? (
        <div className="p-8 text-center text-sm text-gray-400">No graduations recorded yet.</div>
      ) : (
        <table className="w-full text-left text-sm">
          <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
            <tr>
              <th className="py-3 px-4">Graduate</th>
              <th className="py-3 px-4">Graduated By</th>
              <th className="py-3 px-4">When</th>
              <th className="py-3 px-4 text-right">Undo</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-gray-700/70">
            {logs.map((row) => (
              <tr key={row.id} className="hover:bg-gray-700/40">
                <td className="py-3 px-4 font-medium text-white">
                  {canModerate && row.target_user_id ? (
                    <button
                      type="button"
                      onClick={() => onOpenDossier(row.target_user_id, row.target_user_name)}
                      className="text-indigo-300 hover:underline"
                    >
                      {row.target_user_name || 'Member'}
                    </button>
                  ) : (
                    row.target_user_name || 'Member'
                  )}
                </td>
                <td className="py-3 px-4 text-xs text-gray-300">{row.moderator_name}</td>
                <td className="py-3 px-4 text-xs text-gray-400">
                  <TimeDisplay value={row.created_at} />
                </td>
                <td className="py-3 px-4 text-right">
                  {row.target_user_id && (
                    <button
                      type="button"
                      onClick={() => onUngraduate(row)}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200"
                    >
                      <ArrowUturnLeftIcon className="h-3.5 w-3.5" />
                      Return to New In Town
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
