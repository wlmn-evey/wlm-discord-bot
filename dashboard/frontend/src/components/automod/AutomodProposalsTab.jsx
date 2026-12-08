import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowTrendingUpIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  LightBulbIcon,
  PlusIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import ModalPortal from '../ModalPortal';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { formatNumber } from '../../utils/format';
import {
  PROPOSAL_STATUS_BADGES,
  RULE_TYPE_LABELS,
  TIER_BADGES,
  enforcePermissionHint,
  formatRoleLabel,
  formatRuleSummary,
} from './automodConstants';

const STATUS_FILTERS = [
  { id: 'pending', label: 'Pending' },
  { id: 'approved', label: 'Approved' },
  { id: 'rejected', label: 'Rejected' },
  { id: 'withdrawn', label: 'Withdrawn' },
  { id: 'all', label: 'All' },
];

function isPromoteTargetDeleted(proposal) {
  return proposal?.proposal_kind === 'promote_rule' && proposal?.target_rule_id == null;
}

function formatPromoteTarget(proposal) {
  if (proposal?.target_rule_name) return `"${proposal.target_rule_name}"`;
  if (proposal?.target_rule_id != null) return `"Rule #${proposal.target_rule_id}"`;
  return 'Deleted rule';
}

function ProposalReviewModal({ proposal, decision, eligibleRules, busy, onClose, onConfirm }) {
  const dialogRef = useRef(null);
  const titleId = useId();
  const noteId = useId();
  const [reviewNote, setReviewNote] = useState('');
  const [error, setError] = useState('');

  useEffect(() => {
    if (proposal) {
      setReviewNote('');
      setError('');
    }
  }, [proposal, decision]);

  const open = Boolean(proposal && decision);
  useFocusTrap(dialogRef, open);
  useModalEscape(open, onClose, busy);

  const matchedRule = useMemo(() => {
    if (!proposal || proposal.proposal_kind !== 'promote_rule' || proposal.target_rule_id == null) {
      return null;
    }
    return (eligibleRules || []).find((r) => Number(r.id) === Number(proposal.target_rule_id)) || null;
  }, [proposal, eligibleRules]);

  if (!open) return null;

  const isApprove = decision === 'approve';
  const targetDeleted = isPromoteTargetDeleted(proposal);
  const approveBlockedByDeletedTarget = isApprove && targetDeleted;
  const effectiveAction =
    proposal.proposal_kind === 'create_rule'
      ? proposal.rule_payload?.action
      : matchedRule?.action;
  const permHint =
    isApprove && proposal.proposed_tier === 'enforce'
      ? enforcePermissionHint(effectiveAction) ||
        'Enforce rules execute automated moderation actions immediately. Timeout, kick, and ban enforce rules require matching live Discord permissions.'
      : null;

  const heading = isApprove
    ? `Approve and Enact Suggestion #${proposal.id}`
    : `Reject Suggestion #${proposal.id}`;

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (busy || approveBlockedByDeletedTarget) return;
    setError('');
    try {
      const ok = await onConfirm(proposal.id, reviewNote.trim() || null);
      if (ok) {
        onClose?.();
      }
    } catch (err) {
      setError(err?.message || `Could not ${isApprove ? 'approve' : 'reject'} suggestion.`);
    }
  };

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[60] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
      >
        <div
          className="fixed inset-0 backdrop-blur-[2px]"
          style={{ backgroundColor: 'var(--scrim)' }}
          onClick={() => !busy && onClose?.()}
          aria-hidden="true"
        />
        <form
          ref={dialogRef}
          tabIndex={-1}
          onSubmit={handleSubmit}
          className="wlm-popover relative z-10 w-full max-w-lg rounded-2xl overflow-hidden focus:outline-none"
        >
          <div className="px-5 py-4 border-b border-line bg-inset/45 flex items-start justify-between gap-3">
            <div className="min-w-0">
              <h3 id={titleId} className="font-display text-base font-bold text-ink">
                {heading}
              </h3>
              <p className="text-xs text-ink-muted mt-0.5">
                {proposal.proposal_kind === 'promote_rule'
                  ? `Promote ${formatPromoteTarget(proposal)} to ${proposal.proposed_tier} tier.`
                  : `Create "${proposal.rule_payload?.name || 'New Rule'}" in ${proposal.proposed_tier} tier.`}
              </p>
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onClose?.()}
              aria-label="Close review dialog"
              className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          </div>

          <div className="p-5 space-y-4 bg-card">
            <div className="rounded-xl bg-inset/50 border border-line p-3.5 text-xs space-y-1">
              <p className="text-ink-muted">
                Suggested by <strong className="text-ink">{proposal.proposed_by_name}</strong> (
                {formatRoleLabel(proposal.proposed_by_role)})
              </p>
              <p className="text-ink whitespace-pre-wrap leading-relaxed">{proposal.rationale}</p>
            </div>

            {approveBlockedByDeletedTarget && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 text-xs text-ochre-ink flex items-start gap-2">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <span>
                  The target rule was deleted and can no longer be promoted. Reject or withdraw
                  this suggestion instead.
                </span>
              </div>
            )}

            {permHint && !approveBlockedByDeletedTarget && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 text-xs text-ochre-ink flex items-start gap-2">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <span>{permHint}</span>
              </div>
            )}

            <div>
              <div className="flex items-center justify-between gap-2 mb-1">
                <label htmlFor={noteId} className="text-xs font-medium text-ink-secondary">
                  Review Note (optional)
                </label>
                <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                  {reviewNote.length} / 500
                </span>
              </div>
              <textarea
                id={noteId}
                rows={3}
                maxLength={500}
                disabled={busy}
                value={reviewNote}
                onChange={(e) => setReviewNote(e.target.value)}
                placeholder={
                  isApprove
                    ? 'Optional note recorded with this approval...'
                    : 'Explain why this suggestion was not enacted...'
                }
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
              />
            </div>

            {error && (
              <div
                role="alert"
                className="rounded-xl bg-clay-bg border border-clay-border px-3.5 py-2.5 text-xs text-clay-ink flex items-start gap-2"
              >
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <span>{error}</span>
              </div>
            )}
          </div>

          <div className="px-5 py-3.5 bg-inset/35 border-t border-line flex items-center justify-end gap-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onClose?.()}
              className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
            >
              Cancel
            </button>
            <button
              type="submit"
              disabled={busy || approveBlockedByDeletedTarget}
              className={`wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold text-on-accent disabled:opacity-50 ${
                isApprove ? 'bg-sage-fill hover:opacity-90' : 'bg-clay-fill hover:opacity-90'
              }`}
            >
              {busy
                ? isApprove
                  ? 'Enacting...'
                  : 'Rejecting...'
                : isApprove
                  ? 'Approve & Enact'
                  : 'Reject Suggestion'}
            </button>
          </div>
        </form>
      </div>
    </ModalPortal>
  );
}

function AutomodProposalsTab({
  panelId,
  labelledBy,
  proposals = [],
  eligibleRules = [],
  statusFilter = 'pending',
  onStatusFilterChange,
  isAdmin = false,
  isWelcomeWagonOnly = false,
  currentUserId = null,
  busy = false,
  loading = false,
  onOpenSuggestCreate,
  onOpenSuggestPromote,
  onApprove,
  onReject,
  onWithdraw,
}) {
  const [reviewState, setReviewState] = useState({ proposal: null, decision: null });
  const [withdrawTarget, setWithdrawTarget] = useState(null);

  const promotableRules = useMemo(
    () => (eligibleRules || []).filter((r) => r.tier !== 'enforce'),
    [eligibleRules]
  );

  const canWithdraw = (proposal) => {
    if (proposal.status !== 'pending') return false;
    if (isAdmin) return true;
    if (!currentUserId || String(currentUserId) === '0') return false;
    return String(proposal.proposed_by) === String(currentUserId);
  };

  const handleConfirmWithdraw = async () => {
    if (!withdrawTarget || busy) return;
    const ok = await onWithdraw(withdrawTarget.id);
    if (ok) {
      setWithdrawTarget(null);
    }
  };

  return (
    <div
      id={panelId}
      role="tabpanel"
      aria-labelledby={labelledBy}
      className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
    >
      {/* Role guidance & quick actions */}
      <div className="px-5 py-4 bg-inset/35 flex flex-wrap items-center justify-between gap-3">
        <div className="space-y-0.5 min-w-0">
          <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
            STAFF SUGGESTION QUEUE
          </p>
          <p className="text-xs text-ink-secondary leading-relaxed">
            {isAdmin
              ? 'Review new rule and tier-promotion suggestions from Moderators and Welcome Wagon staff. Approving enacts the rule immediately.'
              : isWelcomeWagonOnly
                ? 'Suggest new Automod rules or promotions for Administrators to review. You can withdraw your own pending suggestions at any time.'
                : 'Moderators manage Shadow rules directly. Send Soft or Enforce rule changes here for Administrator review.'}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2 shrink-0">
          <button
            type="button"
            disabled={busy}
            onClick={onOpenSuggestCreate}
            className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-on-accent"
          >
            <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
            Suggest Rule for Admins
          </button>
          {promotableRules.length > 0 && (
            <button
              type="button"
              disabled={busy}
              onClick={() => onOpenSuggestPromote(null)}
              className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-canvas hover:bg-hover border border-line disabled:opacity-50 px-3.5 py-2 text-xs font-semibold text-ink"
            >
              <ArrowTrendingUpIcon className="h-3.5 w-3.5 text-ochre-ink" aria-hidden="true" />
              Suggest Promotion
            </button>
          )}
        </div>
      </div>

      {/* Status filter bar */}
      <div className="px-5 py-3 bg-card flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter suggestions by status">
          {STATUS_FILTERS.map((f) => {
            const active = statusFilter === f.id;
            return (
              <button
                key={f.id}
                type="button"
                aria-pressed={active}
                onClick={() => onStatusFilterChange(f.id)}
                className={`rounded-lg px-3 py-1.5 text-xs font-semibold border transition-colors ${
                  active
                    ? 'bg-accent-soft border-accent text-accent-ink'
                    : 'bg-canvas border-line text-ink-secondary hover:text-ink hover:bg-hover'
                }`}
              >
                {f.label}
              </button>
            );
          })}
        </div>
        <span className="font-mono text-xs text-ink-muted tabular-nums">
          {formatNumber(proposals.length)} {proposals.length === 1 ? 'suggestion' : 'suggestions'}
        </span>
      </div>

      {/* Proposal list */}
      {loading && proposals.length === 0 ? (
        <p className="p-8 text-center text-sm text-ink-muted">Loading rule suggestions...</p>
      ) : proposals.length === 0 ? (
        <div className="p-8 text-center space-y-2">
          <LightBulbIcon className="h-7 w-7 text-ink-muted mx-auto" aria-hidden="true" />
          <p className="text-sm font-medium text-ink">
            No {statusFilter === 'all' ? '' : `${statusFilter} `}rule suggestions right now.
          </p>
          <p className="text-xs text-ink-muted max-w-md mx-auto">
            Use Suggest Rule for Admins to propose a new Soft or Enforce rule, or suggest promoting
            an existing Shadow rule after checking its hits.
          </p>
        </div>
      ) : (
        <div className="divide-y divide-line">
          {proposals.map((p) => {
            const isPromote = p.proposal_kind === 'promote_rule';
            const targetDeleted = isPromoteTargetDeleted(p);
            const payload = p.rule_payload;
            const title = isPromote
              ? `Promote ${formatPromoteTarget(p)}`
              : payload?.name || `New Rule Suggestion #${p.id}`;

            return (
              <div
                key={p.id}
                className="px-5 py-4 flex flex-col lg:flex-row lg:items-start justify-between gap-4 hover:bg-hover/40 transition-colors"
              >
                <div className="space-y-2 min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-xs text-ink-muted tabular-nums">#{p.id}</span>
                    <span
                      className={`rounded-md border px-2 py-0.5 font-mono text-[11px] font-semibold uppercase tracking-wide ${
                        isPromote
                          ? 'bg-sky-bg text-sky-ink border-sky-border'
                          : 'bg-accent-soft text-accent-ink border-accent-border'
                      }`}
                    >
                      {isPromote ? 'Promote Rule' : 'New Rule'}
                    </span>
                    <span
                      className={`rounded-md border px-2 py-0.5 font-mono text-[11px] font-semibold uppercase tracking-wide ${
                        TIER_BADGES[p.proposed_tier] || 'bg-inset text-ink-secondary border-line'
                      }`}
                    >
                      Target: {p.proposed_tier}
                    </span>
                    <span
                      className={`rounded-md border px-2 py-0.5 font-mono text-[11px] font-semibold uppercase tracking-wide ${
                        PROPOSAL_STATUS_BADGES[p.status] || 'bg-inset text-ink-muted border-line'
                      }`}
                    >
                      {p.status}
                    </span>
                    {!isPromote && payload?.rule_type && (
                      <span className="rounded-md bg-inset border border-line px-2 py-0.5 font-mono text-[11px] text-ink-secondary">
                        {RULE_TYPE_LABELS[payload.rule_type] || payload.rule_type}
                      </span>
                    )}
                  </div>

                  <p className="text-sm font-semibold text-ink">{title}</p>

                  {targetDeleted && (
                    <p className="text-xs text-ochre-ink">
                      {p.status === 'pending'
                        ? 'Target rule was deleted and can no longer be promoted. Reject or withdraw this suggestion.'
                        : 'Target rule was deleted.'}
                    </p>
                  )}

                  {!isPromote && payload && (
                    <div className="space-y-0.5">
                      <p
                        className={`text-xs text-ink-secondary break-all ${
                          payload.rule_type === 'regex' || payload.rule_type === 'keyword'
                            ? 'font-mono'
                            : ''
                        }`}
                      >
                        {formatRuleSummary(payload)}
                      </p>
                      <p className="text-xs text-ink-muted">
                        Action: <strong className="text-ink">{payload.action}</strong>
                        {payload.action_duration_minutes
                          ? ` (${payload.action_duration_minutes}m)`
                          : ''}{' '}
                        · Track: <span className="capitalize">{payload.track || 'content'}</span>
                      </p>
                    </div>
                  )}

                  <div className="rounded-lg bg-inset/50 border border-line px-3.5 py-2.5 text-xs text-ink">
                    <span className="font-semibold text-ink-secondary">Rationale: </span>
                    <span className="whitespace-pre-wrap break-words">{p.rationale}</span>
                  </div>

                  <p className="text-xs text-ink-muted flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span>
                      Suggested by <strong className="text-ink">{p.proposed_by_name}</strong>
                    </span>
                    <span className="px-1.5 py-0.5 rounded bg-inset border border-line font-mono text-[11px] text-ink-secondary">
                      {formatRoleLabel(p.proposed_by_role)}
                    </span>
                    <span>·</span>
                    <TimeDisplay value={p.created_at} />
                  </p>

                  {(p.reviewed_by_name || p.review_note || p.enacted_rule_id) && (
                    <div
                      className={`rounded-lg border px-3.5 py-2 text-xs space-y-0.5 ${
                        p.status === 'approved'
                          ? 'bg-sage-bg/50 border-sage-border text-sage-ink'
                          : p.status === 'rejected'
                            ? 'bg-clay-bg/50 border-clay-border text-clay-ink'
                            : 'bg-inset/40 border-line text-ink-secondary'
                      }`}
                    >
                      <p className="font-semibold">
                        {p.status === 'approved'
                          ? 'Approved'
                          : p.status === 'rejected'
                            ? 'Rejected'
                            : 'Updated'}
                        {p.reviewed_by_name ? ` by ${p.reviewed_by_name}` : ''}
                        {p.reviewed_at && (
                          <>
                            {' '}
                            · <TimeDisplay value={p.reviewed_at} />
                          </>
                        )}
                        {p.enacted_rule_id && (
                          <span className="font-mono"> · Rule #{p.enacted_rule_id}</span>
                        )}
                      </p>
                      {p.review_note && (
                        <p className="text-ink whitespace-pre-wrap break-words">{p.review_note}</p>
                      )}
                    </div>
                  )}
                </div>

                {p.status === 'pending' && (
                  <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                    {isAdmin && (
                      <>
                        <button
                          type="button"
                          disabled={busy || targetDeleted}
                          title={
                            targetDeleted
                              ? 'Target rule was deleted and cannot be promoted'
                              : undefined
                          }
                          onClick={() => setReviewState({ proposal: p, decision: 'approve' })}
                          className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-sage-fill hover:opacity-90 disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-on-accent"
                        >
                          <CheckCircleIcon className="h-4 w-4" aria-hidden="true" />
                          Approve &amp; Enact
                        </button>
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => setReviewState({ proposal: p, decision: 'reject' })}
                          className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-clay-bg hover:opacity-90 border border-clay-border disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-clay-ink"
                        >
                          <XCircleIcon className="h-4 w-4" aria-hidden="true" />
                          Reject
                        </button>
                      </>
                    )}
                    {canWithdraw(p) && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => setWithdrawTarget(p)}
                        className="wlm-pressable rounded-lg bg-canvas hover:bg-hover border border-line disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-ink-secondary hover:text-ink"
                      >
                        Withdraw
                      </button>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      <ProposalReviewModal
        proposal={reviewState.proposal}
        decision={reviewState.decision}
        eligibleRules={eligibleRules}
        busy={busy}
        onClose={() => setReviewState({ proposal: null, decision: null })}
        onConfirm={async (proposalId, reviewNote) => {
          if (reviewState.decision === 'approve') {
            return onApprove(proposalId, reviewNote);
          }
          return onReject(proposalId, reviewNote);
        }}
      />

      <ConfirmDialog
        open={Boolean(withdrawTarget)}
        variant="warning"
        title={`Withdraw suggestion #${withdrawTarget?.id}?`}
        description="This removes your suggestion from the pending Admin review queue."
        confirmLabel="Withdraw Suggestion"
        busy={busy}
        onConfirm={handleConfirmWithdraw}
        onCancel={() => setWithdrawTarget(null)}
      />
    </div>
  );
}

export default AutomodProposalsTab;
