import React, { useEffect, useRef, useState } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import TimeDisplay from '../TimeDisplay';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';

function SamChannelDrawer({ report, onClose }) {
  const [history, setHistory] = useState([]);
  const [loading, setLoading] = useState(false);
  const [historyError, setHistoryError] = useState(null);
  const drawerRef = useRef(null);

  useEffect(() => {
    if (!report) return undefined;
    let cancelled = false;
    setLoading(true);
    setHistoryError(null);
    apiFetch(`/api/sam/channels/${encodeURIComponent(report.channel_id)}/history?limit=15`)
      .then((res) => {
        if (!cancelled) setHistory(res.history || []);
      })
      .catch((err) => {
        if (!cancelled) {
          setHistory([]);
          setHistoryError(err.message || 'Could not load channel check history.');
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [report]);

  useFocusTrap(drawerRef, Boolean(report));
  useModalEscape(Boolean(report), onClose, false);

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
  ];

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-50 flex justify-end"
        role="dialog"
        aria-modal="true"
        aria-label={`Channel health details for #${report.channel_name}`}
      >
      <div
        className="fixed inset-0 backdrop-blur-[2px]"
        style={{ backgroundColor: 'var(--scrim)' }}
        onClick={onClose}
        aria-hidden="true"
      />
      <div
        ref={drawerRef}
        tabIndex={-1}
        className="relative z-10 w-full max-w-lg bg-card border-l border-line shadow-2xl h-full flex flex-col overflow-hidden focus:outline-none"
      >
        <div className="px-6 py-4 bg-rail border-b border-line flex items-start justify-between gap-3">
          <div className="min-w-0">
            <h3 className="font-display text-lg font-bold text-ink truncate">
              #{report.channel_name}
            </h3>
            <p className="text-xs text-ink-muted mt-0.5">
              Category: {report.category_name || 'Uncategorized'} · Score{' '}
              <strong className="font-mono tabular-nums text-ink">{report.health_score}/100</strong>
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="wlm-pressable inline-flex items-center justify-center min-h-[36px] min-w-[36px] text-ink-muted hover:text-ink p-1.5 rounded-lg hover:bg-hover shrink-0"
            aria-label="Close channel details"
          >
            <XMarkIcon className="h-5 w-5" aria-hidden="true" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-6 space-y-6">
          <div className="grid grid-cols-2 divide-x divide-line rounded-xl border border-line bg-inset/50 overflow-hidden text-xs">
            <div className="p-3.5">
              <span className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted block">
                14-Day Messages
              </span>
              <span className="font-display font-mono tabular-nums text-lg font-bold text-ink mt-0.5 block">
                {report.message_count_14d >= 100 ? '100+' : report.message_count_14d}
              </span>
            </div>
            <div className="p-3.5">
              <span className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted block">
                Last Message
              </span>
              <span className="text-sm font-semibold text-ink mt-1 block">
                <TimeDisplay value={report.last_message_at} fallback="None recently" />
              </span>
            </div>
          </div>

          <section className="space-y-2.5">
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Checklist Breakdown
            </h4>
            <div className="rounded-xl border border-line divide-y divide-line overflow-hidden bg-card">
              {rubric.map((item) => {
                const isCritical = !item.ok && item.label === 'Announcement Permissions';
                return (
                  <div
                    key={item.label}
                    className={`p-3.5 text-xs ${
                      item.ok
                        ? 'bg-card'
                        : isCritical
                          ? 'bg-clay-bg/65'
                          : 'bg-ochre-bg/65'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2 font-semibold">
                      <span className="flex items-center gap-1.5 text-ink">
                        {item.ok ? (
                          <CheckCircleIcon
                            className="h-4 w-4 text-sage-ink shrink-0"
                            aria-hidden="true"
                          />
                        ) : isCritical ? (
                          <XCircleIcon
                            className="h-4 w-4 text-clay-ink shrink-0"
                            aria-hidden="true"
                          />
                        ) : (
                          <ExclamationTriangleIcon
                            className="h-4 w-4 text-ochre-ink shrink-0"
                            aria-hidden="true"
                          />
                        )}
                        {item.label}
                      </span>
                      <span
                        className={`font-mono tabular-nums ${
                          item.ok
                            ? 'text-sage-ink'
                            : isCritical
                              ? 'text-clay-ink'
                              : 'text-ochre-ink'
                        }`}
                      >
                        {item.ok ? 'Passed' : item.penalty}
                      </span>
                    </div>
                    {!item.ok && (
                      <p className="text-ink-secondary mt-1.5 leading-relaxed">{item.tip}</p>
                    )}
                  </div>
                );
              })}
            </div>
          </section>

          <section className="space-y-2.5">
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Recent Score History
            </h4>
            {loading ? (
              <p className="text-xs text-ink-muted">Loading history...</p>
            ) : historyError ? (
              <p className="text-xs text-clay-ink rounded-xl bg-clay-bg border border-clay-border px-3 py-2">
                Couldn&apos;t load earlier checks: {historyError}
              </p>
            ) : history.length === 0 ? (
              <p className="text-xs text-ink-muted">No earlier checks recorded for this channel yet.</p>
            ) : (
              <div className="rounded-xl border border-line divide-y divide-line bg-card overflow-hidden">
                {history.map((pt, idx) => {
                  const prev = history[idx + 1];
                  const delta = prev ? pt.health_score - prev.health_score : null;
                  return (
                    <div
                      key={pt.id}
                      className="flex items-center justify-between px-3.5 py-2.5 text-xs hover:bg-hover/50 transition-colors"
                    >
                      <TimeDisplay value={pt.recorded_at} mode="local" className="text-ink-secondary" />
                      <div className="flex items-center gap-2 font-mono tabular-nums">
                        <span className="text-ink-muted">
                          {pt.message_count_14d >= 100 ? '100+' : pt.message_count_14d} msgs
                        </span>
                        <span className="font-semibold text-ink">{pt.health_score}/100</span>
                        {delta !== null && delta !== 0 && (
                          <span className={delta > 0 ? 'text-sage-ink font-semibold' : 'text-clay-ink font-semibold'}>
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
    </ModalPortal>
  );
}

export default SamChannelDrawer;
