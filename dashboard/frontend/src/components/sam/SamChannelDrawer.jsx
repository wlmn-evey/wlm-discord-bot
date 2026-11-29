import React, { useEffect, useState } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import TimeDisplay from '../TimeDisplay';

function SamChannelDrawer({ report, onClose }) {
  const [history, setHistory] = useState([]);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    if (!report) return undefined;
    let cancelled = false;
    setLoading(true);
    apiFetch(`/api/sam/channels/${encodeURIComponent(report.channel_id)}/history?limit=15`)
      .then((res) => {
        if (!cancelled) setHistory(res.history || []);
      })
      .catch(() => {
        if (!cancelled) setHistory([]);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [report]);

  useEffect(() => {
    if (!report) return undefined;
    const onKey = (e) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [report, onClose]);

  if (!report) return null;

  const rubric = [
    {
      ok: report.has_topic,
      label: 'Channel Topic',
      penalty: '-10 pts',
      tip: 'Add a short description in Discord channel settings so members know what belongs here.',
    },
    {
      ok: report.has_pinned_messages,
      label: 'Pinned Messages',
      penalty: '-5 pts',
      tip: 'Pin a quick welcome note or guidelines message to orient visitors.',
    },
    {
      ok: report.naming_convention_ok,
      label: 'Naming Style',
      penalty: '-5 pts',
      tip: 'Keep channel names lowercase with hyphens (like #book-club).',
    },
    {
      ok: report.permissions_ok,
      label: 'Announcement Permissions',
      penalty: '-20 pts',
      tip: 'Lock Send Messages for @everyone on announcement channels so updates stay clean.',
    },
    {
      ok: !report.is_underutilized,
      label: 'Recent Activity (14 days)',
      penalty: '-15 pts',
      tip: 'Fewer than 10 human messages in the last 14 days. Consider archiving or excluding if seasonal.',
    },
    {
      ok: report.moderation_actions_14d === 0,
      label: 'Recent Moderation History',
      penalty: `-${report.moderation_actions_14d * 10} pts`,
      tip: `${report.moderation_actions_14d} logged moderation ${
        report.moderation_actions_14d === 1 ? 'action' : 'actions'
      } in this channel over the past 14 days.`,
    },
  ];

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end"
      role="dialog"
      aria-modal="true"
      aria-label={`Channel health details for #${report.channel_name}`}
    >
      <div className="fixed inset-0 bg-black/60 backdrop-blur-xs" onClick={onClose} aria-hidden="true" />
      <div className="relative z-10 w-full max-w-lg bg-gray-800 border-l border-gray-700 shadow-2xl h-full flex flex-col overflow-hidden">
        <div className="px-6 py-4 bg-gray-900 border-b border-gray-700 flex items-start justify-between gap-3">
          <div>
            <h3 className="text-lg font-bold text-white">#{report.channel_name}</h3>
            <p className="text-xs text-gray-400 mt-0.5">
              Category: {report.category_name || 'Uncategorized'} · Score{' '}
              <strong className="text-white">{report.health_score}/100</strong>
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="text-gray-400 hover:text-white p-1 rounded"
            aria-label="Close channel details"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-6 space-y-6">
          <div className="grid grid-cols-2 gap-3 text-xs">
            <div className="rounded-lg bg-gray-900 border border-gray-700 p-3">
              <span className="text-gray-400 block">14-Day Messages</span>
              <span className="text-lg font-bold text-white">
                {report.message_count_14d >= 100 ? '100+' : report.message_count_14d}
              </span>
            </div>
            <div className="rounded-lg bg-gray-900 border border-gray-700 p-3">
              <span className="text-gray-400 block">Last Message</span>
              <span className="text-sm font-semibold text-white">
                <TimeDisplay value={report.last_message_at} fallback="None recently" />
              </span>
            </div>
          </div>

          <section className="space-y-2.5">
            <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-400">
              Checklist Breakdown
            </h4>
            {rubric.map((item) => (
              <div
                key={item.label}
                className={`rounded-lg border p-3 text-xs ${
                  item.ok
                    ? 'bg-emerald-950/25 border-emerald-800/50 text-emerald-100'
                    : 'bg-amber-950/35 border-amber-700/60 text-amber-100'
                }`}
              >
                <div className="flex items-center justify-between gap-2 font-semibold">
                  <span className="flex items-center gap-1.5">
                    {item.ok ? (
                      <CheckCircleIcon className="h-4 w-4 text-emerald-400 shrink-0" />
                    ) : item.label === 'Announcement Permissions' ? (
                      <XCircleIcon className="h-4 w-4 text-red-400 shrink-0" />
                    ) : (
                      <ExclamationTriangleIcon className="h-4 w-4 text-amber-400 shrink-0" />
                    )}
                    {item.label}
                  </span>
                  <span>{item.ok ? 'Passed' : item.penalty}</span>
                </div>
                {!item.ok && <p className="text-gray-300 mt-1 leading-relaxed">{item.tip}</p>}
              </div>
            ))}
          </section>

          <section className="space-y-2">
            <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-400">
              Recent Score History
            </h4>
            {loading ? (
              <p className="text-xs text-gray-400">Loading history...</p>
            ) : history.length === 0 ? (
              <p className="text-xs text-gray-500">No earlier checks recorded for this channel yet.</p>
            ) : (
              <div className="space-y-1.5">
                {history.map((pt, idx) => {
                  const prev = history[idx + 1];
                  const delta = prev ? pt.health_score - prev.health_score : null;
                  return (
                    <div
                      key={pt.id}
                      className="flex items-center justify-between rounded-lg bg-gray-900/75 border border-gray-700/70 px-3 py-2 text-xs"
                    >
                      <TimeDisplay value={pt.recorded_at} mode="local" className="text-gray-300" />
                      <div className="flex items-center gap-2">
                        <span className="text-gray-400">
                          {pt.message_count_14d >= 100 ? '100+' : pt.message_count_14d} msgs
                        </span>
                        <span className="font-bold text-white">{pt.health_score}/100</span>
                        {delta !== null && delta !== 0 && (
                          <span className={delta > 0 ? 'text-emerald-400' : 'text-red-400'}>
                            ({delta > 0 ? `+${delta}` : delta})
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}

export default SamChannelDrawer;
