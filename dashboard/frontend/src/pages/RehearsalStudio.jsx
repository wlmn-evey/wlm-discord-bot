import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  ArrowPathIcon,
  BeakerIcon,
  CheckCircleIcon,
  ClipboardDocumentCheckIcon,
  ExclamationTriangleIcon,
  EyeIcon,
  InformationCircleIcon,
  QueueListIcon,
  RocketLaunchIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, getRehearsalStatus, isAbortError, setRehearsalMode } from '../api';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ExitRehearsalDialog from '../components/rehearsal/ExitRehearsalDialog';
import GoLiveTab from '../components/rehearsal/GoLiveTab';
import ShadowLogTab from '../components/rehearsal/ShadowLogTab';
import SimulatorTab from '../components/rehearsal/SimulatorTab';
import StagedPlanTab from '../components/rehearsal/StagedPlanTab';
import {
  REHEARSAL_UPDATED_EVENT,
  emitRehearsalUpdated,
  formatObservationDuration,
} from '../components/rehearsal/rehearsalUtils';
import { useGuilds } from '../context/GuildContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { isSandboxGuildId } from '../sandbox/constants';
import { subscribeSandboxChanges } from '../sandbox/runtime';
import { handleRovingKeyDown } from '../utils/a11y';
import { formatNumber } from '../utils/format';

const TABS = [
  {
    id: 'staged',
    label: 'Staged Plan',
    icon: QueueListIcon,
    stepNote:
      'Review every channel, role, category, and starter panel queued from Setup pickers. Nothing is created in Discord until you confirm Go Live.',
  },
  {
    id: 'simulator',
    label: 'Simulator',
    icon: BeakerIcon,
    stepNote:
      'Dry-run full 2,500-member sweeps or test any real member or persona across joins, nickname edits, and commands with zero Discord writes.',
  },
  {
    id: 'shadow-log',
    label: 'Shadow Log',
    icon: EyeIcon,
    stepNote:
      'Quiet Observation feed showing real server events and exactly what the bot would have done while Rehearsal Mode kept live changes suppressed.',
  },
  {
    id: 'go-live',
    label: 'Go Live',
    icon: RocketLaunchIcon,
    stepNote:
      'Final readiness check before launch. Applying the plan creates staged items in dependency order, runs optional instant grandfathering, and turns live mode on.',
  },
];

const TAB_IDS = TABS.map((t) => t.id);

function normalizeTabParam(raw) {
  if (raw && TAB_IDS.includes(raw)) return raw;
  return 'staged';
}

export default function RehearsalStudio({ activeGuild: activeGuildProp = null }) {
  const toast = useToast();
  const { activeGuild: contextGuild, isSandboxActive, refreshGuilds } = useGuilds();
  const guildMeta = useGuildMetadata();
  const activeGuild = activeGuildProp || contextGuild;
  const guildId = activeGuild?.guild_id || guildMeta.guildId || null;
  const isSandbox = Boolean(isSandboxActive || guildMeta.isSandbox || isSandboxGuildId(guildId));

  const [searchParams, setSearchParams] = useSearchParams();
  const activeTab = normalizeTabParam(searchParams.get('tab'));
  const activeTabMeta = TABS.find((t) => t.id === activeTab) || TABS[0];

  const [statusData, setStatusData] = useState(null);
  const [config, setConfig] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [togglingMode, setTogglingMode] = useState(false);
  const [confirmExit, setConfirmExit] = useState(false);
  const [modeWarning, setModeWarning] = useState(null);
  const [error, setError] = useState(null);

  const statusGuard = useAbortableRequest();
  const configGuard = useAbortableRequest();
  const tabPrefix = useId();
  const tabRefs = useRef([]);

  const handleSelectTab = useCallback(
    (nextTab) => {
      const normalized = normalizeTabParam(nextTab);
      const nextParams = new URLSearchParams(searchParams);
      if (normalized === 'staged') {
        nextParams.delete('tab');
      } else {
        nextParams.set('tab', normalized);
      }
      setSearchParams(nextParams, { replace: true });
    },
    [searchParams, setSearchParams]
  );

  const fetchStatus = useCallback(
    async ({ silent = false } = {}) => {
      if (!guildId) return null;
      const { signal, isCurrent } = statusGuard.begin();
      try {
        if (silent) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const data = await getRehearsalStatus(guildId, { signal });
        if (!isCurrent()) return null;
        setStatusData(data);
        setError(null);
        return data;
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return null;
        if (silent) {
          toast.error(err?.message || 'Could not refresh Rehearsal Studio.');
        } else {
          setError(err?.message || 'Could not load Rehearsal Studio right now.');
        }
        return null;
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [guildId, statusGuard, toast]
  );

  const fetchConfig = useCallback(async () => {
    if (!guildId) return;
    const { signal, isCurrent } = configGuard.begin();
    try {
      const cfg = await apiFetch('/api/config', { guildId, signal });
      if (!isCurrent()) return;
      setConfig(cfg);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      // Non-blocking: simulator still falls back cleanly to server defaults.
    }
  }, [guildId, configGuard]);

  useEffect(() => {
    fetchStatus();
    fetchConfig();
  }, [fetchStatus, fetchConfig]);

  useEffect(() => {
    const handleExternalUpdate = () => {
      fetchStatus({ silent: true });
      fetchConfig();
    };
    if (isSandbox) {
      return subscribeSandboxChanges(handleExternalUpdate);
    }
    window.addEventListener(REHEARSAL_UPDATED_EVENT, handleExternalUpdate);
    return () => {
      window.removeEventListener(REHEARSAL_UPDATED_EVENT, handleExternalUpdate);
    };
  }, [isSandbox, fetchStatus, fetchConfig]);

  const ready = statusData?.readiness?.preflight_ok && !statusData.readiness.circuit_breaker_warnings?.length;
  const rehearsalMode = Boolean(statusData?.rehearsal_mode ?? guildMeta.rehearsalMode);
  const stagedActions = useMemo(() => {
    if (Array.isArray(statusData?.staged_actions)) return statusData.staged_actions;
    return guildMeta.stagedActions || [];
  }, [statusData?.staged_actions, guildMeta.stagedActions]);
  const shadowTotal = Number(statusData?.shadow_summary?.total_events ?? 0);

  const handleToggleRehearsalMode = async () => {
    if (!guildId || togglingMode || !statusData) return;
    const nextEnabled = !rehearsalMode;
    if (rehearsalMode && !confirmExit) {
      setConfirmExit(true);
      return;
    }
    try {
      setTogglingMode(true);
      setModeWarning(null);
      const res = await setRehearsalMode(nextEnabled, guildId);
      guildMeta.setRehearsalModeLocal?.(res.rehearsal_mode, res.rehearsal_started_at);
      // Reflect the accepted change even if the follow-up read fails.
      setStatusData((prev) => ({ ...prev, rehearsal_mode: res.rehearsal_mode, review_version: null }));
      const [status, guilds] = await Promise.allSettled([
        fetchStatus({ silent: true }),
        refreshGuilds?.(),
      ]);
      if (status.status === 'rejected' || guilds.status === 'rejected' || guilds.value === null) {
        toast.warning('Mode changed. Refresh to see the latest server status.');
      }
      emitRehearsalUpdated();
      if (res?.warning) {
        const message = res.staged_count
          ? 'You still have ' + formatNumber(res.staged_count) +
            ' unapplied staged ' + (res.staged_count === 1 ? 'item.' : 'items.') +
            ' Review them in Go Live or remove them in Staged Plan.'
          : res.warning;
        setModeWarning(message);
        toast.warning(message);
      } else if (res.rehearsal_mode) {
        toast.success(
          isSandbox
            ? 'Rehearsal Mode is active in the sandbox.'
            : 'Rehearsal Mode is active. Manual staff actions can still reach Discord.'
        );
      } else {
        toast.info('Rehearsal Mode is now off.');
      }
    } catch (err) {
      toast.error(err?.message || 'Could not update Rehearsal Mode right now.');
    } finally {
      setTogglingMode(false);
      setConfirmExit(false);
    }
  };

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'mode',
        label: 'Mode',
        value: rehearsalMode ? 'Rehearsing' : 'Live',
        tone: rehearsalMode ? 'warning' : 'success',
      },
      {
        id: 'staged',
        label: 'Staged Plan',
        value: formatNumber(stagedActions.length),
        tone: stagedActions.length > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'shadow',
        label: 'Shadow Events',
        value: formatNumber(shadowTotal),
        tone: shadowTotal > 0 ? 'accent' : 'neutral',
      },
    ],
    [rehearsalMode, stagedActions.length, shadowTotal]
  );

  return (
    <PageGuideLayout
      pageKey="rehearsal"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Rehearsal Studio"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={togglingMode || loading || !statusData}
                onClick={handleToggleRehearsalMode}
                className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold disabled:opacity-50 ${
                  rehearsalMode
                    ? 'bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border'
                    : 'bg-accent hover:bg-accent-hover text-on-accent'
                }`}
              >
                <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>
                  {togglingMode
                    ? 'Updating...'
                    : rehearsalMode
                      ? 'Exit Rehearsal'
                      : 'Enable Rehearsal Mode'}
                </span>
              </button>
              <button
                type="button"
                disabled={loading || refreshing}
                onClick={() => {
                  fetchStatus({ silent: true });
                  fetchConfig();
                }}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                <span>Refresh</span>
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <ExitRehearsalDialog
        open={confirmExit && rehearsalMode}
        guildName={activeGuild?.name || guildMeta.guildName}
        isSandbox={isSandbox}
        stagedCount={stagedActions.length}
        busy={togglingMode}
        onConfirm={handleToggleRehearsalMode}
        onCancel={() => setConfirmExit(false)}
      />
      {loading && !statusData ? (
        <div
          role="status"
          aria-label="Loading Rehearsal Studio"
          className="wlm-ledger rounded-xl bg-card p-10 text-center text-sm text-ink-muted"
        >
          Loading Rehearsal Studio...
        </div>
      ) : error && !statusData ? (
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink max-w-xl flex flex-wrap items-center justify-between gap-3"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={() => fetchStatus()}
            className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : (
        <div className="space-y-5">
          {/* Header & Mode Summary Ledger (Eyebrow-Free per DESIGN.md Decision 1C) */}
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <section
              aria-label="Rehearsal Studio overview"
              className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card"
            >
              <div className="lg:col-span-6 p-5 sm:p-6 flex flex-col justify-between gap-4">
                <div>
                  <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                    Rehearsal Studio
                  </h1>
                  <p className="text-sm text-ink-secondary mt-1 max-w-xl leading-relaxed">
                    Stage channels and roles, dry-run 2,500-member sweeps and single personas,
                    inspect Quiet Observation shadow events, and confirm Go Live in one calm flow.
                  </p>
                </div>

                <div className="flex flex-wrap items-center gap-2.5">
                  <button
                    type="button"
                    disabled={togglingMode}
                    onClick={handleToggleRehearsalMode}
                    className={`wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold disabled:opacity-50 ${
                      rehearsalMode
                        ? 'bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border'
                        : 'bg-accent hover:bg-accent-hover text-on-accent'
                    }`}
                  >
                    <BeakerIcon className="h-4 w-4" aria-hidden="true" />
                    <span>
                      {togglingMode
                        ? 'Updating...'
                        : rehearsalMode
                          ? 'Turn Off Rehearsal Mode'
                          : 'Enable Rehearsal Mode'}
                    </span>
                  </button>
                  <span
                    className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold border ${
                      rehearsalMode
                        ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                        : 'bg-sage-bg text-sage-ink border-sage-border'
                    }`}
                  >
                    {rehearsalMode ? (
                      <>
                        <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>Policy simulation active</span>
                      </>
                    ) : (
                      <>
                        <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>Live Mode</span>
                      </>
                    )}
                  </span>
                </div>
              </div>

              <div className="lg:col-span-6 grid grid-cols-2 sm:grid-cols-3 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Staged Items
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {formatNumber(stagedActions.length)}
                  </span>
                  <span className="text-xs text-ink-secondary">Queued for Go Live</span>
                </div>
                <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Shadow Events
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {formatNumber(shadowTotal)}
                  </span>
                  <span className="text-xs text-ink-secondary">
                    {rehearsalMode
                      ? formatObservationDuration(statusData?.observation_duration_seconds)
                      : 'Observation paused'}
                  </span>
                </div>
                <div className="col-span-2 sm:col-span-1 px-4 py-4 flex flex-col justify-between gap-1.5">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Preflight
                  </span>
                  <span
                    className={`font-mono text-base font-bold ${
                      ready ? 'text-sage-ink' : 'text-ochre-ink'
                    }`}
                  >
                    {ready ? 'Ready' : 'Review'}
                  </span>
                  <span className="text-xs text-ink-secondary flex items-center gap-1">
                    <ClipboardDocumentCheckIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    <span>
                      {statusData?.readiness?.bot_hierarchy_ok
                        ? 'Bot role clear'
                        : 'Check role order'}
                    </span>
                  </span>
                </div>
              </div>
            </section>

            {modeWarning && (
              <div
                role="alert"
                className="px-5 py-3 bg-ochre-bg/70 text-xs text-ochre-ink flex flex-wrap items-center justify-between gap-3"
              >
                <div className="flex items-start gap-2 min-w-0">
                  <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <span>{modeWarning}</span>
                </div>
                <button
                  type="button"
                  onClick={() => handleSelectTab('go-live')}
                  className="wlm-pressable px-3 py-1 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent shrink-0"
                >
                  Open Go Live
                </button>
              </div>
            )}

            {/* 4-Tab Hairline Navigation Bar */}
            <div className="bg-card px-4 sm:px-5">
              <div
                role="tablist"
                aria-label="Rehearsal Studio sections"
                className="flex items-center gap-1 overflow-x-auto wlm-no-scrollbar"
              >
                {TABS.map((tab, idx) => {
                  const active = activeTab === tab.id;
                  const Icon = tab.icon;
                  const badgeCount =
                    tab.id === 'staged'
                      ? stagedActions.length
                      : tab.id === 'shadow-log'
                        ? shadowTotal
                        : null;
                  return (
                    <button
                      key={tab.id}
                      id={`${tabPrefix}-tab-${tab.id}`}
                      ref={(el) => {
                        tabRefs.current[idx] = el;
                      }}
                      type="button"
                      role="tab"
                      aria-selected={active}
                      aria-controls={`${tabPrefix}-panel-${tab.id}`}
                      tabIndex={active ? 0 : -1}
                      onKeyDown={(e) =>
                        handleRovingKeyDown(e, TAB_IDS, idx, handleSelectTab, tabRefs)
                      }
                      onClick={() => handleSelectTab(tab.id)}
                      className={`inline-flex items-center gap-2 px-3.5 py-3 text-xs font-semibold whitespace-nowrap border-b-2 transition-colors ${
                        active
                          ? 'border-accent text-accent-ink'
                          : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                      }`}
                    >
                      <Icon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      <span>{tab.label}</span>
                      {typeof badgeCount === 'number' && badgeCount > 0 && (
                        <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-inset text-ink-secondary border border-line tabular-nums">
                          {formatNumber(badgeCount)}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>
            </div>

            {activeTabMeta?.stepNote && (
              <div className="px-5 sm:px-6 py-3 bg-inset/35 flex items-start gap-2 text-xs text-ink-secondary">
                <InformationCircleIcon
                  className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
                <span className="leading-relaxed">
                  <strong className="text-ink">{activeTabMeta.label}:</strong>{' '}
                  {activeTabMeta.stepNote}
                </span>
              </div>
            )}
          </div>

          {/* Active Tab Panel */}
          <div
            id={`${tabPrefix}-panel-${activeTab}`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-${activeTab}`}
          >
            {activeTab === 'staged' && (
              <StagedPlanTab
                guildId={guildId}
                stagedActions={stagedActions}
                rehearsalMode={rehearsalMode}
                onRefresh={() => fetchStatus({ silent: true })}
                onSwitchTab={handleSelectTab}
              />
            )}
            {activeTab === 'simulator' && (
              <SimulatorTab guildId={guildId} isSandbox={isSandbox} config={config} />
            )}
            {activeTab === 'shadow-log' && (
              <ShadowLogTab
                guildId={guildId}
                isSandbox={isSandbox}
                rehearsalStatus={statusData}
                onRefreshStatus={() => fetchStatus({ silent: true })}
              />
            )}
            {statusData && (!statusData.guild_id || statusData.guild_id === guildId) && (
              <GoLiveTab
                key={guildId}
                active={activeTab === 'go-live'}
                guildId={guildId}
                isSandbox={isSandbox}
                rehearsalStatus={statusData}
                stagedActions={stagedActions}
                onRefresh={(result) => {
                  if (typeof result?.rehearsal_mode === 'boolean') {
                    setStatusData((prev) => ({
                      ...prev, rehearsal_mode: result.rehearsal_mode, review_version: null,
                    }));
                  }
                  fetchConfig();
                  return fetchStatus({ silent: true });
                }}
              />
            )}
          </div>
        </div>
      )}
    </PageGuideLayout>
  );
}
