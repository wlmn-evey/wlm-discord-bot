import React from 'react';
import { ArrowUturnLeftIcon, CheckBadgeIcon } from '@heroicons/react/24/outline';
import TimeDisplay from '../TimeDisplay';

export function WaitingRoomTab({ members, canModerate, onOpenDossier, onQuickApprove, liveActionsPaused }) {
  return (
    <div className="wlm-ledger rounded-xl overflow-hidden overflow-x-auto bg-card">
      {(members || []).length === 0 ? (
        <div className="p-8 text-center text-sm text-ink-muted">
          The waiting room is empty right now.
        </div>
      ) : (
        <table className="w-full text-left text-sm max-md:block">
          <thead className="max-md:sr-only bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
            <tr>
              <th className="py-3 px-4">Member</th>
              <th className="py-3 px-4">Arrived</th>
              <th className="py-3 px-4 text-right">Action</th>
            </tr>
          </thead>
          <tbody className="max-md:block divide-y divide-line">
            {members.map((m) => (
              <tr key={m.id} className="max-md:grid max-md:py-2 max-md:[overflow-wrap:anywhere] hover:bg-hover/60 transition-colors">
                <td className="max-md:py-1 py-3 px-4">
                  <div className="flex items-center gap-2.5 min-w-0">
                    <img
                      src={m.avatar_url || undefined}
                      alt=""
                      className="h-8 w-8 rounded-full border border-line"
                    />
                    <div>
                      {canModerate ? (
                        <button
                          type="button"
                          onClick={() => onOpenDossier(m.id, m.display_name)}
                          className="font-semibold text-accent-ink hover:underline block"
                        >
                          {m.display_name}
                        </button>
                      ) : (
                        <span className="font-semibold text-ink block">{m.display_name}</span>
                      )}
                      <span className="text-xs text-ink-muted">@{m.username}</span>
                    </div>
                  </div>
                </td>
                <td className="max-md:py-1 py-3 px-4 text-xs text-ink-secondary">
                  <span className="md:hidden">Arrived </span><TimeDisplay value={m.joined_at} />
                </td>
                <td className="max-md:py-1 py-3 px-4 text-right">
                  {canModerate ? (
                    <button
                      type="button"
                      disabled={liveActionsPaused}
                      aria-label={`Quick approve ${m.display_name}`}
                      onClick={() => onQuickApprove(m)}
                      className="wlm-pressable min-h-11 disabled:opacity-50 inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
                    >
                      <CheckBadgeIcon className="h-4 w-4" aria-hidden="true" />
                      Quick Approve
                    </button>
                  ) : (
                    <span className="text-xs text-ink-muted">Awaiting moderator approval</span>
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

export function GraduationHistoryTab({
  logs,
  canModerate,
  onOpenDossier,
  onUngraduate,
  liveActionsPaused,
  newcomerRoleLabel = 'Newcomer Role',
}) {
  return (
    <div className="wlm-ledger rounded-xl overflow-hidden overflow-x-auto bg-card">
      {(logs || []).length === 0 ? (
        <div className="p-8 text-center text-sm text-ink-muted">No graduations recorded yet.</div>
      ) : (
        <table className="w-full text-left text-sm max-md:block">
          <thead className="max-md:sr-only bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
            <tr>
              <th className="py-3 px-4">Graduate</th>
              <th className="py-3 px-4">Graduated By</th>
              <th className="py-3 px-4">When</th>
              <th className="py-3 px-4 text-right">Undo</th>
            </tr>
          </thead>
          <tbody className="max-md:block divide-y divide-line">
            {logs.map((row) => (
              <tr key={row.id} className="max-md:grid max-md:py-2 max-md:[overflow-wrap:anywhere] hover:bg-hover/60 transition-colors">
                <td className="max-md:py-1 py-3 px-4 font-semibold text-ink">
                  {canModerate && row.target_user_id ? (
                    <button
                      type="button"
                      onClick={() => onOpenDossier(row.target_user_id, row.target_user_name)}
                      className="text-accent-ink hover:underline"
                    >
                      {row.target_user_name || 'Member'}
                    </button>
                  ) : (
                    row.target_user_name || 'Member'
                  )}
                </td>
                <td className="max-md:py-1 py-3 px-4 text-xs text-ink-secondary"><span className="md:hidden">Graduated by </span>{row.moderator_name}</td>
                <td className="max-md:py-1 py-3 px-4 text-xs text-ink-muted">
                  <TimeDisplay value={row.created_at} />
                </td>
                <td className="max-md:py-1 py-3 px-4 text-right">
                  {row.target_user_id && (
                    <button
                      type="button"
                      disabled={liveActionsPaused}
                      aria-label={`Return ${row.target_user_name || 'member'} to ${newcomerRoleLabel}`}
                      onClick={() => onUngraduate(row)}
                      className="wlm-pressable min-h-11 disabled:opacity-50 inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                    >
                      <ArrowUturnLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Return to {newcomerRoleLabel}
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
