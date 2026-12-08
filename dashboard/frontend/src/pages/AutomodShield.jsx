import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowTrendingUpIcon,
  BeakerIcon,
  ExclamationTriangleIcon,
  LightBulbIcon,
  LockClosedIcon,
  PencilSquareIcon,
  PlusIcon,
  ShieldExclamationIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import {
  apiFetch,
  approveAutomodProposal,
  createAutomodProposal,
  getAutomodProposals,
  isAbortError,
  rejectAutomodProposal,
  withdrawAutomodProposal,
} from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { handleRovingKeyDown } from '../utils/a11y';
import { formatNumber } from '../utils/format';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import ConfirmDialog from '../components/ConfirmDialog';
import AutomodProposalsTab from '../components/automod/AutomodProposalsTab';
import AutomodProposalModal from '../components/automod/AutomodProposalModal';
import {
  EMPTY_RULE,
  RULE_TYPE_LABELS,
  TIER_BADGES,
  buildRulePayloadFromForm,
  enforcePermissionHint,
  formatRuleSummary,
} from '../components/automod/automodConstants';

const EMPTY_TIER = {
  id: null,
  track: 'content',
  tier_order: '1',
  severity_threshold: '3',
  recommended_action: 'timeout',
  duration_minutes: '60',
  label: '',
};

export default function AutomodShield({ user = null }) {
  const toast = useToast();
  const { textChannels, roles } = useGuildMetadata();

  const caps = user?.capabilities;
  const isAdmin = Boolean(user?.is_bot_owner || caps?.is_admin);
  const canModerate = Boolean(isAdmin || caps?.is_moderator);
  const isWelcomeWagonOnly = Boolean(!canModerate && caps?.is_welcome_wagon);
  const rawUserId = user?.user_id || user?.id;
  const currentUserId = rawUserId ? String(rawUserId) : null;

  const [tab, setTab] = useState(() => (canModerate ? 'rules' : 'proposals'));
  const [raidMode, setRaidMode] = useState(null);
  const [raidDuration, setRaidDuration] = useState('30');
  const [raidReason, setRaidReason] = useState('');
  const [raidAlertOnJoin, setRaidAlertOnJoin] = useState(true);

  const [rules, setRules] = useState([]);
  const [ruleForm, setRuleForm] = useState(EMPTY_RULE);

  const [tiers, setTiers] = useState([]);
  const [tierForm, setTierForm] = useState(EMPTY_TIER);

  // Decision 6B staff suggestion queue
  const [proposals, setProposals] = useState([]);
  const [eligibleRules, setEligibleRules] = useState([]);
  const [proposalStatus, setProposalStatus] = useState('pending');
  const proposalStatusRef = useRef('pending');
  const [pendingProposalCount, setPendingProposalCount] = useState(0);
  const [proposalsLoading, setProposalsLoading] = useState(false);
  const [proposalModal, setProposalModal] = useState({
    open: false,
    mode: 'create_rule',
    targetRule: null,
    draft: null,
  });

  // Live Rule Tester
  const [testContent, setTestContent] = useState('');
  const [testMentions, setTestMentions] = useState('0');
  const [testChannel, setTestChannel] = useState('');
  const [testSimMsgs, setTestSimMsgs] = useState('1');
  const [testResult, setTestResult] = useState(null);

  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(false);

  // Confirm dialogs for high-impact / destructive actions
  const [promoteTarget, setPromoteTarget] = useState(null);
  const [deleteRuleTarget, setDeleteRuleTarget] = useState(null);
  const [deleteTierTarget, setDeleteTierTarget] = useState(null);
  const fieldId = useId();
  const tabRefs = useRef([]);
  const raidSectionRef = useRef(null);
  const loadGuard = useAbortableRequest();
  const proposalGuard = useAbortableRequest();

  useEffect(() => {
    if (!canModerate && tab !== 'proposals') {
      setTab('proposals');
    }
  }, [canModerate, tab]);

  const applyProposalsPayload = useCallback((res, statusUsed, fallbackRules = null) => {
    const list = Array.isArray(res?.proposals) ? res.proposals : [];
    setProposals(list);
    if (Array.isArray(res?.eligible_rules)) {
      setEligibleRules(res.eligible_rules);
    } else if (Array.isArray(fallbackRules)) {
      setEligibleRules(fallbackRules);
    }
    if (statusUsed === 'pending') {
      setPendingProposalCount(list.length);
    } else if (statusUsed === 'all') {
      setPendingProposalCount(list.filter((p) => p.status === 'pending').length);
    }
  }, []);

  const loadProposals = useCallback(
    async (statusToLoad) => {
      const { signal, isCurrent } = proposalGuard.begin();
      setProposalsLoading(true);
      try {
        const res = await getAutomodProposals(statusToLoad, { signal });
        if (!isCurrent()) return;
        applyProposalsPayload(res, statusToLoad);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        toast.error(err.message || 'Failed to load rule suggestions.');
      } finally {
        if (isCurrent()) setProposalsLoading(false);
      }
    },
    [applyProposalsPayload, proposalGuard, toast]
  );

  const loadAll = useCallback(async () => {
    const { signal, isCurrent } = loadGuard.begin();
    const activeProposalStatus = proposalStatusRef.current;
    setLoading(true);
    try {
      if (canModerate) {
        const [raidRes, rulesRes, tiersRes, proposalsRes] = await Promise.all([
          apiFetch('/api/moderation/raid-mode', { signal }),
          apiFetch('/api/automod/rules', { signal }),
          apiFetch('/api/moderation/escalation', { signal }),
          getAutomodProposals(activeProposalStatus, { signal }),
        ]);
        if (!isCurrent()) return;
        const loadedRules = rulesRes.rules || [];
        setRaidMode(raidRes);
        setRules(loadedRules);
        setTiers(tiersRes.tiers || []);
        applyProposalsPayload(proposalsRes, activeProposalStatus, loadedRules);
      } else {
        const proposalsRes = await getAutomodProposals(activeProposalStatus, { signal });
        if (!isCurrent()) return;
        applyProposalsPayload(proposalsRes, activeProposalStatus);
      }
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message || 'Failed to load Automod & Raid Shield data.');
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [applyProposalsPayload, canModerate, loadGuard, toast]);

  useEffect(() => {
    loadAll();
  }, [loadAll]);

  const handleProposalStatusChange = (nextStatus) => {
    proposalStatusRef.current = nextStatus;
    setProposalStatus(nextStatus);
    loadProposals(nextStatus);
  };

  const openSuggestCreateModal = (draft = null) => {
    setProposalModal({
      open: true,
      mode: 'create_rule',
      targetRule: null,
      draft,
    });
  };

  const openSuggestPromoteModal = (targetRule = null) => {
    setProposalModal({
      open: true,
      mode: 'promote_rule',
      targetRule,
      draft: null,
    });
  };

  const closeProposalModal = () => {
    setProposalModal((prev) => ({ ...prev, open: false }));
  };

  const handleCreateProposal = async (payload) => {
    if (busy) return false;
    setBusy(true);
    try {
      await createAutomodProposal(payload);
      toast.success(
        payload.proposal_kind === 'promote_rule'
          ? 'Promotion suggestion submitted for Admin review.'
          : 'Rule suggestion submitted for Admin review.'
      );
      if (proposalStatusRef.current !== 'pending' && proposalStatusRef.current !== 'all') {
        setPendingProposalCount((c) => c + 1);
      }
      await loadAll();
      return true;
    } catch (err) {
      toast.error(err.message || 'Could not submit rule suggestion.');
      throw err;
    } finally {
      setBusy(false);
    }
  };

  const handleApproveProposal = async (proposalId, reviewNote) => {
    if (busy) return false;
    setBusy(true);
    try {
      const res = await approveAutomodProposal(proposalId, reviewNote);
      const enactedName = res?.rule?.name || `Suggestion #${proposalId}`;
      const enactedTier = res?.rule?.tier || res?.proposal?.proposed_tier || '';
      toast.success(
        enactedTier
          ? `Approved and enacted "${enactedName}" (${enactedTier} tier).`
          : `Approved suggestion #${proposalId}.`
      );
      if (proposalStatusRef.current !== 'pending' && proposalStatusRef.current !== 'all') {
        setPendingProposalCount((c) => Math.max(0, c - 1));
      }
      await loadAll();
      return true;
    } catch (err) {
      toast.error(err.message || 'Could not approve suggestion.');
      throw err;
    } finally {
      setBusy(false);
    }
  };

  const handleRejectProposal = async (proposalId, reviewNote) => {
    if (busy) return false;
    setBusy(true);
    try {
      await rejectAutomodProposal(proposalId, reviewNote);
      toast.success(`Rejected suggestion #${proposalId}.`);
      if (proposalStatusRef.current !== 'pending' && proposalStatusRef.current !== 'all') {
        setPendingProposalCount((c) => Math.max(0, c - 1));
      }
      await loadAll();
      return true;
    } catch (err) {
      toast.error(err.message || 'Could not reject suggestion.');
      throw err;
    } finally {
      setBusy(false);
    }
  };

  const handleWithdrawProposal = async (proposalId) => {
    if (busy) return false;
    setBusy(true);
    try {
      await withdrawAutomodProposal(proposalId);
      toast.success(`Withdrew suggestion #${proposalId}.`);
      if (proposalStatusRef.current !== 'pending' && proposalStatusRef.current !== 'all') {
        setPendingProposalCount((c) => Math.max(0, c - 1));
      }
      await loadAll();
      return true;
    } catch (err) {
      toast.error(err.message || 'Could not withdraw suggestion.');
      return false;
    } finally {
      setBusy(false);
    }
  };

  const handleActivateRaid = async (e) => {
    e.preventDefault();
    if (busy || !canModerate) return;
    setBusy(true);
    try {
      const res = await apiFetch('/api/moderation/raid-mode/activate', {
        method: 'POST',
        body: JSON.stringify({
          duration_minutes: Number(raidDuration),
          reason: raidReason.trim() || null,
          alert_on_join: raidAlertOnJoin,
        }),
      });
      setRaidMode(res);
      setRaidReason('');
      toast.warning(`Raid Mode activated for ${raidDuration} minutes.`);
    } catch (err) {
      toast.error(err.message || 'Could not activate Raid Mode.');
    } finally {
      setBusy(false);
    }
  };

  const handleDeactivateRaid = async () => {
    if (busy || !canModerate) return;
    setBusy(true);
    try {
      const res = await apiFetch('/api/moderation/raid-mode/deactivate', {
        method: 'POST',
        body: JSON.stringify({ reason: 'Deactivated via dashboard' }),
      });
      setRaidMode(res);
      toast.success('Raid Mode deactivated.');
    } catch (err) {
      toast.error(err.message || 'Could not deactivate Raid Mode.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveRule = async (e) => {
    e.preventDefault();
    if (busy || !canModerate) return;
    setBusy(true);
    try {
      const payload = buildRulePayloadFromForm(ruleForm, isAdmin ? null : 'shadow');
      if (ruleForm.id) {
        await apiFetch(`/api/automod/rules/${ruleForm.id}`, {
          method: 'PUT',
          body: JSON.stringify(payload),
        });
        toast.success(`Updated rule "${payload.name}".`);
      } else {
        await apiFetch('/api/automod/rules', {
          method: 'POST',
          body: JSON.stringify(payload),
        });
        toast.success(`Created rule "${payload.name}" in ${payload.tier} mode.`);
      }
      setRuleForm(EMPTY_RULE);
      await loadAll();
    } catch (err) {
      toast.error(err.message || 'Could not save automod rule.');
    } finally {
      setBusy(false);
    }
  };

  const executePromoteRule = async () => {
    if (!promoteTarget || busy || !isAdmin) return;
    const rule = promoteTarget;
    setBusy(true);
    try {
      const updated = await apiFetch(`/api/automod/rules/${rule.id}/promote`, { method: 'POST' });
      toast.success(`Promoted "${updated.name}" to ${updated.tier} tier.`);
      setPromoteTarget(null);
      await loadAll();
    } catch (err) {
      toast.error(err.message || 'Could not promote rule.');
    } finally {
      setBusy(false);
    }
  };

  const executeDeleteRule = async () => {
    if (!deleteRuleTarget || busy || !canModerate) return;
    if (!isAdmin && deleteRuleTarget.tier !== 'shadow') return;
    const rule = deleteRuleTarget;
    setBusy(true);
    try {
      await apiFetch(`/api/automod/rules/${rule.id}`, { method: 'DELETE' });
      toast.success(`Deleted rule "${rule.name}".`);
      if (ruleForm.id === rule.id) setRuleForm(EMPTY_RULE);
      setDeleteRuleTarget(null);
      await loadAll();
    } catch (err) {
      toast.error(err.message || 'Could not delete rule.');
    } finally {
      setBusy(false);
    }
  };

  const handleRunTest = async (e) => {
    e.preventDefault();
    if (busy || !canModerate) return;
    setBusy(true);
    try {
      const res = await apiFetch('/api/automod/test', {
        method: 'POST',
        body: JSON.stringify({
          content: testContent,
          mention_count: Number(testMentions) || 0,
          channel_id: testChannel || null,
          simulated_recent_messages: Number(testSimMsgs) || 1,
        }),
      });
      setTestResult(res);
    } catch (err) {
      toast.error(err.message || 'Dry-run test failed.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveTier = async (e) => {
    e.preventDefault();
    if (busy || !canModerate) return;
    setBusy(true);
    try {
      const payload = {
        track: tierForm.track,
        tier_order: Number(tierForm.tier_order),
        severity_threshold: Number(tierForm.severity_threshold),
        recommended_action: tierForm.recommended_action,
        duration_minutes: tierForm.duration_minutes ? Number(tierForm.duration_minutes) : null,
        label: tierForm.label.trim(),
      };
      if (tierForm.id) {
        await apiFetch(`/api/moderation/escalation/${tierForm.id}`, {
          method: 'PUT',
          body: JSON.stringify(payload),
        });
        toast.success(`Updated escalation tier "${payload.label}".`);
      } else {
        await apiFetch('/api/moderation/escalation', {
          method: 'POST',
          body: JSON.stringify(payload),
        });
        toast.success(`Added escalation tier "${payload.label}".`);
      }
      setTierForm(EMPTY_TIER);
      await loadAll();
    } catch (err) {
      toast.error(err.message || 'Could not save escalation tier.');
    } finally {
      setBusy(false);
    }
  };

  const executeDeleteTier = async () => {
    if (!deleteTierTarget || busy || !canModerate) return;
    const tier = deleteTierTarget;
    setBusy(true);
    try {
      await apiFetch(`/api/moderation/escalation/${tier.id}`, { method: 'DELETE' });
      toast.success(`Removed tier "${tier.label}".`);
      if (tierForm.id === tier.id) setTierForm(EMPTY_TIER);
      setDeleteTierTarget(null);
      await loadAll();
    } catch (err) {
      toast.error(err.message || 'Could not delete escalation tier.');
    } finally {
      setBusy(false);
    }
  };

  const raidActive = Boolean(canModerate && raidMode?.active);
  const promotableEligibleRules = useMemo(
    () => (eligibleRules.length > 0 ? eligibleRules : rules).filter((r) => r.tier !== 'enforce'),
    [eligibleRules, rules]
  );

  const stats = useMemo(() => {
    let enabledCount = 0;
    let enforceCount = 0;
    let totalHits = 0;
    for (const r of rules) {
      if (r.enabled) {
        enabledCount += 1;
        if (r.tier === 'enforce') enforceCount += 1;
      }
      totalHits += Number(r.hit_count) || 0;
    }
    return {
      totalRules: rules.length,
      enabledCount,
      enforceCount,
      totalHits,
      totalTiers: tiers.length,
      promotableCount: promotableEligibleRules.length,
    };
  }, [rules, tiers, promotableEligibleRules.length]);

  const ribbonMetrics = useMemo(() => {
    if (!canModerate) {
      return [
        {
          id: 'proposals',
          label: 'Pending Suggestions',
          value: formatNumber(pendingProposalCount),
          tone: pendingProposalCount > 0 ? 'warning' : 'neutral',
        },
        {
          id: 'promotable',
          label: 'Promotable Rules',
          value: formatNumber(stats.promotableCount),
          tone: stats.promotableCount > 0 ? 'accent' : 'neutral',
        },
      ];
    }
    return [
      {
        id: 'raid',
        label: 'Raid Mode',
        value: raidActive ? 'ACTIVE' : 'Standby',
        tone: raidActive ? 'danger' : 'success',
      },
      {
        id: 'rules',
        label: 'Enabled Rules',
        value: `${formatNumber(stats.enabledCount)}/${formatNumber(stats.totalRules)}`,
        tone: stats.enabledCount > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'proposals',
        label: 'Pending Suggestions',
        value: formatNumber(pendingProposalCount),
        tone: pendingProposalCount > 0 ? 'warning' : 'neutral',
      },
      {
        id: 'tiers',
        label: 'Ladder Tiers',
        value: formatNumber(stats.totalTiers),
        tone: 'neutral',
      },
    ];
  }, [canModerate, pendingProposalCount, raidActive, stats]);

  const automodTabs = useMemo(() => {
    if (!canModerate) {
      return [
        {
          id: 'proposals',
          label: 'Rule Suggestions',
          count: pendingProposalCount,
          urgent: false,
        },
      ];
    }
    return [
      { id: 'rules', label: 'Automod Rules', count: rules.length, urgent: false },
      {
        id: 'proposals',
        label: 'Rule Suggestions',
        count: pendingProposalCount,
        urgent: isAdmin && pendingProposalCount > 0,
      },
      { id: 'tester', label: 'Live Rule Tester', count: null, urgent: false },
      { id: 'escalation', label: 'Escalation Ladder', count: tiers.length, urgent: false },
    ];
  }, [canModerate, isAdmin, pendingProposalCount, rules.length, tiers.length]);

  const builderEnforceHint =
    isAdmin && ruleForm.tier === 'enforce' ? enforcePermissionHint(ruleForm.action) : null;
  const promoteEnforceHint =
    promoteTarget?.tier === 'soft' ? enforcePermissionHint(promoteTarget?.action) : null;

  const focusRaidControls = () => {
    raidSectionRef.current?.scrollIntoView({ behavior: 'auto', block: 'nearest' });
    const firstControl = raidSectionRef.current?.querySelector('input, button');
    if (firstControl && typeof firstControl.focus === 'function') {
      firstControl.focus();
    }
  };

  return (
    <PageGuideLayout
      pageKey="automod"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Automod & Raid Shield"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {raidActive && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleDeactivateRaid}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                >
                  End Raid Mode
                </button>
              )}
              <button
                type="button"
                onClick={loadAll}
                disabled={loading}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <div className="space-y-5">
        {/* Synthesis Dispatch Header + Integrated Raid Mode Strip */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section
            aria-label="Automod and Raid Shield summary"
            className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card"
          >
            <div className="lg:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
              <div>
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.14em] text-accent-ink">
                  STAFF OPERATIONS / SAFETY &amp; AUTOMOD
                </p>
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink mt-1">
                  Automod &amp; Raid Shield
                </h1>
                <p className="text-sm text-ink-secondary mt-1 max-w-md leading-relaxed">
                  {canModerate
                    ? 'Configure anti-evasion automod rules with shadow, soft, and enforce rollout, review staff rule suggestions, tune escalation ladders, and activate timed Raid Mode.'
                    : 'Suggest new Automod rules or tier promotions for Administrators to review and enact.'}
                </p>
              </div>
            </div>

            {canModerate ? (
              <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                {[
                  {
                    id: 'raid',
                    label: 'Raid Shield',
                    value: raidActive ? 'ACTIVE' : 'Clear',
                    hint: raidActive ? 'Emergency active' : 'Normal ops',
                    toneClass: raidActive ? 'text-clay-ink' : 'text-sage-ink',
                    active: raidActive,
                    onClick: focusRaidControls,
                  },
                  {
                    id: 'rules',
                    label: 'Automod Rules',
                    value: formatNumber(stats.totalRules),
                    hint: `${formatNumber(stats.enabledCount)} enabled`,
                    toneClass: stats.enforceCount > 0 ? 'text-accent-ink' : 'text-ink-muted',
                    active: tab === 'rules',
                    onClick: () => setTab('rules'),
                  },
                  {
                    id: 'proposals',
                    label: 'Rule Suggestions',
                    value: formatNumber(pendingProposalCount),
                    hint: isAdmin ? 'Pending review' : 'Admin queue',
                    toneClass: pendingProposalCount > 0 ? 'text-ochre-ink' : 'text-ink-muted',
                    active: tab === 'proposals',
                    onClick: () => setTab('proposals'),
                  },
                  {
                    id: 'escalation',
                    label: 'Escalation Tiers',
                    value: formatNumber(stats.totalTiers),
                    hint: 'Content & Conduct',
                    toneClass: stats.totalTiers > 0 ? 'text-sage-ink' : 'text-ink-muted',
                    active: tab === 'escalation',
                    onClick: () => setTab('escalation'),
                  },
                ].map((cell) => (
                  <button
                    key={cell.id}
                    type="button"
                    onClick={cell.onClick}
                    className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                      cell.active
                        ? cell.id === 'raid' && raidActive
                          ? 'bg-clay-bg'
                          : 'bg-accent-soft/75'
                        : 'hover:bg-hover/70'
                    }`}
                  >
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      {cell.label}
                    </span>
                    <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                      {cell.value}
                    </span>
                    <span className={`text-xs font-medium ${cell.toneClass}`}>{cell.hint}</span>
                  </button>
                ))}
              </div>
            ) : (
              <div className="lg:col-span-7 grid grid-cols-2 divide-x divide-line bg-inset/25">
                {[
                  {
                    id: 'proposals',
                    label: 'Pending Suggestions',
                    value: formatNumber(pendingProposalCount),
                    hint: 'In Admin review queue',
                    toneClass: pendingProposalCount > 0 ? 'text-ochre-ink' : 'text-ink-muted',
                    active: true,
                    onClick: () => setTab('proposals'),
                  },
                  {
                    id: 'promotable',
                    label: 'Promotable Rules',
                    value: formatNumber(stats.promotableCount),
                    hint:
                      stats.promotableCount > 0
                        ? 'Suggest promotion'
                        : 'No shadow or soft rules',
                    toneClass: stats.promotableCount > 0 ? 'text-accent-ink' : 'text-ink-muted',
                    active: false,
                    onClick: () => {
                      if (stats.promotableCount > 0) {
                        openSuggestPromoteModal(null);
                      }
                    },
                  },
                ].map((cell) => (
                  <button
                    key={cell.id}
                    type="button"
                    onClick={cell.onClick}
                    className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                      cell.active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                    }`}
                  >
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      {cell.label}
                    </span>
                    <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                      {cell.value}
                    </span>
                    <span className={`text-xs font-medium ${cell.toneClass}`}>{cell.hint}</span>
                  </button>
                ))}
              </div>
            )}
          </section>

          {/* Raid Mode Banner & Controls (Moderators & Admins only) */}
          {canModerate && (
            <section
              ref={raidSectionRef}
              aria-label="Raid Mode controls"
              className={`p-5 space-y-4 ${raidActive ? 'bg-clay-bg' : 'bg-inset/35'}`}
            >
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-3 min-w-0">
                <ShieldExclamationIcon
                  className={`h-6 w-6 shrink-0 ${raidActive ? 'text-clay-ink' : 'text-sage-ink'}`}
                  aria-hidden="true"
                />
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="font-display text-sm font-bold text-ink">
                      {raidActive ? 'Raid Mode is ACTIVE' : 'Raid Mode is Inactive'}
                    </h2>
                    <span
                      className={`px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold uppercase tracking-wide border ${
                        raidActive
                          ? 'bg-clay-fill text-on-accent border-clay-border'
                          : 'bg-sage-bg text-sage-ink border-sage-border'
                      }`}
                    >
                      {raidActive ? 'Emergency' : 'Standby'}
                    </span>
                  </div>
                  <p className="text-xs text-ink-secondary mt-0.5">
                    {raidActive ? (
                      <>
                        Auto-expires <TimeDisplay value={raidMode.expires_at} mode="local" /> ·{' '}
                        {raidMode.reason || 'Emergency protection'}
                      </>
                    ) : (
                      'Normal server operations. Activate timed Raid Mode during coordinated spam or join floods.'
                    )}
                  </p>
                </div>
              </div>
              {raidActive && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleDeactivateRaid}
                  className="wlm-pressable rounded-lg bg-sage-fill hover:opacity-90 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-on-accent"
                >
                  End Raid Mode Early
                </button>
              )}
            </div>

            {!raidActive && (
              <form onSubmit={handleActivateRaid} className="grid grid-cols-1 md:grid-cols-4 gap-3 items-end">
                <div>
                  <label htmlFor={`${fieldId}-raid-dur`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Duration (minutes)
                  </label>
                  <input
                    id={`${fieldId}-raid-dur`}
                    type="number"
                    min={5}
                    max={360}
                    value={raidDuration}
                    onChange={(e) => setRaidDuration(e.target.value)}
                    className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
                <div className="md:col-span-2">
                  <label htmlFor={`${fieldId}-raid-reason`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Reason (logged to #mod-log)
                  </label>
                  <input
                    id={`${fieldId}-raid-reason`}
                    type="text"
                    maxLength={300}
                    value={raidReason}
                    onChange={(e) => setRaidReason(e.target.value)}
                    placeholder="e.g. Sudden wave of newly-created spam accounts"
                    className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                  />
                </div>
                <div className="flex flex-col gap-2">
                  <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer select-none">
                    <input
                      type="checkbox"
                      checked={raidAlertOnJoin}
                      onChange={(e) => setRaidAlertOnJoin(e.target.checked)}
                      className="rounded border-line bg-card accent-clay-fill"
                    />
                    Alert on new joins
                  </label>
                  <button
                    type="submit"
                    disabled={busy}
                    className="wlm-pressable rounded-lg bg-clay-fill hover:opacity-90 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-on-accent"
                  >
                    Activate Raid Mode
                  </button>
                </div>
              </form>
            )}
            </section>
          )}
        </div>

        {/* Architectural Hairline Tab Strip */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Automod sections"
        >
          {automodTabs.map((t, idx) => {
            const selected = tab === t.id;
            return (
              <button
                key={t.id}
                id={`${fieldId}-tab-${t.id}`}
                ref={(el) => {
                  tabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`${fieldId}-panel-${t.id}`}
                tabIndex={selected ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(e, automodTabs, idx, (next) => setTab(next.id), tabRefs)
                }
                onClick={() => setTab(t.id)}
                className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <span>{t.label}</span>
                {t.count !== null && (
                  <span
                    className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                      t.urgent
                        ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                        : selected
                          ? 'bg-accent-soft text-accent-ink'
                          : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {formatNumber(t.count)}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {/* Tab 1: Automod Rules (Moderators & Admins only) */}
        {canModerate && tab === 'rules' && (
          <div
            id={`${fieldId}-panel-rules`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-rules`}
            className="wlm-ledger rounded-xl overflow-hidden grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line"
          >
            <form
              onSubmit={handleSaveRule}
              className="lg:col-span-5 bg-card p-5 space-y-3.5"
            >
              <div className="border-b border-line pb-3">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-ink-muted">
                  RULE BUILDER
                </p>
                <h3 className="font-display text-sm font-bold text-ink flex items-center gap-1.5 mt-0.5">
                  <PlusIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                  {ruleForm.id
                    ? `Edit Rule #${ruleForm.id}`
                    : isAdmin
                      ? 'Create Automod Rule'
                      : 'Create Shadow Rule'}
                </h3>
                {!isAdmin && (
                  <p className="text-xs text-ink-muted mt-1 leading-relaxed">
                    Moderators manage Shadow (log-only) rules directly. To propose a Soft or Enforce
                    rule, use Suggest Rule for Admins.
                  </p>
                )}
              </div>

              <div>
                <label htmlFor={`${fieldId}-rule-name`} className="block text-xs font-medium text-ink-secondary mb-1">
                  Rule Name
                </label>
                <input
                  id={`${fieldId}-rule-name`}
                  type="text"
                  required
                  maxLength={80}
                  value={ruleForm.name}
                  onChange={(e) => setRuleForm((p) => ({ ...p, name: e.target.value }))}
                  placeholder="e.g. Scam Nitro Link Blocker"
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                />
              </div>

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-rule-type`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Rule Type
                  </label>
                  <select
                    id={`${fieldId}-rule-type`}
                    value={ruleForm.rule_type}
                    onChange={(e) => setRuleForm((p) => ({ ...p, rule_type: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                  >
                    <option value="keyword">Keyword / Phrase</option>
                    <option value="regex">Regex (linear-time)</option>
                    <option value="spam_rate">Spam Rate</option>
                    <option value="mention_limit">Mention Limit</option>
                    <option value="link_filter">Link Domain Filter</option>
                  </select>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-rule-tier`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Rollout Tier
                  </label>
                  <select
                    id={`${fieldId}-rule-tier`}
                    value={isAdmin ? ruleForm.tier : 'shadow'}
                    disabled={!isAdmin}
                    onChange={(e) => setRuleForm((p) => ({ ...p, tier: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink disabled:opacity-75"
                  >
                    <option value="shadow">Shadow (log only)</option>
                    {isAdmin && <option value="soft">Soft (delete + DM)</option>}
                    {isAdmin && <option value="enforce">Enforce (delete + action)</option>}
                  </select>
                </div>
              </div>

              {(ruleForm.rule_type === 'keyword' ||
                ruleForm.rule_type === 'regex' ||
                ruleForm.rule_type === 'link_filter') && (
                <div>
                  <label htmlFor={`${fieldId}-rule-pattern`} className="block text-xs font-medium text-ink-secondary mb-1">
                    {ruleForm.rule_type === 'regex'
                      ? 'Regex Pattern (max 200 chars)'
                      : ruleForm.rule_type === 'link_filter'
                        ? 'Domains (comma or newline separated)'
                        : 'Keywords / Phrases (comma or newline separated)'}
                  </label>
                  <textarea
                    id={`${fieldId}-rule-pattern`}
                    rows={2}
                    required
                    value={ruleForm.pattern}
                    onChange={(e) => setRuleForm((p) => ({ ...p, pattern: e.target.value }))}
                    placeholder={
                      ruleForm.rule_type === 'regex'
                        ? 'free\\s+nitro|discord\\.gift'
                        : ruleForm.rule_type === 'link_filter'
                          ? 'discord.gg, bit.ly'
                          : 'scam, phishing phrase'
                    }
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted font-mono"
                  />
                </div>
              )}

              {ruleForm.rule_type === 'link_filter' && (
                <div>
                  <label htmlFor={`${fieldId}-link-mode`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Link Filter Mode
                  </label>
                  <select
                    id={`${fieldId}-link-mode`}
                    value={ruleForm.link_mode}
                    onChange={(e) => setRuleForm((p) => ({ ...p, link_mode: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                  >
                    <option value="blocklist">Blocklist (block listed domains)</option>
                    <option value="allowlist">Allowlist (block all links except listed)</option>
                  </select>
                </div>
              )}

              {ruleForm.rule_type === 'spam_rate' && (
                <div className="grid grid-cols-2 gap-3">
                  <div>
                    <label htmlFor={`${fieldId}-max-msgs`} className="block text-xs font-medium text-ink-secondary mb-1">
                      Max Messages
                    </label>
                    <input
                      id={`${fieldId}-max-msgs`}
                      type="number"
                      min={2}
                      max={50}
                      value={ruleForm.max_messages}
                      onChange={(e) => setRuleForm((p) => ({ ...p, max_messages: e.target.value }))}
                      className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                    />
                  </div>
                  <div>
                    <label htmlFor={`${fieldId}-win-secs`} className="block text-xs font-medium text-ink-secondary mb-1">
                      Window (seconds)
                    </label>
                    <input
                      id={`${fieldId}-win-secs`}
                      type="number"
                      min={2}
                      max={300}
                      value={ruleForm.window_seconds}
                      onChange={(e) =>
                        setRuleForm((p) => ({ ...p, window_seconds: e.target.value }))
                      }
                      className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                    />
                  </div>
                </div>
              )}

              {ruleForm.rule_type === 'mention_limit' && (
                <div>
                  <label htmlFor={`${fieldId}-max-mentions`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Max Mentions per Message
                  </label>
                  <input
                    id={`${fieldId}-max-mentions`}
                    type="number"
                    min={1}
                    max={50}
                    value={ruleForm.max_mentions}
                    onChange={(e) => setRuleForm((p) => ({ ...p, max_mentions: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
              )}

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-enforce-action`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Enforce Action
                  </label>
                  <select
                    id={`${fieldId}-enforce-action`}
                    value={ruleForm.action}
                    onChange={(e) => setRuleForm((p) => ({ ...p, action: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                  >
                    <option value="warn">Formal Warning</option>
                    <option value="timeout">Timeout</option>
                    <option value="kick">Kick</option>
                    <option value="ban">Ban</option>
                  </select>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-esc-track`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Escalation Track
                  </label>
                  <select
                    id={`${fieldId}-esc-track`}
                    value={ruleForm.track}
                    onChange={(e) => setRuleForm((p) => ({ ...p, track: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                  >
                    <option value="content">Content (90d)</option>
                    <option value="conduct">Conduct (180d)</option>
                  </select>
                </div>
              </div>

              {ruleForm.action === 'timeout' && (
                <div>
                  <label htmlFor={`${fieldId}-timeout-dur`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Timeout Duration (minutes)
                  </label>
                  <input
                    id={`${fieldId}-timeout-dur`}
                    type="number"
                    min={1}
                    max={40320}
                    value={ruleForm.action_duration_minutes}
                    onChange={(e) =>
                      setRuleForm((p) => ({ ...p, action_duration_minutes: e.target.value }))
                    }
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
              )}

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-exempt-ch`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Exempt Channels
                  </label>
                  <select
                    id={`${fieldId}-exempt-ch`}
                    multiple
                    size={3}
                    value={ruleForm.exempt_channel_ids}
                    onChange={(e) =>
                      setRuleForm((p) => ({
                        ...p,
                        exempt_channel_ids: Array.from(e.target.selectedOptions, (o) => o.value),
                      }))
                    }
                    className="w-full rounded-lg bg-canvas border border-line px-2 py-1 text-xs text-ink"
                  >
                    {textChannels.map((c) => (
                      <option key={c.id} value={c.id}>
                        #{c.name}
                      </option>
                    ))}
                  </select>
                  <p className="text-[11px] text-ink-muted mt-1">
                    Hold Ctrl/Cmd to pick multiple ({ruleForm.exempt_channel_ids.length} selected)
                  </p>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-exempt-roles`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Exempt Roles
                  </label>
                  <select
                    id={`${fieldId}-exempt-roles`}
                    multiple
                    size={3}
                    value={ruleForm.exempt_role_ids}
                    onChange={(e) =>
                      setRuleForm((p) => ({
                        ...p,
                        exempt_role_ids: Array.from(e.target.selectedOptions, (o) => o.value),
                      }))
                    }
                    className="w-full rounded-lg bg-canvas border border-line px-2 py-1 text-xs text-ink"
                  >
                    {roles.map((r) => (
                      <option key={r.id} value={r.id}>
                        @{r.name}
                      </option>
                    ))}
                  </select>
                  <p className="text-[11px] text-ink-muted mt-1">
                    Hold Ctrl/Cmd to pick multiple ({ruleForm.exempt_role_ids.length} selected)
                  </p>
                </div>
              </div>

              <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer select-none">
                <input
                  type="checkbox"
                  checked={ruleForm.enabled}
                  onChange={(e) => setRuleForm((p) => ({ ...p, enabled: e.target.checked }))}
                  className="rounded border-line bg-card accent-accent"
                />
                Rule enabled
              </label>

              {builderEnforceHint && (
                <div className="rounded-xl bg-ochre-bg border border-ochre-border px-3 py-2 text-xs text-ochre-ink flex items-start gap-2">
                  <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <span>{builderEnforceHint}</span>
                </div>
              )}

              <div className="flex flex-wrap gap-2 pt-1">
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-4 py-2 text-xs font-semibold text-on-accent"
                >
                  {busy
                    ? 'Saving...'
                    : ruleForm.id
                      ? 'Update Rule'
                      : isAdmin
                        ? 'Create Rule'
                        : 'Create Shadow Rule'}
                </button>
                {!isAdmin && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => openSuggestCreateModal(ruleForm)}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-canvas hover:bg-hover border border-line disabled:opacity-50 px-3 py-2 text-xs font-semibold text-ink"
                  >
                    <LightBulbIcon className="h-3.5 w-3.5 text-accent-ink" aria-hidden="true" />
                    Suggest Rule for Admins
                  </button>
                )}
                {ruleForm.id && (
                  <button
                    type="button"
                    onClick={() => setRuleForm(EMPTY_RULE)}
                    className="wlm-pressable rounded-lg bg-canvas hover:bg-hover border border-line px-3 py-2 text-xs font-semibold text-ink"
                  >
                    Cancel
                  </button>
                )}
              </div>
            </form>

            <div className="lg:col-span-7 bg-card flex flex-col">
              <div className="px-5 py-3.5 bg-inset/40 border-b border-line flex flex-wrap items-center justify-between gap-2">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Configured Automod Rules
                </span>
                <div className="flex items-center gap-2.5">
                  <span className="font-mono text-xs text-ink-muted tabular-nums">
                    {formatNumber(stats.enabledCount)} active / {formatNumber(rules.length)} total
                  </span>
                </div>
              </div>

              {rules.length === 0 ? (
                <p className="p-8 text-center text-sm text-ink-muted">
                  No automod rules yet. Start new rules in <strong className="text-ink">Shadow</strong> mode, verify hits in{' '}
                  <code className="font-mono text-accent-ink">#mod-log</code>, and{' '}
                  {isAdmin
                    ? 'promote to Soft or Enforce when confident.'
                    : 'suggest a promotion for Admins when confident.'}
                </p>
              ) : (
                <div className="divide-y divide-line">
                  {rules.map((r) => {
                    const canDirectEdit = isAdmin || r.tier === 'shadow';
                    return (
                      <div
                        key={r.id}
                        className="px-5 py-4 flex flex-wrap items-start justify-between gap-3 hover:bg-hover/50 transition-colors"
                      >
                        <div className="space-y-1 min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <p className="text-sm font-semibold text-ink">{r.name}</p>
                            <span
                              className={`rounded-md border px-2 py-0.5 font-mono text-[11px] font-semibold uppercase tracking-wide ${
                                TIER_BADGES[r.tier] || 'bg-inset text-ink-secondary border-line'
                              }`}
                            >
                              {r.tier}
                            </span>
                            <span className="rounded-md bg-inset border border-line px-2 py-0.5 font-mono text-[11px] text-ink-secondary">
                              {RULE_TYPE_LABELS[r.rule_type] || r.rule_type}
                            </span>
                            {!r.enabled && (
                              <span className="rounded-md bg-canvas border border-line px-2 py-0.5 font-mono text-[11px] text-ink-muted">
                                Paused
                              </span>
                            )}
                          </div>
                          <p
                            className={`text-xs text-ink-secondary break-all ${
                              r.rule_type === 'regex' || r.rule_type === 'keyword' ? 'font-mono' : ''
                            }`}
                          >
                            {formatRuleSummary(r)}
                          </p>
                          <p className="text-xs text-ink-muted">
                            Action: <strong className="text-ink">{r.action}</strong>
                            {r.action_duration_minutes ? ` (${r.action_duration_minutes}m)` : ''} · Track:{' '}
                            <span className="capitalize">{r.track}</span> · Hits:{' '}
                            <strong className="font-mono text-ink tabular-nums">{formatNumber(r.hit_count)}</strong>
                            {r.last_triggered_at && (
                              <>
                                {' '}
                                (last <TimeDisplay value={r.last_triggered_at} />)
                              </>
                            )}
                          </p>
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                          {r.tier !== 'enforce' && isAdmin && (
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => setPromoteTarget(r)}
                              title={`Promote from ${r.tier} to ${r.tier === 'shadow' ? 'soft' : 'enforce'}`}
                              className="wlm-pressable inline-flex items-center gap-1 rounded-lg bg-ochre-fill hover:opacity-90 disabled:opacity-50 px-2.5 py-1.5 text-xs font-semibold text-on-accent"
                            >
                              <ArrowTrendingUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Promote
                            </button>
                          )}
                          {r.tier !== 'enforce' && !isAdmin && (
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => openSuggestPromoteModal(r)}
                              title={`Suggest promoting ${r.name} for Admin review`}
                              className="wlm-pressable inline-flex items-center gap-1 rounded-lg bg-accent-soft hover:bg-accent-soft-hover border border-accent-border disabled:opacity-50 px-2.5 py-1.5 text-xs font-semibold text-accent-ink"
                            >
                              <ArrowTrendingUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Suggest Promotion
                            </button>
                          )}
                          {canDirectEdit ? (
                            <>
                              <button
                                type="button"
                                onClick={() =>
                                  setRuleForm({
                                    id: r.id,
                                    name: r.name,
                                    rule_type: r.rule_type,
                                    pattern: r.pattern || '',
                                    tier: r.tier,
                                    action: r.action,
                                    action_duration_minutes: r.action_duration_minutes
                                      ? String(r.action_duration_minutes)
                                      : '10',
                                    track: r.track,
                                    max_messages: String(r.config?.max_messages ?? 5),
                                    window_seconds: String(r.config?.window_seconds ?? 10),
                                    max_mentions: String(r.config?.max_mentions ?? 5),
                                    link_mode: r.config?.mode || 'blocklist',
                                    exempt_channel_ids: r.exempt_channel_ids || [],
                                    exempt_role_ids: r.exempt_role_ids || [],
                                    enabled: r.enabled,
                                  })
                                }
                                className="wlm-pressable p-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink-secondary hover:text-ink"
                                title="Edit rule"
                                aria-label={`Edit rule ${r.name}`}
                              >
                                <PencilSquareIcon className="h-4 w-4" aria-hidden="true" />
                              </button>
                              <button
                                type="button"
                                disabled={busy}
                                onClick={() => setDeleteRuleTarget(r)}
                                className="wlm-pressable p-1.5 rounded-lg bg-clay-bg hover:opacity-90 border border-clay-border text-clay-ink disabled:opacity-50"
                                title="Delete rule"
                                aria-label={`Delete rule ${r.name}`}
                              >
                                <TrashIcon className="h-4 w-4" aria-hidden="true" />
                              </button>
                            </>
                          ) : (
                            <span
                              className="inline-flex items-center gap-1 rounded-md bg-inset border border-line px-2 py-1 font-mono text-[11px] text-ink-muted"
                              title="Only Administrators can edit or delete Soft and Enforce rules."
                            >
                              <LockClosedIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Admin only
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        {/* Rule Suggestions Tab (Welcome Wagon, Moderators, & Admins) */}
        {tab === 'proposals' && (
          <AutomodProposalsTab
            panelId={`${fieldId}-panel-proposals`}
            labelledBy={`${fieldId}-tab-proposals`}
            proposals={proposals}
            eligibleRules={eligibleRules.length > 0 ? eligibleRules : rules}
            statusFilter={proposalStatus}
            onStatusFilterChange={handleProposalStatusChange}
            isAdmin={isAdmin}
            isWelcomeWagonOnly={isWelcomeWagonOnly}
            currentUserId={currentUserId}
            busy={busy}
            loading={loading || proposalsLoading}
            onOpenSuggestCreate={() => openSuggestCreateModal(null)}
            onOpenSuggestPromote={openSuggestPromoteModal}
            onApprove={handleApproveProposal}
            onReject={handleRejectProposal}
            onWithdraw={handleWithdrawProposal}
          />
        )}

        {/* Tab 2: Live Dry-Run Tester (Moderators & Admins only) */}
        {canModerate && tab === 'tester' && (
          <div
            id={`${fieldId}-panel-tester`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-tester`}
            className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
          >
            <div className="bg-inset/40 px-5 py-3.5 flex items-center gap-2">
              <BeakerIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
              <h3 className="font-display text-sm font-bold text-ink">
                Dry-Run Message Against Enabled Rules
              </h3>
            </div>

            <form onSubmit={handleRunTest} className="bg-card p-5 space-y-4">
              <textarea
                aria-label="Sample message for dry-run check"
                rows={3}
                value={testContent}
                onChange={(e) => setTestContent(e.target.value)}
                placeholder="Paste a sample message (including Unicode homoglyphs, spaced-out letters, or links)..."
                className="w-full rounded-lg bg-canvas border border-line px-3.5 py-2.5 text-sm text-ink placeholder:text-ink-muted"
              />
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-test-mentions`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Simulated Mentions
                  </label>
                  <input
                    id={`${fieldId}-test-mentions`}
                    type="number"
                    min={0}
                    max={100}
                    value={testMentions}
                    onChange={(e) => setTestMentions(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
                <div>
                  <label htmlFor={`${fieldId}-test-msgs`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Simulated Recent Messages
                  </label>
                  <input
                    id={`${fieldId}-test-msgs`}
                    type="number"
                    min={1}
                    max={100}
                    value={testSimMsgs}
                    onChange={(e) => setTestSimMsgs(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
                <div>
                  <label htmlFor={`${fieldId}-test-ch`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Channel (tests exemptions)
                  </label>
                  <select
                    id={`${fieldId}-test-ch`}
                    value={testChannel}
                    onChange={(e) => setTestChannel(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink"
                  >
                    <option value="">Any non-exempt channel</option>
                    {textChannels.map((c) => (
                      <option key={c.id} value={c.id}>
                        #{c.name}
                      </option>
                    ))}
                  </select>
                </div>
              </div>
              <button
                type="submit"
                disabled={busy}
                className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-4 py-2 text-xs font-semibold text-on-accent"
              >
                {busy ? 'Testing...' : 'Run Dry-Run Check'}
              </button>
            </form>

            {testResult && (
              <div className="divide-y divide-line">
                <div className="bg-inset/40 px-5 py-3.5 text-xs space-y-1.5">
                  <p className="text-ink-muted">
                    Normalized text:{' '}
                    <code className="font-mono text-accent-ink break-all">
                      {testResult.normalized.normalized || '(empty)'}
                    </code>
                  </p>
                  <p className="text-ink-muted">
                    Space-collapsed:{' '}
                    <code className="font-mono text-accent-ink break-all">
                      {testResult.normalized.collapsed || '(empty)'}
                    </code>
                  </p>
                </div>

                {testResult.matches.length === 0 ? (
                  <p className="bg-card px-5 py-4 text-sm font-medium text-sage-ink">
                    No enabled rules matched this message.
                  </p>
                ) : (
                  <div className="divide-y divide-line bg-card">
                    {testResult.matches.map((m) => (
                      <div
                        key={m.rule_id}
                        className="px-5 py-3.5 bg-ochre-bg/55 flex flex-wrap items-center justify-between gap-3 text-xs"
                      >
                        <div className="min-w-0">
                          <p className="font-semibold text-ochre-ink flex items-center gap-1.5">
                            <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                            <span>
                              {m.rule_name} ({m.rule_type})
                            </span>
                          </p>
                          <p className="text-ink-secondary mt-0.5">{m.matched_detail}</p>
                        </div>
                        <span className="rounded-md bg-card border border-ochre-border px-2.5 py-0.5 font-mono uppercase font-semibold text-ochre-ink shrink-0">
                          {m.tier} → {m.action}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {/* Tab 3: Advisory Escalation Ladder (Moderators & Admins only) */}
        {canModerate && tab === 'escalation' && (
          <div
            id={`${fieldId}-panel-escalation`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-escalation`}
            className="wlm-ledger rounded-xl overflow-hidden grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line"
          >
            <form
              onSubmit={handleSaveTier}
              className="lg:col-span-5 bg-card p-5 space-y-3.5"
            >
              <div className="border-b border-line pb-3 space-y-1">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-ink-muted">
                  LADDER CONFIGURATION
                </p>
                <h3 className="font-display text-sm font-bold text-ink">
                  {tierForm.id ? `Edit Tier #${tierForm.id}` : 'Add Escalation Tier'}
                </h3>
                <p className="text-xs text-ink-muted leading-relaxed">
                  Advisory thresholds help staff stay consistent. Content track decays over 90 days; Conduct track decays over 180 days (full weight for 30 days, 50% thereafter).
                </p>
              </div>

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-tier-track`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Track
                  </label>
                  <select
                    id={`${fieldId}-tier-track`}
                    value={tierForm.track}
                    onChange={(e) => setTierForm((p) => ({ ...p, track: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                  >
                    <option value="content">Content (90d)</option>
                    <option value="conduct">Conduct (180d)</option>
                  </select>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-tier-order`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Tier Order
                  </label>
                  <input
                    id={`${fieldId}-tier-order`}
                    type="number"
                    min={1}
                    max={50}
                    required
                    value={tierForm.tier_order}
                    onChange={(e) => setTierForm((p) => ({ ...p, tier_order: e.target.value }))}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
              </div>

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-tier-sev`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Severity Threshold
                  </label>
                  <input
                    id={`${fieldId}-tier-sev`}
                    type="number"
                    step="0.5"
                    min="0.5"
                    max="1000"
                    required
                    value={tierForm.severity_threshold}
                    onChange={(e) =>
                      setTierForm((p) => ({ ...p, severity_threshold: e.target.value }))
                    }
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                  />
                </div>
                <div>
                  <label htmlFor={`${fieldId}-tier-action`} className="block text-xs font-medium text-ink-secondary mb-1">
                    Recommended Action
                  </label>
                  <select
                    id={`${fieldId}-tier-action`}
                    value={tierForm.recommended_action}
                    onChange={(e) =>
                      setTierForm((p) => ({ ...p, recommended_action: e.target.value }))
                    }
                    className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                  >
                    <option value="warn">Warn</option>
                    <option value="timeout">Timeout</option>
                    <option value="kick">Kick</option>
                    <option value="ban">Ban</option>
                  </select>
                </div>
              </div>

              <div>
                <label htmlFor={`${fieldId}-tier-label`} className="block text-xs font-medium text-ink-secondary mb-1">
                  Label
                </label>
                <input
                  id={`${fieldId}-tier-label`}
                  type="text"
                  required
                  maxLength={80}
                  value={tierForm.label}
                  onChange={(e) => setTierForm((p) => ({ ...p, label: e.target.value }))}
                  placeholder="e.g. Tier 2: 1-Hour Cooldown"
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                />
              </div>

              <div>
                <label htmlFor={`${fieldId}-tier-dur`} className="block text-xs font-medium text-ink-secondary mb-1">
                  Suggested Duration (minutes, optional)
                </label>
                <input
                  id={`${fieldId}-tier-dur`}
                  type="number"
                  min={1}
                  max={525600}
                  value={tierForm.duration_minutes}
                  onChange={(e) =>
                    setTierForm((p) => ({ ...p, duration_minutes: e.target.value }))
                  }
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                />
              </div>

              <div className="flex gap-2 pt-1">
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-4 py-2 text-xs font-semibold text-on-accent"
                >
                  {busy ? 'Saving...' : tierForm.id ? 'Update Tier' : 'Add Tier'}
                </button>
                {tierForm.id && (
                  <button
                    type="button"
                    onClick={() => setTierForm(EMPTY_TIER)}
                    className="wlm-pressable rounded-lg bg-canvas hover:bg-hover border border-line px-3 py-2 text-xs font-semibold text-ink"
                  >
                    Cancel
                  </button>
                )}
              </div>
            </form>

            <div className="lg:col-span-7 bg-card divide-y divide-line">
              {['content', 'conduct'].map((track) => {
                const trackTiers = tiers.filter((t) => t.track === track);
                return (
                  <div key={track}>
                    <div className="px-5 py-3 bg-inset/45 border-b border-line flex items-center justify-between gap-2">
                      <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-secondary">
                        {track === 'content'
                          ? 'Content Track (90-day decay)'
                          : 'Conduct Track (180-day decay)'}
                      </h4>
                      <span className="font-mono text-xs text-ink-muted tabular-nums">
                        {formatNumber(trackTiers.length)}{' '}
                        {trackTiers.length === 1 ? 'tier' : 'tiers'}
                      </span>
                    </div>
                    {trackTiers.length === 0 ? (
                      <p className="px-5 py-4 text-xs text-ink-muted">
                        No escalation tiers configured for the {track} track yet.
                      </p>
                    ) : (
                      <div className="divide-y divide-line">
                        {trackTiers.map((t) => (
                          <div
                            key={t.id}
                            className="px-5 py-3.5 flex items-center justify-between gap-3 text-xs hover:bg-hover/50 transition-colors"
                          >
                            <div className="min-w-0">
                              <p className="font-semibold text-ink">
                                <span className="font-mono text-ink-muted tabular-nums">
                                  #{t.tier_order}
                                </span>{' '}
                                · {t.label}
                              </p>
                              <p className="text-ink-muted mt-0.5">
                                Score ≥{' '}
                                <strong className="font-mono text-ochre-ink tabular-nums">
                                  {t.severity_threshold}
                                </strong>{' '}
                                →{' '}
                                <strong className="font-mono text-accent-ink uppercase">
                                  {t.recommended_action}
                                </strong>
                                {t.duration_minutes ? ` (${t.duration_minutes}m)` : ''}
                              </p>
                            </div>
                            <div className="flex gap-1.5 shrink-0">
                              <button
                                type="button"
                                onClick={() =>
                                  setTierForm({
                                    id: t.id,
                                    track: t.track,
                                    tier_order: String(t.tier_order),
                                    severity_threshold: String(t.severity_threshold),
                                    recommended_action: t.recommended_action,
                                    duration_minutes: t.duration_minutes
                                      ? String(t.duration_minutes)
                                      : '',
                                    label: t.label,
                                  })
                                }
                                title={`Edit escalation tier ${t.label}`}
                                aria-label={`Edit escalation tier ${t.label}`}
                                className="wlm-pressable p-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink-secondary hover:text-ink"
                              >
                                <PencilSquareIcon className="h-4 w-4" aria-hidden="true" />
                              </button>
                              <button
                                type="button"
                                disabled={busy}
                                onClick={() => setDeleteTierTarget(t)}
                                title={`Delete escalation tier ${t.label}`}
                                aria-label={`Delete escalation tier ${t.label}`}
                                className="wlm-pressable p-1.5 rounded-lg bg-clay-bg hover:opacity-90 border border-clay-border text-clay-ink disabled:opacity-50"
                              >
                                <TrashIcon className="h-4 w-4" aria-hidden="true" />
                              </button>
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </div>

      <AutomodProposalModal
        open={proposalModal.open}
        initialMode={proposalModal.mode}
        initialTargetRule={proposalModal.targetRule}
        initialDraft={proposalModal.draft}
        eligibleRules={eligibleRules.length > 0 ? eligibleRules : rules}
        textChannels={textChannels}
        roles={roles}
        allowShadowTier={isWelcomeWagonOnly}
        busy={busy}
        onClose={closeProposalModal}
        onSubmit={handleCreateProposal}
      />

      <ConfirmDialog
        open={Boolean(promoteTarget)}
        variant="warning"
        title={`Promote "${promoteTarget?.name}" to ${promoteTarget?.tier === 'shadow' ? 'Soft' : 'Enforce'} tier?`}
        description={
          promoteTarget?.tier === 'shadow'
            ? 'Promoting this rule from Shadow to Soft means matching messages will immediately be deleted and members will receive a gentle DM notice.'
            : `Promoting this rule from Soft to Enforce means matching messages will be deleted and the live "${promoteTarget?.action}" moderation action will execute automatically.${
                promoteEnforceHint ? ` ${promoteEnforceHint}` : ''
              }`
        }
        confirmLabel={`Promote to ${promoteTarget?.tier === 'shadow' ? 'Soft' : 'Enforce'}`}
        busy={busy}
        onConfirm={executePromoteRule}
        onCancel={() => setPromoteTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(deleteRuleTarget)}
        variant="danger"
        title={`Delete automod rule "${deleteRuleTarget?.name}"?`}
        description="This permanently removes this automod rule. Past moderation logs from this rule will remain intact."
        confirmLabel="Delete Rule"
        busy={busy}
        onConfirm={executeDeleteRule}
        onCancel={() => setDeleteRuleTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(deleteTierTarget)}
        variant="danger"
        title={`Delete escalation tier "${deleteTierTarget?.label}"?`}
        description="This permanently removes this advisory escalation tier from the ladder."
        confirmLabel="Delete Tier"
        busy={busy}
        onConfirm={executeDeleteTier}
        onCancel={() => setDeleteTierTarget(null)}
      />
    </PageGuideLayout>
  );
}
