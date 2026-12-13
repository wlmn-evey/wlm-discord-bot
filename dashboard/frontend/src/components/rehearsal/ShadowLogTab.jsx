import React, { useCallback, useEffect, useState } from 'react';
import {
  ArrowPathIcon,
  BoltIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  MagnifyingGlassIcon,
  ShieldCheckIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { clearRehearsalEvents, getRehearsalEvents, isAbortError } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { formatNumber } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';
import {
  SHADOW_EVENT_FILTERS,
  SHADOW_SEVERITIES,
  emitRehearsalUpdated,
  formatObservationDuration,
  getSeverityMeta,
  humanizeShadowEventType,
} from './rehearsalUtils';

const PAGE_SIZE = 20;

function formatPlannedAction(act) {
  if (typeof act === 'string') return act;
  if (act && typeof act === 'object') {
    if (typeof act.note === 'string' && act.note.trim()) return act.note;
    if (typeof act.detail === 'string' && act.detail.trim()) return act.detail;
    if (typeof act.summary === 'string' && act.summary.trim()) return act.summary;
    try {
      return JSON.stringify(act);
    } catch {
      return String(act);
    }
  }
  return String(act);
}

export default function ShadowLogTab({
  guildId,
  isSandbox = false,
  rehearsalStatus = null,
  onRefreshStatus,
}) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const eventsGuard = useAbortableRequest();

  const [filterId, setFilterId] = useState('all');
  const [severity, setSeverity] = useState('');
  const [searchInput, setSearchInput] = useState('');
  const [debouncedQuery, setDebouncedQuery] = useState('');
  const [offset, setOffset] = useState(0);

  const [events, setEvents] = useState([]);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [clearConfirmOpen, setClearConfirmOpen] = useState(false);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setDebouncedQuery(searchInput.trim());
      setOffset(0);
    }, 200);
    return () => window.clearTimeout(timer);
  }, [searchInput]);

  const activeFilter = SHADOW_EVENT_FILTERS.find((f) => f.id === filterId) || SHADOW_EVENT_FILTERS[0];

  const fetchEvents = useCallback(async () => {
    if (!guildId) return;
    const { signal, isCurrent } = eventsGuard.begin();
    try {
      setLoading(true);
      setError(null);
      const data = await getRehearsalEvents(
        {
          event_type: activeFilter.eventType,
          severity,
          q: debouncedQuery,
          limit: PAGE_SIZE,
          offset,
        },
        guildId,
        { signal }
      );
      if (!isCurrent()) return;
      setEvents(Array.isArray(data?.events) ? data.events : []);
      setTotal(Number(data?.total ?? 0));
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setError(err?.message || 'Could not load the Quiet Observation Shadow Log.');
    } finally {
      if (isCurrent()) {
        setLoading(false);
      }
    }
  }, [guildId, eventsGuard, activeFilter.eventType, severity, debouncedQuery, offset]);

  useEffect(() => {
    fetchEvents();
  }, [fetchEvents]);

  const handleSimulateTraffic = async () => {
    const { simulateSandboxTrafficBurst } = await import('../../sandbox/sandboxEngine');
    const burst = simulateSandboxTrafficBurst();
    setOffset(0);
    await Promise.all([fetchEvents(), onRefreshStatus?.()]);
    emitRehearsalUpdated();
    toast.success(`Added ${burst.length} simulated live traffic events to the Shadow Log.`);
  };

  const handleClearLog = async () => {
    try {
      setClearing(true);
      const res = await clearRehearsalEvents(guildId);
      setClearConfirmOpen(false);
      setOffset(0);
      await Promise.all([fetchEvents(), onRefreshStatus?.()]);
      emitRehearsalUpdated();
      const deleted = Number(res?.deleted ?? 0);
      toast.info(`Cleared ${formatNumber(deleted)} shadow ${deleted === 1 ? 'event' : 'events'}.`);
    } catch (err) {
      toast.error(err?.message || 'Could not clear the Shadow Log right now.');
    } finally {
      setClearing(false);
    }
  };

  const summary = rehearsalStatus?.shadow_summary || {};
  const circuitCount = Number(summary?.by_severity?.circuit_breaker ?? 0);
  const observationText = rehearsalStatus?.rehearsal_mode
    ? formatObservationDuration(rehearsalStatus?.observation_duration_seconds)
    : 'Paused';

  const rangeStart = total === 0 ? 0 : offset + 1;
  const rangeEnd = Math.min(total, offset + events.length);
  const hasPrev = offset > 0;
  const hasNext = offset + PAGE_SIZE < total;

  return (
    <div className="space-y-5">
      {/* Observation Summary Strip */}
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4 flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0">
            <h2 className="font-display text-base font-bold text-ink">
              Quiet Observation Shadow Log
            </h2>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Records what automated handlers would have done during live traffic while Rehearsal
              Mode kept Discord completely untouched.
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2 shrink-0">
            {isSandbox && (
              <button
                type="button"
                onClick={handleSimulateTraffic}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
              >
                <BoltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Simulate Live Traffic</span>
              </button>
            )}
            <button
              type="button"
              disabled={loading}
              onClick={() => {
                fetchEvents();
                onRefreshStatus?.();
              }}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
            >
              <ArrowPathIcon
                className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
              <span>Refresh</span>
            </button>
            <button
              type="button"
              disabled={Number(summary.total_events ?? total) === 0}
              onClick={() => setClearConfirmOpen(true)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border disabled:opacity-45"
            >
              <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Clear Log</span>
            </button>
          </div>
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25 text-xs">
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Observation Elapsed
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {observationText}
            </span>
          </div>
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Total Events
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {formatNumber(summary.total_events ?? total)}
            </span>
          </div>
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Last 24h / 72h
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {formatNumber(summary.last_24h ?? 0)} / {formatNumber(summary.last_72h ?? 0)}
            </span>
          </div>
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Circuit Breakers
            </span>
            <span
              className={`font-mono text-lg font-bold tabular-nums ${
                circuitCount > 0 ? 'text-clay-ink' : 'text-sage-ink'
              }`}
            >
              {formatNumber(circuitCount)}
            </span>
          </div>
        </div>
      </div>

      {/* Filters & Search Bar */}
      <div className="wlm-ledger rounded-xl bg-card p-4 space-y-3">
        <div
          role="group"
          aria-label="Filter shadow events by category"
          className="flex flex-wrap items-center gap-1.5"
        >
          {SHADOW_EVENT_FILTERS.map((f) => {
            const active = filterId === f.id;
            return (
              <button
                key={f.id}
                type="button"
                aria-pressed={active}
                onClick={() => {
                  setFilterId(f.id);
                  setOffset(0);
                }}
                className={`wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                  active
                    ? 'bg-accent-soft text-accent-ink border-accent-border'
                    : 'bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border-line'
                }`}
              >
                {f.label}
              </button>
            );
          })}
        </div>

        <div className="flex flex-col sm:flex-row items-stretch sm:items-center gap-2.5">
          <div className="relative flex-1 min-w-0">
            <MagnifyingGlassIcon
              className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              aria-hidden="true"
            />
            <input
              type="search"
              value={searchInput}
              onChange={(e) => setSearchInput(e.target.value)}
              placeholder="Search shadow events by member, rule, or planned action..."
              aria-label="Search shadow events"
              className="w-full rounded-lg bg-canvas border border-line focus:border-accent pl-9 pr-3 py-2 text-xs text-ink placeholder:text-ink-muted"
            />
          </div>

          <label className="flex items-center gap-2 text-xs text-ink-secondary shrink-0">
            <span className="font-medium">Severity</span>
            <select
              aria-label="Filter by severity"
              value={severity}
              onChange={(e) => {
                setSeverity(e.target.value);
                setOffset(0);
              }}
              className="rounded-lg bg-canvas border border-line focus:border-accent px-2.5 py-2 text-xs text-ink"
            >
              {SHADOW_SEVERITIES.map((opt) => (
                <option key={opt.id || 'all'} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </select>
          </label>
        </div>
      </div>

      {/* Events List */}
      {error ? (
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border p-4 text-xs text-clay-ink flex flex-wrap items-center justify-between gap-3"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={fetchEvents}
            className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : loading && events.length === 0 ? (
        <div className="wlm-ledger rounded-xl bg-card p-8 text-center text-sm text-ink-muted">
          Loading Quiet Observation events...
        </div>
      ) : events.length === 0 ? (
        <div className="wlm-ledger rounded-xl bg-card p-8 text-center space-y-2.5">
          <ShieldCheckIcon className="h-8 w-8 text-sage-ink mx-auto" aria-hidden="true" />
          <h3 className="font-display text-base font-bold text-ink">
            No matching shadow events
          </h3>
          <p className="text-xs text-ink-secondary max-w-md mx-auto leading-relaxed">
            {filterId !== 'all' || severity || debouncedQuery
              ? 'Try clearing your category filter, severity, or search text to see all recorded events.'
              : isSandbox
                ? 'Click "Simulate Live Traffic" above to generate realistic joins, nickname updates, Automod checks, and Welcome Wagon graduations.'
                : 'While Rehearsal Mode is active, member joins, pronoun checks, Automod matches, and Welcome Wagon sweeps appear here without touching Discord.'}
          </p>
        </div>
      ) : (
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card">
          {events.map((ev) => {
            const sev = getSeverityMeta(ev.severity);
            const channelObj = ev.channel_id ? guildMeta.getChannel?.(ev.channel_id) : null;
            const plannedActions = Array.isArray(ev.planned_actions)
              ? ev.planned_actions.filter(Boolean)
              : [];

            return (
              <article key={ev.id} className="px-5 py-4 space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2 min-w-0">
                    <span
                      className={`inline-flex items-center px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${sev.badgeClass}`}
                    >
                      {sev.label}
                    </span>
                    <span className="inline-flex items-center px-2 py-0.5 rounded-md text-[11px] font-semibold bg-inset text-ink-secondary border border-line">
                      {humanizeShadowEventType(ev.event_type)}
                    </span>
                    {ev.actor_username ? (
                      <span className="font-mono text-xs text-ink font-medium">
                        @{ev.actor_username}
                      </span>
                    ) : (
                      <span className="text-xs text-ink-muted">Scheduled sweep</span>
                    )}
                    {channelObj && (
                      <span className="font-mono text-xs text-ink-muted">#{channelObj.name}</span>
                    )}
                  </div>
                  <TimeDisplay value={ev.created_at} className="text-xs text-ink-muted shrink-0" />
                </div>

                <p className="text-sm font-medium text-ink leading-relaxed">{ev.summary}</p>

                {plannedActions.length > 0 && (
                  <ul className="space-y-1 pl-4 list-disc text-xs text-ink-secondary leading-relaxed">
                    {plannedActions.map((act, i) => (
                      <li key={`${ev.id}-act-${i}`}>{formatPlannedAction(act)}</li>
                    ))}
                  </ul>
                )}

                {ev.blocked_reason && (
                  <p className="rounded-lg bg-inset/60 border border-line px-3 py-1.5 text-[11px] text-ink-secondary">
                    <strong className="text-ink font-semibold">Suppressed safely:</strong>{' '}
                    {ev.blocked_reason}
                  </p>
                )}
              </article>
            );
          })}

          {/* Pagination Strip */}
          <div className="px-5 py-3 bg-inset/25 flex flex-wrap items-center justify-between gap-2 text-xs">
            <span className="font-mono text-ink-muted tabular-nums">
              Showing {formatNumber(rangeStart)} to {formatNumber(rangeEnd)} of {formatNumber(total)}
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={!hasPrev || loading}
                onClick={() => setOffset((prev) => Math.max(0, prev - PAGE_SIZE))}
                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
              >
                <ChevronLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Previous</span>
              </button>
              <button
                type="button"
                disabled={!hasNext || loading}
                onClick={() => setOffset((prev) => prev + PAGE_SIZE)}
                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
              >
                <span>Next</span>
                <ChevronRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          </div>
        </div>
      )}

      <ConfirmDialog
        open={clearConfirmOpen}
        variant="danger"
        title="Clear the Quiet Observation Shadow Log?"
        description="This permanently deletes all recorded rehearsal shadow events for this server. Nothing in Discord is changed."
        confirmLabel="Clear Shadow Log"
        busy={clearing}
        onConfirm={handleClearLog}
        onCancel={() => setClearConfirmOpen(false)}
      />
    </div>
  );
}
