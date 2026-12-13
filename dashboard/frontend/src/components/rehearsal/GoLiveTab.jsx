import React, { useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  CheckCircleIcon,
  Cog6ToothIcon,
  ExclamationTriangleIcon,
  HomeIcon,
  InformationCircleIcon,
  RocketLaunchIcon,
  ShieldCheckIcon,
  XCircleIcon,
} from '@heroicons/react/24/outline';
import { executeRehearsalGoLive, guildPath } from '../../api';
import { useGuilds } from '../../context/GuildContext';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';
import {
  emitRehearsalUpdated,
  getActionTypeMeta,
  orderedStagedActions,
  normalizeGoLiveStepStatus,
  stagedRecoveryMessage,
  normalizeReadinessStatus,
} from './rehearsalUtils';

function CheckStatusIcon({ statusKey, className }) {
  if (statusKey === 'pass') {
    return <CheckCircleIcon className={className} aria-hidden="true" />;
  }
  if (statusKey === 'blocker') {
    return <XCircleIcon className={className} aria-hidden="true" />;
  }
  if (statusKey === 'warn') {
    return <ExclamationTriangleIcon className={className} aria-hidden="true" />;
  }
  return <InformationCircleIcon className={className} aria-hidden="true" />;
}

export default function GoLiveTab({
  guildId,
  active = true,
  isSandbox = false,
  rehearsalStatus = null,
  stagedActions = [],
  onRefresh,
}) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const { refreshGuilds } = useGuilds();

  const readiness = rehearsalStatus?.readiness || null;
  const checks = useMemo(
    () => (Array.isArray(readiness?.checks) ? readiness.checks : []),
    [readiness]
  );

  const orderedStaged = useMemo(() => orderedStagedActions(stagedActions), [stagedActions]);

  const warnings = Array.isArray(readiness?.circuit_breaker_warnings)
    ? readiness.circuit_breaker_warnings : [];
  // Preserve a decision only while this exact action still exists on this server.
  const fingerprints = useMemo(
    () => new Map(orderedStaged.map((action) => [action.id, JSON.stringify([guildId, action])])),
    [guildId, orderedStaged]
  );
  const [reviewed, setReviewed] = useState(fingerprints);
  const [selected, setSelected] = useState(fingerprints);
  const selectedIds = orderedStaged
    .filter(({ id }) => selected.get(id) === fingerprints.get(id))
    .map(({ id }) => id);
  const hasChanges = orderedStaged.some(({ id }) => reviewed.get(id) !== fingerprints.get(id));
  const [runInstantCutoff, setRunInstantCutoff] = useState(() =>
    Boolean(!readiness?.grandfathered_before)
  );
  const [exitAndComplete, setExitAndComplete] = useState(true);
  const [confirmation, setConfirmation] = useState(null);
  const [acknowledged, setAcknowledged] = useState(false);
  const decision = JSON.stringify([
    guildId, rehearsalStatus?.review_version, rehearsalStatus?.rehearsal_mode, readiness,
    orderedStaged, selectedIds, runInstantCutoff, exitAndComplete,
  ]);
  const confirmOpen = active && confirmation === decision;
  const [executing, setExecuting] = useState(false);
  const [executionReport, setExecutionReport] = useState(null);

  useEffect(() => {
    // Prune removed IDs so a later re-addition is treated as new.
    function keepCurrent(previous) {
      const current = new Map([...previous].filter(([id, key]) => fingerprints.get(id) === key));
      return current.size === previous.size ? previous : current;
    }
    setSelected(keepCurrent);
    setReviewed(keepCurrent);
  }, [fingerprints]);

  useEffect(() => {
    if (confirmation !== null && !confirmOpen) setConfirmation(null);
  }, [confirmation, confirmOpen]);

  const toggleItem = (id) => {
    const next = new Map(selected);
    if (selectedIds.includes(id)) next.delete(id);
    else next.set(id, fingerprints.get(id));
    setSelected(next);
    setReviewed(new Map(reviewed).set(id, fingerprints.get(id)));
  };

  const allSelected = orderedStaged.length > 0 && selectedIds.length === orderedStaged.length;
  const toggleAll = () => {
    setSelected(allSelected ? new Map() : fingerprints);
    setReviewed(fingerprints);
  };

  const blockerChecks = useMemo(
    () => checks.filter((c) => normalizeReadinessStatus(c.status).key === 'blocker'),
    [checks]
  );

  const hasWork = selectedIds.length > 0 || runInstantCutoff || exitAndComplete;
  const canConfirm = hasWork && readiness && blockerChecks.length === 0 &&
    (!warnings.length || acknowledged) && rehearsalStatus?.review_version;
  const handleConfirmGoLive = async () => {
    if (executing || !canConfirm || !confirmOpen) return;
    try {
      setExecuting(true);
      const payload = {
        review_version: rehearsalStatus?.review_version,
        acknowledge_sweep_warnings: acknowledged,
        apply_staged: selectedIds.length > 0,
        ...(selectedIds.length > 0 ? { staged_ids: selectedIds } : {}),
        run_instant_cutoff: runInstantCutoff,
        disable_rehearsal_mode: exitAndComplete,
        complete_setup: exitAndComplete,
      };
      const result = await executeRehearsalGoLive(payload, guildId);
      setConfirmation(null);
      setExecutionReport(result);

      if (typeof result?.rehearsal_mode === 'boolean') {
        guildMeta.setRehearsalModeLocal?.(result.rehearsal_mode);
      }
      const refreshed = await Promise.allSettled([
        guildMeta.refreshMetadata?.({ fresh: true }),
        refreshGuilds?.(),
        onRefresh?.(result),
      ]);
      emitRehearsalUpdated();

      if (Number(result?.failed_count ?? 0) > 0) {
        toast.warning(
          `Go Live completed with ${formatNumber(result.failed_count)} step(s) that need review.`
        );
      } else if (refreshed.some((read) => read.status === 'rejected' || read.value === null)) {
        toast.warning('Plan applied. Refresh to see the latest server status.');
      } else if (result?.rehearsal_mode) {
        toast.success('Plan applied. Rehearsal Mode remains active.');
      } else if (isSandbox) {
        toast.success('Sandbox Go Live finished. Review the results below.');
      } else {
        toast.success('Selected changes applied. Review the results below.');
      }
    } catch (err) {
      setConfirmation(null);
      toast.error(err?.message || 'Could not execute Go Live right now.');
      await Promise.allSettled([onRefresh?.()]);
    } finally {
      setExecuting(false);
    }
  };

  if (!active) return null;
  const warningList = warnings.length > 0 && (
    <div className="rounded-xl bg-ochre-bg px-5 py-4 text-sm text-ochre-ink">
      <p className="font-semibold">Review automated actions before launch</p>
      <ul className="list-disc pl-5 mt-1 space-y-1">
        {warnings.map((warning, index) => <li key={index}>{warning}</li>)}
      </ul>
      <p className="mt-1">Check the sweep simulator before enabling automatic handling.</p>
    </div>
  );
  return (
    <div className="space-y-5">
      {/* Execution Ledger (shown immediately after Go Live runs) */}
      {executionReport && (
        <section
          aria-label="Go-live execution ledger"
          className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
        >
          <div
            className={`px-5 py-4 flex flex-wrap items-start justify-between gap-3 ${
              executionReport.failed_count > 0 ? 'bg-ochre-bg/60' : 'bg-sage-bg/60'
            }`}
          >
            <div className="flex items-start gap-2.5 min-w-0">
              {executionReport.failed_count > 0 ? (
                <ExclamationTriangleIcon
                  className="h-5 w-5 text-ochre-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
              ) : (
                <CheckCircleIcon
                  className="h-5 w-5 text-sage-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
              )}
              <div className="min-w-0 space-y-1">
                <h2 className="font-display text-base font-bold text-ink">
                  {executionReport.failed_count > 0
                    ? `Go Live Finished with ${formatNumber(executionReport.failed_count)} Issue(s)`
                    : executionReport.rehearsal_mode || executionReport.setup_completed === false
                      ? 'Selected Changes Applied'
                      : 'Go Live Completed Successfully'}
                </h2>
                <p className="text-xs text-ink-secondary leading-relaxed">
                  {executionReport.rehearsal_mode
                    ? 'Rehearsal Mode remains active.'
                    : isSandbox
                      ? 'Rehearsal Mode is off in the sandbox. No live server was changed.'
                      : 'Rehearsal Mode is off.'}
                  {executionReport.cutoff_before && (
                    <>
                      {' '}
                      Instant grandfathering cutoff recorded (
                      {formatNumber(executionReport.marked_approved_count ?? 0)} existing members
                      protected before <TimeDisplay value={executionReport.cutoff_before} />).
                    </>
                  )}
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              <Link
                to={guildPath(guildId, '')}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
              >
                <HomeIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Open Server Overview</span>
              </Link>
              <Link
                to={guildPath(guildId, '/configuration')}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line"
              >
                <Cog6ToothIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Setup &amp; Settings</span>
              </Link>
            </div>
          </div>

          {(executionReport.steps || []).length > 0 ? (
            <div className="divide-y divide-line bg-card">
              {executionReport.steps.map((step, idx) => {
                const statusMeta = normalizeGoLiveStepStatus(step.status);
                const actionMeta = getActionTypeMeta(step.action_type);
                return (
                  <div
                    key={`${step.id || idx}-${step.label}`}
                    className="px-5 py-3.5 flex flex-wrap items-start justify-between gap-3 text-xs"
                  >
                    <div className="space-y-1 min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                          {String(idx + 1).padStart(2, '0')}
                        </span>
                        <span className="font-semibold text-ink">{step.label}</span>
                        <span
                          className={`px-2 py-0.5 rounded font-mono text-[10px] font-semibold border ${actionMeta.badgeClass}`}
                        >
                          {actionMeta.label}
                        </span>
                        {step.resource_id && (
                          <span className="font-mono text-[10px] text-ink-muted">
                            ID {step.resource_id}
                          </span>
                        )}
                      </div>
                      {step.message && (
                        <p className="text-ink-secondary leading-relaxed">{step.message}</p>
                      )}
                    </div>
                    <span
                      className={`inline-flex items-center px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border shrink-0 ${statusMeta.badgeClass}`}
                    >
                      {statusMeta.label}
                    </span>
                  </div>
                );
              })}
            </div>
          ) : (
            <div className="bg-card px-5 py-4 text-xs text-ink-secondary">
              No staged Discord resources needed to be created during this handoff.
            </div>
          )}
        </section>
      )}

      {/* Readiness Checklist */}
      <section
        aria-label="Go-live readiness checklist"
        className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
      >
        <div className="px-5 py-4 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <ShieldCheckIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
            <div>
              <h2 className="font-display text-base font-bold text-ink">
                Go-Live Readiness Checklist
              </h2>
              <p className="text-xs text-ink-secondary mt-0.5">
                Verify permissions, role hierarchy, staged plan items, and existing-member safety
                before applying changes.
              </p>
            </div>
          </div>
          {blockerChecks.length > 0 ? (
            <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
              {formatNumber(blockerChecks.length)}{' '}
              {blockerChecks.length === 1 ? 'blocker' : 'blockers'}
            </span>
          ) : warnings.length || !readiness?.preflight_ok ? (
            <span className="text-sm font-semibold text-ochre-ink">Review required</span>
          ) : (
            <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
              Ready to review
            </span>
          )}
        </div>

        {warningList}
        <ul className="divide-y divide-line">
          {checks.length === 0 ? (
            <li className="px-5 py-4 text-xs text-ink-muted">
              No readiness checks reported yet. Refresh Rehearsal Studio to re-evaluate server
              preflight.
            </li>
          ) : (
            checks.map((check) => {
              const norm = normalizeReadinessStatus(check.status);
              return (
                <li
                  key={check.key || check.label}
                  className="px-5 py-3.5 flex flex-wrap items-start justify-between gap-3"
                >
                  <div className="flex items-start gap-2.5 min-w-0 flex-1">
                    <CheckStatusIcon
                      statusKey={norm.key}
                      className={`h-4 w-4 shrink-0 mt-0.5 ${norm.iconColor}`}
                    />
                    <div className="min-w-0">
                      <p className="text-sm font-semibold text-ink">{check.label}</p>
                      {check.detail && (
                        <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
                          {check.detail}
                        </p>
                      )}
                    </div>
                  </div>
                  <span
                    className={`inline-flex items-center px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border shrink-0 ${norm.badgeClass}`}
                  >
                    {norm.label}
                  </span>
                </li>
              );
            })
          )}
        </ul>
      </section>

      {/* Staged Items Selection + Cutover Options */}
      <section
        aria-label="Go-live execution plan"
        className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
      >
        <div className="px-5 py-4 flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="font-display text-sm font-bold text-ink">
              Staged Items to Apply ({formatNumber(selectedIds.length)} of{' '}
              {formatNumber(orderedStaged.length)} selected)
            </h3>
            <p className="text-xs text-ink-secondary mt-0.5">
              Duplicate Discord channels or roles are automatically reused and bound cleanly instead
              of failing mid-run.
            </p>
          </div>
          {orderedStaged.length > 0 && (
            <button
              type="button"
              onClick={toggleAll}
              className="text-xs font-semibold text-accent-ink hover:underline"
            >
              {allSelected ? 'Deselect All' : 'Select All'}
            </button>
          )}
        </div>

        {hasChanges && (
          <p role="status" className="px-5 py-3 text-sm text-ochre-ink bg-ochre-bg">
            The plan changed. New and changed items are unchecked until you review them.
          </p>
        )}
        {orderedStaged.length === 0 ? (
          <div className="px-5 py-4 text-xs text-ink-secondary bg-inset/20">
            No pending staged categories, roles, channels, or panels. Go Live will apply your
            grandfathering and mode options below.
          </div>
        ) : (
          <ul className="divide-y divide-line">
            {orderedStaged.map((action) => {
              const checked = selectedIds.includes(action.id);
              const recovery = stagedRecoveryMessage(action);
              const meta = getActionTypeMeta(action.action_type);
              return (
                <li key={action.id} className="px-5 py-3 hover:bg-hover/40 transition-colors">
                  <label className="flex items-start gap-3 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggleItem(action.id)}
                      className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent"
                    />
                    <div className="min-w-0 flex-1 space-y-0.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-semibold text-ink">{action.display_name}</span>
                        {reviewed.get(action.id) !== fingerprints.get(action.id) && (
                          <span className="text-xs font-semibold text-ochre-ink">New or changed</span>
                        )}
                        <span
                          className={`px-2 py-0.5 rounded font-mono text-[10px] font-semibold border ${meta.badgeClass}`}
                        >
                          {meta.label}
                        </span>
                      </div>
                      {recovery && (
                        <p className="text-xs font-medium text-ochre-ink">{recovery}</p>
                      )}
                      {action.preview_summary && (
                        <p className="text-xs text-ink-secondary leading-relaxed">
                          {action.preview_summary}
                        </p>
                      )}
                    </div>
                  </label>
                </li>
              );
            })}
          </ul>
        )}

        {/* Cutover Switches */}
        <div className="px-5 py-4 space-y-3 bg-inset/20">
          <label className="flex items-start gap-3 rounded-xl bg-card border border-line p-3.5 cursor-pointer">
            <input
              type="checkbox"
              checked={runInstantCutoff}
              onChange={(e) => setRunInstantCutoff(e.target.checked)}
              className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent"
            />
            <div>
              <span className="text-sm font-semibold text-ink block">
                Run Instant Grandfathering Cutoff (0 Discord calls)
              </span>
              <span className="text-xs text-ink-secondary leading-relaxed">
                Marks all existing non-staff server members as grandfathered in the database before
                pronoun checks run, using zero Discord API calls.
              </span>
            </div>
          </label>

          <label className="flex items-start gap-3 rounded-xl bg-card border border-line p-3.5 cursor-pointer">
            <input
              type="checkbox"
              checked={exitAndComplete}
              onChange={(e) => setExitAndComplete(e.target.checked)}
              className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent"
            />
            <div>
              <span className="text-sm font-semibold text-ink block">
                Exit Rehearsal Mode &amp; Complete Setup
              </span>
              <span className="text-xs text-ink-secondary leading-relaxed">
                Disables Rehearsal Mode and marks initial setup complete so automated bot handlers
                start serving your server live.
              </span>
            </div>
          </label>
        </div>

        {/* Action Footer */}
        <div className="px-5 py-4 flex flex-wrap items-center justify-between gap-3 bg-card">
          <p className="text-xs text-ink-secondary">
            {!hasWork
              ? 'Choose at least one staged item or setup option to continue.'
              : isSandbox
                ? 'Changes apply only to the Northwind Makers sandbox.'
                : 'Review your selections before any Discord channels, roles, or settings change.'}
          </p>
          <button
            type="button"
            disabled={!hasWork || executing || orderedStaged.some((action) => ['applying', 'needs_review'].includes(action.status))}
            onClick={() => { setAcknowledged(false); setConfirmation(decision); }}
            className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2.5 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50 shrink-0"
          >
            <RocketLaunchIcon className="h-4 w-4" aria-hidden="true" />
            <span>{executing ? 'Applying Plan...' : 'Go Live & Apply Plan'}</span>
          </button>
        </div>
      </section>

      <ConfirmDialog
        open={confirmOpen}
        variant={blockerChecks.length || warnings.length ? 'warning' : 'primary'}
        confirmDisabled={!canConfirm}
        title={isSandbox ? 'Apply Rehearsal Plan in Sandbox?' : 'Go Live & Apply Rehearsal Plan?'}
        description={
          isSandbox
            ? 'This applies your selected staged items and cutover options inside the Northwind Makers Sandbox only. Nothing touches any live Discord server.'
            : 'Confirming applies your selections to ' + (guildMeta.guildName || 'this server') +
              '. Selected items change Discord even if you keep Rehearsal Mode on.'
        }
        confirmLabel="Confirm Go Live"
        busy={executing}
        onConfirm={handleConfirmGoLive}
        onCancel={() => setConfirmation(null)}
      >
        <ul className="rounded-xl bg-inset/50 border border-line px-4 py-3 text-xs text-ink-secondary space-y-1.5">
          <li>
            Staged items to apply:{' '}
            <strong className="text-ink font-mono">{formatNumber(selectedIds.length)}</strong>
          </li>
          {orderedStaged.map((item) => (
            <li key={item.id}>
              <strong>{selectedIds.includes(item.id) ? 'Apply' : 'Skip'}</strong>
              {' '}{getActionTypeMeta(item.action_type).label} · {item.display_name}
            </li>
          ))}
          <li>
            Instant Grandfathering Cutoff:{' '}
            <strong className="text-ink">{runInstantCutoff ? 'Yes (0 Discord calls)' : 'No'}</strong>
          </li>
          <li>
            Exit Rehearsal Mode &amp; Complete Setup:{' '}
            <strong className="text-ink">{exitAndComplete ? 'Yes' : 'Leave current mode unchanged'}</strong>
          </li>
          {blockerChecks.length > 0 && (
            <li className="text-ochre-ink font-semibold pt-1">
              Note: {formatNumber(blockerChecks.length)} readiness blocker(s) are currently flagged.
            </li>
          )}
        </ul>
        {!rehearsalStatus?.review_version && (
          <p role="alert" className="mt-2 text-sm text-clay-ink">Refresh to load the latest plan before confirming.</p>
        )}
        {warnings.length > 0 && (
          <div className="mt-3 space-y-3">
            {warningList}
            <label className="flex gap-2 items-start text-sm text-ink">
              <input type="checkbox" checked={acknowledged} onChange={(event) => setAcknowledged(event.target.checked)} />
              I reviewed the automated actions and their warnings.
            </label>
          </div>
        )}
      </ConfirmDialog>
    </div>
  );
}
