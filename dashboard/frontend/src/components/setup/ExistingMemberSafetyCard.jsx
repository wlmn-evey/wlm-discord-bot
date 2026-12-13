import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  BeakerIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  ShieldCheckIcon,
  StopCircleIcon,
  UsersIcon,
} from '@heroicons/react/24/outline';
import {
  cancelOnboardingGrandfatherJob,
  getOnboardingGrandfatherJob,
  guildPath,
  previewOnboardingGrandfather,
  runOnboardingGrandfather,
  testPronounRegex,
} from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber, pluralize } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';
import { isStagedSyntheticId } from '../rehearsal/rehearsalUtils';

const EXISTING_MEMBER_POLICIES = [
  {
    id: 'new_joins_only',
    label: 'New joins only (Recommended for existing servers)',
    summary:
      'Apply pronoun checks only to members joining after cutover. Existing server members stay undisturbed.',
    recommended: true,
  },
  {
    id: 'audit_only',
    label: 'Audit-only preview mode',
    summary:
      'Check pronoun compliance and report counts in the dashboard without demoting or DMing anyone.',
    recommended: false,
  },
  {
    id: 'enforce_all',
    label: 'Enforce on all members holding the Member role',
    summary:
      'Hourly checks will move non-matching existing members back to the waiting room. Run a live impact check first.',
    recommended: false,
  },
];

function extractJob(res) {
  if (!res || typeof res !== 'object') return null;
  const job = res.job && typeof res.job === 'object' ? res.job : res;
  const id = job.job_id || job.id || null;
  if (!id) return null;
  return {
    id: String(id),
    status: String(job.status || 'running').toLowerCase(),
    total_targets: Number(job.total_targets ?? 0),
    processed: Number(job.processed ?? 0),
    succeeded: Number(job.succeeded ?? 0),
    pending_approvals: Number(job.pending_approvals ?? 0),
    skipped: Number(job.skipped ?? 0),
    failed: Number(job.failed ?? 0),
    cutoff_before: job.cutoff_before || null,
    last_error: job.last_error || null,
  };
}

/**
 * Stage 2 Existing-Member Safety & Grandfathering Gate:
 * Protects established servers (e.g. 2,500 members) from accidental mass
 * demotions when enabling pronoun approval.
 */
export default function ExistingMemberSafetyCard({
  form,
  updateField,
  discovery,
  humanMembers = 0,
  onGrandfathered,
}) {
  const toast = useToast();
  const { guildId, getRole } = useGuildMetadata();

  const [checkingImpact, setCheckingImpact] = useState(false);
  const [liveImpact, setLiveImpact] = useState(null);

  const [previewBusy, setPreviewBusy] = useState(false);
  const [previewStrategy, setPreviewStrategy] = useState('set_cutoff_only');
  const [grandfatherPreview, setGrandfatherPreview] = useState(null);

  const [runningCutoff, setRunningCutoff] = useState(false);
  const [confirmBackfillOpen, setConfirmBackfillOpen] = useState(false);
  const [launchingBackfill, setLaunchingBackfill] = useState(false);
  const [activeJob, setActiveJob] = useState(null);
  const [cancellingJob, setCancellingJob] = useState(false);
  const pollTimerRef = useRef(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (pollTimerRef.current) {
        window.clearTimeout(pollTimerRef.current);
        pollTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    setGrandfatherPreview(null);
  }, [form.approval_member_role_id, form.approval_unapproved_role_id]);

  const memberRoleObj = form.approval_member_role_id
    ? getRole(form.approval_member_role_id)
    : null;
  const memberRoleName = memberRoleObj?.name || 'Member';
  const memberRoleIsStaged = isStagedSyntheticId(form.approval_member_role_id);
  const realMemberRoleId =
    form.approval_member_role_id && !memberRoleIsStaged ? form.approval_member_role_id : null;
  const realUnapprovedRoleId =
    form.approval_unapproved_role_id && !isStagedSyntheticId(form.approval_unapproved_role_id)
      ? form.approval_unapproved_role_id
      : null;
  const policy = form.approval_existing_member_policy || 'new_joins_only';
  const discoveryImpact = discovery?.member_impact || null;
  const grandfatheredBefore =
    form.approval_grandfathered_before || discoveryImpact?.approval_grandfathered_before || null;

  const stopPolling = useCallback(() => {
    if (pollTimerRef.current) {
      window.clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const pollJob = useCallback(
    async (jobId) => {
      if (!jobId || !mountedRef.current) return;
      try {
        const res = await getOnboardingGrandfatherJob(jobId, guildId);
        if (!mountedRef.current) return;
        const parsed = extractJob(res);
        if (!parsed) return;
        setActiveJob(parsed);
        if (parsed.status === 'running' || parsed.status === 'pending') {
          pollTimerRef.current = window.setTimeout(() => pollJob(jobId), 2000);
        } else {
          stopPolling();
          if (parsed.status === 'completed') {
            toast.success(
              `Role backfill finished: ${formatNumber(parsed.succeeded)} granted, ${formatNumber(
                parsed.skipped
              )} skipped.`
            );
            if (parsed.cutoff_before) {
              updateField('approval_grandfathered_before', parsed.cutoff_before);
            }
            onGrandfathered?.(parsed.cutoff_before || undefined);
          } else if (parsed.status === 'cancelled') {
            toast.info('Member role backfill was cancelled.');
          } else if (parsed.status === 'failed') {
            toast.error(parsed.last_error || 'Member role backfill stopped due to an error.');
          }
        }
      } catch (err) {
        if (!mountedRef.current) return;
        stopPolling();
        toast.error(err.message || 'Could not poll role backfill progress.');
      }
    },
    [guildId, stopPolling, toast, onGrandfathered, updateField]
  );

  const handleRunLiveImpact = async () => {
    try {
      setCheckingImpact(true);
      const res = await testPronounRegex(
        {
          pattern: form.pronoun_regex,
          sample_nicknames: [],
          dry_run_guild: true,
          candidate_member_role_id: realMemberRoleId,
          scope: 'all_non_staff',
        },
        guildId
      );
      setLiveImpact(res);
      if (!res.valid) {
        toast.error(res.error || 'Pronoun pattern is not valid.');
      }
    } catch (err) {
      toast.error(err.message || 'Could not run existing-member impact preview.');
    } finally {
      setCheckingImpact(false);
    }
  };

  const handlePreviewGrandfather = async (strategy) => {
    if (strategy === 'grant_member_role' && memberRoleIsStaged) {
      toast.info(
        `Role backfill becomes available after Go Live creates @${memberRoleName} in Discord.`
      );
      return;
    }
    setPreviewStrategy(strategy);
    try {
      setPreviewBusy(true);
      const res = await previewOnboardingGrandfather(
        {
          member_role_id: realMemberRoleId,
          unapproved_role_id: realUnapprovedRoleId,
          strategy,
          exclude_unapproved: true,
          skip_bots: true,
        },
        guildId
      );
      setGrandfatherPreview({ ...res, strategy });
      const existingJob = extractJob(res?.active_job);
      if (existingJob) {
        setActiveJob(existingJob);
        if (existingJob.cutoff_before && existingJob.cutoff_before !== form.approval_grandfathered_before) {
          updateField('approval_grandfathered_before', existingJob.cutoff_before);
          onGrandfathered?.(existingJob.cutoff_before);
        }
        if (existingJob.status === 'running' || existingJob.status === 'pending') {
          stopPolling();
          pollTimerRef.current = window.setTimeout(() => pollJob(existingJob.id), 1500);
        }
      }
    } catch (err) {
      toast.error(err.message || 'Could not preview existing-member grandfathering.');
    } finally {
      setPreviewBusy(false);
    }
  };

  const handleRunInstantCutoff = async () => {
    try {
      setRunningCutoff(true);
      const res = await runOnboardingGrandfather(
        {
          member_role_id: realMemberRoleId,
          unapproved_role_id: realUnapprovedRoleId,
          strategy: 'set_cutoff_only',
          exclude_unapproved: true,
          skip_bots: true,
        },
        guildId
      );
      const cutoff =
        res.approval_grandfathered_before || res.cutoff_before || new Date().toISOString();
      updateField('approval_grandfathered_before', cutoff);
      updateField('approval_existing_member_policy', res.policy || 'new_joins_only');
      toast.success(
        `Grandfathered ${formatNumber(
          res.marked_approved_count ?? res.affected_members ?? res.grandfathered_count ?? humanMembers
        )} existing members with 0 Discord API calls.`
      );
      onGrandfathered?.(cutoff);
    } catch (err) {
      toast.error(err.message || 'Could not apply existing-member grandfather cutoff.');
    } finally {
      setRunningCutoff(false);
    }
  };

  const handleLaunchBackfill = async () => {
    if (memberRoleIsStaged) {
      toast.info(
        `Role backfill becomes available after Go Live creates @${memberRoleName} in Discord.`
      );
      return;
    }
    if (!realMemberRoleId) {
      toast.error('Select an Approved Member Role before running a role backfill.');
      return;
    }
    try {
      setLaunchingBackfill(true);
      const res = await runOnboardingGrandfather(
        {
          member_role_id: realMemberRoleId,
          unapproved_role_id: realUnapprovedRoleId,
          strategy: 'grant_member_role',
          exclude_unapproved: true,
          skip_bots: true,
        },
        guildId
      );
      setConfirmBackfillOpen(false);
      const cutoff =
        res.approval_grandfathered_before || res.cutoff_before || res.job?.cutoff_before || null;
      if (cutoff) {
        updateField('approval_grandfathered_before', cutoff);
        updateField('approval_existing_member_policy', res.policy || 'new_joins_only');
      }
      const job = extractJob(res);
      if (job) {
        setActiveJob(job);
        toast.info(`Started paced @${memberRoleName} backfill job.`);
        onGrandfathered?.(cutoff);
        if (job.status === 'running' || job.status === 'pending') {
          stopPolling();
          pollTimerRef.current = window.setTimeout(() => pollJob(job.id), 1500);
        }
      } else {
        toast.success(`Completed @${memberRoleName} backfill.`);
        onGrandfathered?.(cutoff);
      }
    } catch (err) {
      toast.error(err.message || 'Could not start member role backfill job.');
    } finally {
      setLaunchingBackfill(false);
    }
  };

  const handleCancelJob = async () => {
    if (!activeJob?.id) return;
    try {
      setCancellingJob(true);
      const result = await cancelOnboardingGrandfatherJob(activeJob.id, guildId);
      stopPolling();
      const saved = extractJob(result);
      if (saved) setActiveJob(saved);
      else await pollJob(activeJob.id);
      toast.info(result?.cancelled === false
        ? 'The job already finished. Check the saved result.'
        : 'Further grants stopped. The bot will verify any grants already in progress.');
    } catch (err) {
      toast.error(err.message || 'Could not cancel the role backfill job.');
    } finally {
      setCancellingJob(false);
    }
  };

  const holdingRoleCount =
    liveImpact?.holding_member_role ?? discoveryImpact?.holding_member_role ?? null;
  const missingRoleCount =
    liveImpact?.missing_member_role ?? discoveryImpact?.missing_member_role_non_staff ?? null;
  const nonMatchingCount =
    liveImpact?.guild_would_fail_count ?? discoveryImpact?.missing_pronoun_regex ?? null;
  const totalNonStaff =
    liveImpact?.total_non_staff_humans ??
    (holdingRoleCount !== null && missingRoleCount !== null
      ? holdingRoleCount + missingRoleCount
      : humanMembers);

  const jobPct =
    activeJob && activeJob.total_targets > 0
      ? Math.min(100, Math.round((activeJob.processed / activeJob.total_targets) * 100))
      : 0;

  return (
    <section
      aria-label="Existing-member safety and grandfathering"
      className="rounded-xl border border-line overflow-hidden bg-card divide-y divide-line"
    >
      <div className="px-4 py-3.5 bg-ochre-bg/45 flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-2.5 min-w-0">
          <ShieldCheckIcon className="h-5 w-5 text-ochre-ink shrink-0 mt-0.5" aria-hidden="true" />
          <div className="min-w-0">
            <h3 className="font-display text-sm font-bold text-ink">
              Existing-Member Safety &amp; Grandfathering
            </h3>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Before activating pronoun approval on an existing server, choose how current members
              are handled so veterans are never accidentally moved to the waiting room.
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2 shrink-0">
          <Link
            to={guildPath(guildId, '/rehearsal?tab=simulator')}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-accent-ink border border-accent-border shrink-0"
          >
            <BeakerIcon className="h-4 w-4" aria-hidden="true" />
            <span>Run Full Sweep &amp; Persona Simulator</span>
          </Link>
          <button
            type="button"
            disabled={checkingImpact}
            onClick={handleRunLiveImpact}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50 shrink-0"
          >
            <BeakerIcon className="h-4 w-4" aria-hidden="true" />
            {checkingImpact ? 'Scanning Members...' : 'Check Live Member Impact'}
          </button>
        </div>
      </div>

      {/* Member Impact Counters */}
      <div className="grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25 text-xs">
        <div className="px-4 py-3">
          <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
            Existing Humans
          </span>
          <span className="font-mono text-lg font-bold text-ink tabular-nums">
            {formatNumber(totalNonStaff)}
          </span>
        </div>
        <div className="px-4 py-3">
          <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
            Hold @{memberRoleName}
          </span>
          <span className="font-mono text-lg font-bold text-sage-ink tabular-nums">
            {holdingRoleCount !== null ? formatNumber(holdingRoleCount) : 'Check'}
          </span>
        </div>
        <div className="px-4 py-3">
          <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
            Missing @{memberRoleName}
          </span>
          <span
            className={`font-mono text-lg font-bold tabular-nums ${
              (missingRoleCount || 0) > 0 ? 'text-ochre-ink' : 'text-ink'
            }`}
          >
            {missingRoleCount !== null ? formatNumber(missingRoleCount) : 'Check'}
          </span>
        </div>
        <div className="px-4 py-3">
          <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
            Lack Format Match
          </span>
          <span
            className={`font-mono text-lg font-bold tabular-nums ${
              (nonMatchingCount || 0) > 0 ? 'text-ochre-ink' : 'text-sage-ink'
            }`}
          >
            {nonMatchingCount !== null ? formatNumber(nonMatchingCount) : 'Check'}
          </span>
        </div>
      </div>

      {liveImpact?.sample_failing_members?.length > 0 && (
        <div className="px-4 py-2.5 bg-ochre-bg/40 text-xs text-ochre-ink">
          Sample current members who do not match this pronoun format:{' '}
          <span className="font-mono text-ink">
            {liveImpact.sample_failing_members.slice(0, 6).join(', ')}
          </span>
        </div>
      )}

      {/* Existing Member Policy Selector */}
      <div className="p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-xs font-semibold text-ink">Existing Member Policy</p>
          {grandfatheredBefore && (
            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded font-mono text-[11px] bg-sage-bg text-sage-ink border border-sage-border">
              <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
              Grandfathered before <TimeDisplay value={grandfatheredBefore} />
            </span>
          )}
        </div>

        <div
          role="radiogroup"
          aria-label="Existing member approval policy"
          className="rounded-xl border border-line divide-y divide-line overflow-hidden bg-card"
        >
          {EXISTING_MEMBER_POLICIES.map((opt) => {
            const selected = policy === opt.id;
            return (
              <label
                key={opt.id}
                className={`flex items-start gap-3 px-4 py-3 cursor-pointer transition-colors ${
                  selected ? 'bg-accent-soft/75' : 'bg-card hover:bg-hover/60'
                }`}
              >
                <input
                  type="radio"
                  name="approval-existing-member-policy"
                  value={opt.id}
                  checked={selected}
                  onChange={() => updateField('approval_existing_member_policy', opt.id)}
                  className="mt-1 h-4 w-4 accent-accent"
                />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span
                      className={`text-xs font-semibold ${
                        selected ? 'text-accent-ink' : 'text-ink'
                      }`}
                    >
                      {opt.label}
                    </span>
                    {opt.id === 'enforce_all' && (nonMatchingCount || 0) > 0 && (
                      <span className="font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border">
                        {formatNumber(nonMatchingCount)} would be affected
                      </span>
                    )}
                  </div>
                  <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">{opt.summary}</p>
                </div>
              </label>
            );
          })}
        </div>

        {policy === 'enforce_all' && !grandfatheredBefore && (nonMatchingCount || 0) > 0 && (
          <div
            role="alert"
            className="rounded-lg bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-xs text-ochre-ink flex items-start gap-2"
          >
            <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
            <span>
              <strong>Caution:</strong> {pluralize(nonMatchingCount, 'existing member')} would fail
              this pronoun check under Enforce All. Consider switching to{' '}
              <strong>New joins only</strong> or running grandfathering below first.
            </span>
          </div>
        )}
      </div>

      {/* Grandfathering Actions */}
      <div className="p-4 bg-inset/20 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <UsersIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
            <p className="text-xs font-semibold text-ink">Grandfather Existing Members</p>
          </div>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              disabled={previewBusy}
              onClick={() => handlePreviewGrandfather('set_cutoff_only')}
              className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
            >
              {previewBusy && previewStrategy === 'set_cutoff_only'
                ? 'Previewing...'
                : 'Preview Instant Cutoff'}
            </button>
            <button
              type="button"
              disabled={previewBusy || !realMemberRoleId}
              onClick={() => handlePreviewGrandfather('grant_member_role')}
              className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
            >
              {previewBusy && previewStrategy === 'grant_member_role'
                ? 'Previewing...'
                : `Preview @${memberRoleName} Backfill`}
            </button>
          </div>
        </div>

        {grandfatherPreview && (
          <div className="rounded-lg bg-card border border-line p-3 space-y-2 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-semibold text-ink">
                Preview:{' '}
                {grandfatherPreview.strategy === 'grant_member_role'
                  ? `Backfill @${memberRoleName}`
                  : 'Instant Grandfather Cutoff'}
              </span>
              {grandfatherPreview.hierarchy_ok === false && (
                <span className="font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border">
                  Role check failed
                </span>
              )}
            </div>
            {(grandfatherPreview.hierarchy_ok === false || grandfatherPreview.hierarchy_warning) && (
              <div
                role="alert"
                className="rounded-md bg-clay-bg border border-clay-border px-2.5 py-2 text-xs text-clay-ink flex items-start gap-2"
              >
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <span>
                  {grandfatherPreview.hierarchy_warning || `Bot role sits below @${memberRoleName}.`}
                </span>
              </div>
            )}
            <div className="flex flex-wrap gap-x-4 gap-y-1 text-ink-secondary tabular-nums">
              <span>
                Affected: <strong className="text-ink">{formatNumber(grandfatherPreview.affected_members)}</strong>
              </span>
              <span>
                Already have role:{' '}
                <strong className="text-ink">{formatNumber(grandfatherPreview.already_have_role)}</strong>
              </span>
              <span>
                Skipped unapproved:{' '}
                <strong className="text-ink">{formatNumber(grandfatherPreview.skipped_unapproved)}</strong>
              </span>
              <span>
                Skipped staff:{' '}
                <strong className="text-ink">{formatNumber(grandfatherPreview.skipped_staff)}</strong>
              </span>
              {grandfatherPreview.strategy === 'grant_member_role' &&
                typeof grandfatherPreview.estimated_duration_seconds === 'number' && (
                  <span>
                    Estimated time:{' '}
                    <strong className="text-ink">
                      ~{Math.max(1, Math.ceil(grandfatherPreview.estimated_duration_seconds / 60))} min
                    </strong>
                  </span>
                )}
            </div>
          </div>
        )}

        <div className="flex flex-wrap gap-2">
          <button
            type="button"
            disabled={runningCutoff}
            onClick={handleRunInstantCutoff}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            <CheckCircleIcon className="h-4 w-4" aria-hidden="true" />
            {runningCutoff
              ? 'Applying Cutoff...'
              : 'Grandfather Existing Members (Instant, 0 Discord Calls)'}
          </button>

          <button
            type="button"
            disabled={
              launchingBackfill ||
              !realMemberRoleId ||
              activeJob?.status === 'running' ||
              activeJob?.status === 'pending' ||
              grandfatherPreview?.hierarchy_ok === false
            }
            onClick={() => setConfirmBackfillOpen(true)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
          >
            <UsersIcon className="h-4 w-4" aria-hidden="true" />
            Backfill @{memberRoleName} Role (Paced Job)
          </button>
        </div>

        {memberRoleIsStaged && (
          <p className="text-xs text-ink-secondary leading-relaxed">
            @{memberRoleName} is staged in your Rehearsal Plan. Instant Cutoff works now with zero
            Discord calls; paced role backfill becomes available after Go Live creates the role in
            Discord.
          </p>
        )}

        {activeJob && (
          <div className="rounded-lg bg-card border border-line p-3 space-y-2 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="font-semibold text-ink">
                Role Backfill Job:{' '}
                <span className="font-mono uppercase text-accent-ink">{activeJob.status}</span>
              </span>
              <div className="flex items-center gap-2">
                <span className="font-mono tabular-nums text-ink-secondary">
                  {formatNumber(activeJob.processed)} / {formatNumber(activeJob.total_targets)} ({jobPct}%)
                </span>
                {(activeJob.status === 'running' || activeJob.status === 'pending') && (
                  <button
                    type="button"
                    disabled={cancellingJob}
                    onClick={handleCancelJob}
                    className="wlm-pressable inline-flex items-center gap-1 px-2 py-1 rounded text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border disabled:opacity-50"
                  >
                    <StopCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    {cancellingJob ? 'Cancelling...' : 'Cancel Job'}
                  </button>
                )}
              </div>
            </div>
            <div className="h-1.5 w-full rounded-full bg-inset overflow-hidden">
              <div
                className="h-full bg-accent transition-all duration-300"
                style={{ width: `${jobPct}%` }}
              />
            </div>
            <p className="text-[11px] text-ink-muted tabular-nums">
              Granted {formatNumber(activeJob.succeeded)} · Skipped {formatNumber(activeJob.skipped)} · Failed{' '}
              {formatNumber(activeJob.failed)}
            </p>
            {activeJob.pending_approvals > 0 && (
              <p role="status" className="text-xs text-ochre-ink">
                Discord grants awaiting saved approval records: {formatNumber(activeJob.pending_approvals)}.
                The bot will retry automatically.
              </p>
            )}
            {activeJob.last_error && (
              <p className="text-[11px] text-clay-ink">{activeJob.last_error}</p>
            )}
          </div>
        )}
      </div>

      <ConfirmDialog
        open={confirmBackfillOpen}
        variant="warning"
        title={`Start paced @${memberRoleName} backfill for existing members?`}
        description="This runs a rate-limit-safe background job in Discord to grant the selected Member role to existing non-staff members who do not hold it yet, and posts one summary card when finished. You can cancel it anytime."
        confirmLabel={`Start @${memberRoleName} Backfill`}
        busy={launchingBackfill}
        onConfirm={handleLaunchBackfill}
        onCancel={() => setConfirmBackfillOpen(false)}
      />
    </section>
  );
}
