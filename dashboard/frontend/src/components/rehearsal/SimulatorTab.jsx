import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowRightIcon,
  BeakerIcon,
  ChatBubbleLeftRightIcon,
  CheckCircleIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  ExclamationTriangleIcon,
  PlayIcon,
  ShieldCheckIcon,
  UserIcon,
  XCircleIcon,
} from '@heroicons/react/24/outline';
import { isAbortError, simulateRehearsalMember, simulateRehearsalSweeps } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { SANDBOX_IDS } from '../../sandbox';
import { formatNumber } from '../../utils/format';
import { MemberPicker } from '../pickers';
import { PERSONA_PRESETS, SIMULATOR_SCENARIOS } from './rehearsalUtils';

const SWEEP_POLICIES = [
  { id: 'new_joins_only', label: 'New joins only' },
  { id: 'audit_only', label: 'Audit only' },
  { id: 'enforce_all', label: 'Enforce all' },
];

const SANDBOX_PERSONA_ROLE_IDS = Object.freeze({
  newcomer_with_pronouns: [],
  newcomer_no_pronouns: [],
  veteran_no_pronouns: [SANDBOX_IDS.ROLE_MEMBER],
  staff_no_pronouns: [SANDBOX_IDS.ROLE_MODERATOR, SANDBOX_IDS.ROLE_MEMBER],
  restricted_member: [SANDBOX_IDS.ROLE_MEMBER, SANDBOX_IDS.ROLE_TIMEOUT],
});

function sampleActionBadge(action) {
  const key = String(action || '').toLowerCase();
  if (key.includes('revert') || key.includes('unapproved') || key.includes('falling')) {
    return {
      label: key.replace(/_/g, ' '),
      cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (key.includes('compliant') || key.includes('approve') || key.includes('graduat')) {
    return {
      label: key.replace(/_/g, ' '),
      cls: 'bg-sage-bg text-sage-ink border-sage-border',
    };
  }
  if (key.includes('grandfather') || key.includes('veteran') || key.includes('protect')) {
    return {
      label: key.replace(/_/g, ' '),
      cls: 'bg-sky-bg text-sky-ink border-sky-border',
    };
  }
  return {
    label: key.replace(/_/g, ' ') || 'evaluated',
    cls: 'bg-inset text-ink-secondary border-line',
  };
}

function outcomeBadgeClass(badge) {
  const text = String(badge || '').toLowerCase();
  if (text.includes('block') || text.includes('restrict')) {
    return 'bg-clay-bg text-clay-ink border-clay-border';
  }
  if (text.includes('waiting') || text.includes('move') || text.includes('grace')) {
    return 'bg-ochre-bg text-ochre-ink border-ochre-border';
  }
  if (
    text.includes('approve') ||
    text.includes('compliant') ||
    text.includes('grant') ||
    text.includes('protect') ||
    text.includes('exempt')
  ) {
    return 'bg-sage-bg text-sage-ink border-sage-border';
  }
  return 'bg-sky-bg text-sky-ink border-sky-border';
}

function SampleDiffList({ samples, mode = 'roles' }) {
  if (!Array.isArray(samples) || samples.length === 0) {
    return (
      <p className="text-xs text-ink-muted py-2">No sample member entries returned for this sweep.</p>
    );
  }
  return (
    <ul className="divide-y divide-line border border-line rounded-lg overflow-hidden bg-canvas">
      {samples.map((sample, idx) => {
        const badge = sampleActionBadge(sample.action);
        const beforeRoles = sample.before_roles || sample.current_roles || [];
        const afterRoles = sample.after_roles || [];
        return (
          <li key={sample.user_id || `${sample.display_name}-${idx}`} className="px-3 py-2.5 space-y-1.5 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 min-w-0">
                <span className="font-semibold text-ink truncate">
                  {sample.display_name || sample.username || sample.user_id}
                </span>
                {sample.username && sample.username !== sample.display_name && (
                  <span className="font-mono text-[11px] text-ink-muted truncate">
                    @{sample.username}
                  </span>
                )}
              </div>
              <span
                className={`px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold capitalize border ${badge.cls}`}
              >
                {badge.label}
              </span>
            </div>

            {mode === 'roles' ? (
              <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                <span className="text-ink-muted">Before:</span>
                {beforeRoles.length > 0 ? (
                  beforeRoles.map((r) => (
                    <span
                      key={`b-${r}`}
                      className="px-1.5 py-0.5 rounded bg-inset border border-line text-ink-secondary font-mono"
                    >
                      {r}
                    </span>
                  ))
                ) : (
                  <span className="text-ink-muted italic">None</span>
                )}
                <ArrowRightIcon className="h-3 w-3 text-ink-muted shrink-0" aria-hidden="true" />
                <span className="text-ink-muted">After:</span>
                {afterRoles.length > 0 ? (
                  afterRoles.map((r) => {
                    const added = !beforeRoles.includes(r);
                    return (
                      <span
                        key={`a-${r}`}
                        className={`px-1.5 py-0.5 rounded border font-mono ${
                          added
                            ? 'bg-ochre-bg text-ochre-ink border-ochre-border font-semibold'
                            : 'bg-inset border-line text-ink-secondary'
                        }`}
                      >
                        {r}
                      </span>
                    );
                  })
                ) : (
                  <span className="text-ink-muted italic">None</span>
                )}
              </div>
            ) : (
              <p className="font-mono text-[11px] text-ink-muted tabular-nums">
                {formatNumber(sample.message_count ?? 0)} messages · joined{' '}
                {formatNumber(sample.joined_days_ago ?? 0)}d ago
              </p>
            )}

            {(sample.reason || sample.detail) && (
              <p className="text-[11px] text-ink-secondary leading-relaxed">
                {sample.reason || sample.detail}
              </p>
            )}
          </li>
        );
      })}
    </ul>
  );
}

export default function SimulatorTab({ guildId, isSandbox = false, config = null }) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const sweepGuard = useAbortableRequest();
  const memberGuard = useAbortableRequest();

  // Section 1: Sweep Dry-Run state
  const [policy, setPolicy] = useState(
    () => config?.approval_existing_member_policy || 'new_joins_only'
  );
  const [useCutoff, setUseCutoff] = useState(() => Boolean(config?.approval_grandfathered_before));
  const [sweepLoading, setSweepLoading] = useState(false);
  const [sweepError, setSweepError] = useState(null);
  const [sweepResult, setSweepResult] = useState(null);
  const [expandedSweep, setExpandedSweep] = useState({
    enforcement: false,
    reconcile: false,
    welcome: false,
  });

  // Sync defaults once config loads
  const [configInitialized, setConfigInitialized] = useState(Boolean(config));
  useEffect(() => {
    if (config && !configInitialized) {
      setPolicy(config.approval_existing_member_policy || 'new_joins_only');
      setUseCutoff(Boolean(config.approval_grandfathered_before));
      setConfigInitialized(true);
    }
  }, [config, configInitialized]);

  // Section 2: Member & Persona Simulator state
  const [subjectMode, setSubjectMode] = useState('persona'); // 'persona' | 'member'
  const [selectedPersona, setSelectedPersona] = useState('newcomer_no_pronouns');
  const [selectedUserId, setSelectedUserId] = useState('');
  const [scenario, setScenario] = useState('join');
  const [newNickname, setNewNickname] = useState('Casey (they/them)');
  const newNicknameRef = useRef(newNickname);
  newNicknameRef.current = newNickname;
  const [memberLoading, setMemberLoading] = useState(false);
  const [memberError, setMemberError] = useState(null);
  const [memberResult, setMemberResult] = useState(null);

  const effectiveCutoffIso = useMemo(() => {
    if (!useCutoff) return null;
    return config?.approval_grandfathered_before || new Date().toISOString();
  }, [useCutoff, config?.approval_grandfathered_before]);

  const draftConfigPayload = useMemo(() => {
    const out = {
      approval_existing_member_policy: policy,
      approval_grandfathered_before: effectiveCutoffIso,
    };
    if (config?.approval_enabled !== undefined) out.approval_enabled = Boolean(config.approval_enabled);
    if (config?.approval_member_role_id) out.approval_member_role_id = config.approval_member_role_id;
    if (config?.approval_unapproved_role_id) {
      out.approval_unapproved_role_id = config.approval_unapproved_role_id;
    }
    if (config?.pronoun_regex) out.pronoun_regex = config.pronoun_regex;
    if (Array.isArray(config?.restricted_role_ids) && config.restricted_role_ids.length > 0) {
      out.restricted_role_ids = config.restricted_role_ids;
    }
    if (config?.welcome_wagon_enabled !== undefined) {
      out.welcome_wagon_enabled = Boolean(config.welcome_wagon_enabled);
    }
    if (config?.welcome_new_in_town_role_id) {
      out.welcome_new_in_town_role_id = config.welcome_new_in_town_role_id;
    }
    if (config?.welcome_graduation_threshold) {
      out.welcome_graduation_threshold = Number(config.welcome_graduation_threshold);
    }
    return out;
  }, [config, policy, effectiveCutoffIso]);

  const runSweepDryRun = useCallback(async () => {
    if (!guildId) return;
    const { signal, isCurrent } = sweepGuard.begin();
    try {
      setSweepLoading(true);
      setSweepError(null);
      const res = await simulateRehearsalSweeps(draftConfigPayload, guildId, { signal });
      if (!isCurrent()) return;
      setSweepResult(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setSweepError(err?.message || 'Could not run the sweep dry-run right now.');
    } finally {
      if (isCurrent()) {
        setSweepLoading(false);
      }
    }
  }, [guildId, sweepGuard, draftConfigPayload]);

  useEffect(() => {
    runSweepDryRun();
  }, [runSweepDryRun]);

  const runMemberSimulation = useCallback(
    async (overrides = {}) => {
      if (!guildId) return;
      const mode = overrides.subjectMode ?? subjectMode;
      const personaId = overrides.persona ?? selectedPersona;
      const userId = overrides.userId ?? selectedUserId;
      const activeScenario = overrides.scenario ?? scenario;
      const nickInput = overrides.newNickname ?? newNicknameRef.current;

      if (mode === 'member' && !userId) {
        toast.info('Pick a server member first, or switch to a Quick Persona chip.');
        return;
      }

      const payload = {
        scenario: activeScenario,
        draft_config: draftConfigPayload,
      };

      const trimmedNick = String(nickInput || '').trim();
      if (activeScenario === 'nickname_change' && trimmedNick) {
        payload.new_nickname = trimmedNick;
      }

      if (mode === 'member') {
        payload.user_id = userId;
      } else if (isSandbox && activeScenario === 'nickname_change' && trimmedNick) {
        // In Sandbox mode, pass custom_member with the edited nickname while
        // preserving the selected persona's tenure and roles so nickname tests
        // reflect the edited string live.
        const preset = PERSONA_PRESETS.find((p) => p.id === personaId) || PERSONA_PRESETS[1];
        payload.persona = 'custom';
        payload.custom_member = {
          display_name: trimmedNick,
          joined_days_ago: preset.joinedDaysAgo,
          role_ids: SANDBOX_PERSONA_ROLE_IDS[preset.id] || [],
        };
      } else {
        payload.persona = personaId;
      }

      const { signal, isCurrent } = memberGuard.begin();
      try {
        setMemberLoading(true);
        setMemberError(null);
        const res = await simulateRehearsalMember(payload, guildId, { signal });
        if (!isCurrent()) return;
        setMemberResult(res);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        setMemberError(err?.message || 'Could not run the member simulation right now.');
      } finally {
        if (isCurrent()) {
          setMemberLoading(false);
        }
      }
    },
    [
      guildId,
      subjectMode,
      selectedPersona,
      selectedUserId,
      scenario,
      draftConfigPayload,
      isSandbox,
      memberGuard,
      toast,
    ]
  );

  // Run an initial persona simulation automatically so the panel is immediately informative
  useEffect(() => {
    if (subjectMode === 'persona') {
      runMemberSimulation();
    } else if (subjectMode === 'member' && selectedUserId) {
      runMemberSimulation();
    }
  }, [subjectMode, selectedUserId, runMemberSimulation]);

  const humanMembersCount =
    sweepResult?.guild_human_members ?? guildMeta.memberCount ?? (isSandbox ? 2487 : 0);
  const enforcement = sweepResult?.pronoun_enforcement || null;
  const reconcile = sweepResult?.missed_join_reconcile || null;
  const welcome = sweepResult?.welcome_wagon || null;

  const activeScenarioObj =
    SIMULATOR_SCENARIOS.find((s) => s.id === scenario) || SIMULATOR_SCENARIOS[0];

  return (
    <div className="space-y-6">
      {/* Section 1: Server-Wide Sweep Dry-Run */}
      <section
        aria-label="Member sweep dry-run simulator"
        className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
      >
        <div className="bg-card px-5 py-4 space-y-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="min-w-0">
              <h2 className="font-display text-base font-bold text-ink">
                Server-Wide Sweep Dry-Run
                {humanMembersCount > 0 ? ` (${formatNumber(humanMembersCount)} Members)` : ''}
              </h2>
              <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
                Test pronoun enforcement, missed-join reconciliation, and Welcome Wagon sweeps
                against cached members with zero Discord writes or DMs. Switch policies to compare
                impact instantly.
              </p>
            </div>
            <button
              type="button"
              disabled={sweepLoading}
              onClick={runSweepDryRun}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50 shrink-0"
            >
              <PlayIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>{sweepLoading ? 'Running Sweep...' : 'Run Sweep Dry-Run'}</span>
            </button>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
            <div
              role="group"
              aria-label="Existing member sweep policy"
              className="flex flex-wrap items-center gap-1.5"
            >
              <span className="text-xs font-semibold text-ink-secondary mr-1">Policy:</span>
              {SWEEP_POLICIES.map((opt) => {
                const active = policy === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => setPolicy(opt.id)}
                    className={`wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                      active
                        ? 'bg-accent-soft text-accent-ink border-accent-border'
                        : 'bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border-line'
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>

            <label className="inline-flex items-center gap-2 text-xs font-medium text-ink cursor-pointer">
              <input
                type="checkbox"
                checked={useCutoff}
                onChange={(e) => setUseCutoff(e.target.checked)}
                className="h-4 w-4 rounded border-line-strong bg-card accent-accent"
              />
              <span>Include Instant Grandfathering Cutoff</span>
            </label>
          </div>
        </div>

        {sweepError ? (
          <div role="alert" className="bg-clay-bg px-5 py-4 text-xs text-clay-ink">
            {sweepError}
          </div>
        ) : sweepLoading && !sweepResult ? (
          <div className="bg-card px-5 py-8 text-center text-sm text-ink-muted">
            Evaluating cached server members...
          </div>
        ) : (
          <div className="grid grid-cols-1 lg:grid-cols-3 gap-px bg-line">
            {/* Card 1: Pronoun Enforcement */}
            <div className="bg-card p-5 flex flex-col justify-between gap-4">
              <div className="space-y-3">
                <div className="flex items-start justify-between gap-2">
                  <h3 className="font-display text-sm font-bold text-ink">Pronoun Enforcement</h3>
                  {enforcement?.circuit_breaker_triggered ? (
                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border shrink-0">
                      <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Circuit Breaker Tripped
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-sage-bg text-sage-ink border border-sage-border shrink-0">
                      <ShieldCheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Within Safety Cap
                    </span>
                  )}
                </div>

                {enforcement?.circuit_breaker_triggered && enforcement.circuit_breaker_reason && (
                  <p
                    role="alert"
                    className="rounded-lg bg-clay-bg border border-clay-border px-3 py-2 text-xs text-clay-ink leading-relaxed"
                  >
                    {enforcement.circuit_breaker_reason}
                  </p>
                )}

                <dl className="grid grid-cols-2 gap-x-3 gap-y-2 text-xs tabular-nums">
                  <div>
                    <dt className="text-ink-muted">Evaluated</dt>
                    <dd className="font-mono text-base font-bold text-ink">
                      {formatNumber(enforcement?.evaluated_members ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Would revert</dt>
                    <dd
                      className={`font-mono text-base font-bold ${
                        (enforcement?.would_revert_count ?? 0) > 0
                          ? 'text-ochre-ink'
                          : 'text-sage-ink'
                      }`}
                    >
                      {formatNumber(enforcement?.would_revert_count ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Grandfathered</dt>
                    <dd className="font-mono font-semibold text-ink">
                      {formatNumber(enforcement?.grandfathered_skipped ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Staff exempted</dt>
                    <dd className="font-mono font-semibold text-ink">
                      {formatNumber(enforcement?.staff_exempted ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Compliant</dt>
                    <dd className="font-mono font-semibold text-sage-ink">
                      {formatNumber(enforcement?.compliant_count ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">DMs / Mod cards</dt>
                    <dd className="font-mono font-semibold text-ink">
                      {formatNumber(enforcement?.would_send_dms ?? 0)} /{' '}
                      {formatNumber(enforcement?.would_post_mod_log_cards ?? 0)}
                    </dd>
                  </div>
                </dl>
              </div>

              <div className="space-y-2 pt-2 border-t border-line">
                <button
                  type="button"
                  aria-expanded={expandedSweep.enforcement}
                  onClick={() =>
                    setExpandedSweep((prev) => ({ ...prev, enforcement: !prev.enforcement }))
                  }
                  className="w-full flex items-center justify-between text-xs font-semibold text-accent-ink hover:underline"
                >
                  <span>
                    {expandedSweep.enforcement ? 'Hide' : 'Show'} sample member diffs (
                    {formatNumber(enforcement?.samples?.length ?? 0)})
                  </span>
                  {expandedSweep.enforcement ? (
                    <ChevronUpIcon className="h-4 w-4" aria-hidden="true" />
                  ) : (
                    <ChevronDownIcon className="h-4 w-4" aria-hidden="true" />
                  )}
                </button>
                {expandedSweep.enforcement && (
                  <SampleDiffList samples={enforcement?.samples} mode="roles" />
                )}
              </div>
            </div>

            {/* Card 2: Missed-Join Reconciliation */}
            <div className="bg-card p-5 flex flex-col justify-between gap-4">
              <div className="space-y-3">
                <div className="flex items-start justify-between gap-2">
                  <h3 className="font-display text-sm font-bold text-ink">
                    Missed-Join Reconciliation
                  </h3>
                  {reconcile?.circuit_breaker_triggered ? (
                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-clay-bg text-clay-ink border border-clay-border shrink-0">
                      <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Circuit Breaker Tripped
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-sage-bg text-sage-ink border border-sage-border shrink-0">
                      <ShieldCheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Within Safety Cap
                    </span>
                  )}
                </div>

                {reconcile?.circuit_breaker_triggered && reconcile.circuit_breaker_reason && (
                  <p
                    role="alert"
                    className="rounded-lg bg-clay-bg border border-clay-border px-3 py-2 text-xs text-clay-ink leading-relaxed"
                  >
                    {reconcile.circuit_breaker_reason}
                  </p>
                )}

                <dl className="grid grid-cols-2 gap-x-3 gap-y-2 text-xs tabular-nums">
                  <div>
                    <dt className="text-ink-muted">Evaluated</dt>
                    <dd className="font-mono text-base font-bold text-ink">
                      {formatNumber(reconcile?.evaluated_members ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Assign waiting</dt>
                    <dd
                      className={`font-mono text-base font-bold ${
                        (reconcile?.would_assign_unapproved ?? 0) > 0
                          ? 'text-ochre-ink'
                          : 'text-sage-ink'
                      }`}
                    >
                      {formatNumber(reconcile?.would_assign_unapproved ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Auto-approve</dt>
                    <dd className="font-mono font-semibold text-sage-ink">
                      {formatNumber(reconcile?.would_auto_approve ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Veterans protected</dt>
                    <dd className="font-mono font-semibold text-ink">
                      {formatNumber(reconcile?.veterans_protected ?? 0)}
                    </dd>
                  </div>
                </dl>
              </div>

              <div className="space-y-2 pt-2 border-t border-line">
                <button
                  type="button"
                  aria-expanded={expandedSweep.reconcile}
                  onClick={() =>
                    setExpandedSweep((prev) => ({ ...prev, reconcile: !prev.reconcile }))
                  }
                  className="w-full flex items-center justify-between text-xs font-semibold text-accent-ink hover:underline"
                >
                  <span>
                    {expandedSweep.reconcile ? 'Hide' : 'Show'} sample member diffs (
                    {formatNumber(reconcile?.samples?.length ?? 0)})
                  </span>
                  {expandedSweep.reconcile ? (
                    <ChevronUpIcon className="h-4 w-4" aria-hidden="true" />
                  ) : (
                    <ChevronDownIcon className="h-4 w-4" aria-hidden="true" />
                  )}
                </button>
                {expandedSweep.reconcile && (
                  <SampleDiffList samples={reconcile?.samples} mode="roles" />
                )}
              </div>
            </div>

            {/* Card 3: Welcome Wagon */}
            <div className="bg-card p-5 flex flex-col justify-between gap-4">
              <div className="space-y-3">
                <div className="flex items-start justify-between gap-2">
                  <h3 className="font-display text-sm font-bold text-ink">Welcome Wagon</h3>
                  <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-sky-bg text-sky-ink border border-sky-border shrink-0">
                    <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    Dry-Run Only
                  </span>
                </div>

                <dl className="grid grid-cols-2 gap-x-3 gap-y-2 text-xs tabular-nums">
                  <div className="col-span-2">
                    <dt className="text-ink-muted">Newcomer role holders</dt>
                    <dd className="font-mono text-base font-bold text-ink">
                      {formatNumber(welcome?.newcomer_role_holders ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Suggest graduation</dt>
                    <dd className="font-mono font-semibold text-sage-ink">
                      {formatNumber(welcome?.would_suggest_graduation ?? 0)}
                    </dd>
                  </div>
                  <div>
                    <dt className="text-ink-muted">Flag falling-off</dt>
                    <dd className="font-mono font-semibold text-ochre-ink">
                      {formatNumber(welcome?.would_flag_falling_off ?? 0)}
                    </dd>
                  </div>
                </dl>
              </div>

              <div className="space-y-2 pt-2 border-t border-line">
                <button
                  type="button"
                  aria-expanded={expandedSweep.welcome}
                  onClick={() => setExpandedSweep((prev) => ({ ...prev, welcome: !prev.welcome }))}
                  className="w-full flex items-center justify-between text-xs font-semibold text-accent-ink hover:underline"
                >
                  <span>
                    {expandedSweep.welcome ? 'Hide' : 'Show'} sample newcomers (
                    {formatNumber(welcome?.samples?.length ?? 0)})
                  </span>
                  {expandedSweep.welcome ? (
                    <ChevronUpIcon className="h-4 w-4" aria-hidden="true" />
                  ) : (
                    <ChevronDownIcon className="h-4 w-4" aria-hidden="true" />
                  )}
                </button>
                {expandedSweep.welcome && (
                  <SampleDiffList samples={welcome?.samples} mode="welcome" />
                )}
              </div>
            </div>
          </div>
        )}
      </section>

      {/* Section 2: Single-Member & Persona Tester */}
      <section
        aria-label="Single member and persona simulator"
        className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
      >
        <div className="px-5 py-4 space-y-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 className="font-display text-base font-bold text-ink">
                Single-Member &amp; Persona Tester
              </h2>
              <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
                Pick a real server member or a built-in persona to inspect exact role transitions,
                DM/channel previews, and slash command access.
              </p>
            </div>
            <div
              role="group"
              aria-label="Choose simulation subject type"
              className="inline-flex rounded-lg border border-line bg-canvas p-0.5 shrink-0"
            >
              <button
                type="button"
                aria-pressed={subjectMode === 'persona'}
                onClick={() => setSubjectMode('persona')}
                className={`px-3 py-1 rounded-md text-xs font-semibold transition-colors ${
                  subjectMode === 'persona'
                    ? 'bg-accent-soft text-accent-ink'
                    : 'text-ink-secondary hover:text-ink'
                }`}
              >
                Quick Personas
              </button>
              <button
                type="button"
                aria-pressed={subjectMode === 'member'}
                onClick={() => setSubjectMode('member')}
                className={`px-3 py-1 rounded-md text-xs font-semibold transition-colors ${
                  subjectMode === 'member'
                    ? 'bg-accent-soft text-accent-ink'
                    : 'text-ink-secondary hover:text-ink'
                }`}
              >
                Real Member
              </button>
            </div>
          </div>

          {subjectMode === 'persona' ? (
            <div className="space-y-2">
              <p className="text-xs font-semibold text-ink-secondary">Choose a persona</p>
              <div
                role="group"
                aria-label="Quick member personas"
                className="flex flex-wrap gap-2"
              >
                {PERSONA_PRESETS.map((persona) => {
                  const active = selectedPersona === persona.id;
                  return (
                    <button
                      key={persona.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => {
                        setSelectedPersona(persona.id);
                        setNewNickname(
                          persona.id === 'newcomer_no_pronouns'
                            ? 'Casey (they/them)'
                            : persona.displayName
                        );
                      }}
                      className={`wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                        active
                          ? 'bg-accent-soft text-accent-ink border-accent-border'
                          : 'bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border-line'
                      }`}
                    >
                      {persona.label}
                    </button>
                  );
                })}
              </div>
            </div>
          ) : (
            <div className="max-w-lg">
              <MemberPicker
                id="rehearsal-member-picker"
                label="Select a Real Server Member"
                value={selectedUserId}
                onChange={(uid) => setSelectedUserId(uid || '')}
                placeholder="Search cached members by name, @username, or ID..."
                helperText="Uses the member's real cached roles and join date with zero Discord writes."
              />
            </div>
          )}

          {/* Scenario selector */}
          <div className="space-y-2">
            <p className="text-xs font-semibold text-ink-secondary">Scenario</p>
            <div role="group" aria-label="Simulation scenario" className="flex flex-wrap gap-2">
              {SIMULATOR_SCENARIOS.map((sc) => {
                const active = scenario === sc.id;
                return (
                  <button
                    key={sc.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => setScenario(sc.id)}
                    className={`wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                      active
                        ? 'bg-accent hover:bg-accent-hover text-on-accent border-transparent'
                        : 'bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border-line'
                    }`}
                  >
                    {sc.label}
                  </button>
                );
              })}
            </div>
            <p className="text-xs text-ink-muted">{activeScenarioObj.description}</p>
          </div>

          {scenario === 'nickname_change' && (
            <div className="rounded-xl bg-inset/35 border border-line p-3.5 space-y-2 max-w-xl">
              <label
                htmlFor="sim-new-nickname"
                className="block text-xs font-semibold text-ink"
              >
                Simulated New Nickname
              </label>
              <div className="flex flex-wrap items-center gap-2">
                <input
                  id="sim-new-nickname"
                  type="text"
                  value={newNickname}
                  onChange={(e) => setNewNickname(e.target.value)}
                  placeholder="e.g. Casey (they/them)"
                  className="flex-1 min-w-[200px] rounded-lg bg-card border border-line focus:border-accent px-3 py-1.5 text-sm text-ink placeholder:text-ink-muted"
                />
                <button
                  type="button"
                  disabled={memberLoading}
                  onClick={() => runMemberSimulation()}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  <PlayIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Test Nickname</span>
                </button>
              </div>
              <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
                <span className="text-ink-muted">Quick examples:</span>
                {['Casey (they/them)', 'Jordan (he/him)', 'PlainNickname'].map((example) => (
                  <button
                    key={example}
                    type="button"
                    onClick={() => {
                      setNewNickname(example);
                      runMemberSimulation({ newNickname: example });
                    }}
                    className="px-2 py-0.5 rounded bg-card hover:bg-hover border border-line font-mono text-ink-secondary hover:text-ink"
                  >
                    {example}
                  </button>
                ))}
              </div>
            </div>
          )}

          {scenario !== 'nickname_change' && (
            <div>
              <button
                type="button"
                disabled={memberLoading || (subjectMode === 'member' && !selectedUserId)}
                onClick={() => runMemberSimulation()}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-45"
              >
                <PlayIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>{memberLoading ? 'Simulating...' : 'Re-run Member Simulation'}</span>
              </button>
            </div>
          )}
        </div>

        {/* Simulation Output */}
        {memberError ? (
          <div role="alert" className="bg-clay-bg px-5 py-4 text-xs text-clay-ink">
            {memberError}
          </div>
        ) : memberLoading && !memberResult ? (
          <div className="px-5 py-8 text-center text-sm text-ink-muted">
            Running single-member simulation...
          </div>
        ) : memberResult ? (
          <div className="divide-y divide-line">
            {/* Subject Outcome & Before/After Roles */}
            <div className="px-5 py-4 bg-inset/20 space-y-3">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="flex items-start gap-2.5 min-w-0">
                  <UserIcon className="h-5 w-5 text-accent-ink shrink-0 mt-0.5" aria-hidden="true" />
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="font-display text-sm font-bold text-ink">
                        {memberResult.subject?.display_name || 'Simulated Member'}
                      </h3>
                      <span
                        className={`inline-flex items-center px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${outcomeBadgeClass(
                          memberResult.outcome_badge
                        )}`}
                      >
                        {memberResult.outcome_badge}
                      </span>
                      <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                        {memberResult.subject?.is_real_member ? 'Real member' : 'Persona'} · joined{' '}
                        {formatNumber(memberResult.subject?.joined_days_ago ?? 0)}d ago
                      </span>
                    </div>
                    <p className="text-xs text-ink-secondary mt-1 leading-relaxed">
                      {memberResult.summary}
                    </p>
                  </div>
                </div>
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 gap-3 pt-1">
                <div className="rounded-lg bg-card border border-line px-3.5 py-2.5 space-y-1.5">
                  <span className="font-mono text-[10px] font-semibold uppercase tracking-[0.06em] text-ink-muted block">
                    Before Roles
                  </span>
                  <div className="flex flex-wrap gap-1.5">
                    {(memberResult.subject?.before_roles || []).length > 0 ? (
                      memberResult.subject.before_roles.map((r) => {
                        const removed = !(memberResult.after_roles || []).includes(r);
                        return (
                          <span
                            key={`before-${r}`}
                            className={`px-2 py-0.5 rounded font-mono text-xs border ${
                              removed
                                ? 'bg-clay-bg text-clay-ink border-clay-border line-through'
                                : 'bg-inset text-ink-secondary border-line'
                            }`}
                          >
                            {r}
                          </span>
                        );
                      })
                    ) : (
                      <span className="text-xs text-ink-muted italic">No roles yet</span>
                    )}
                  </div>
                </div>

                <div className="rounded-lg bg-card border border-line px-3.5 py-2.5 space-y-1.5">
                  <span className="font-mono text-[10px] font-semibold uppercase tracking-[0.06em] text-ink-muted block">
                    After Roles
                  </span>
                  <div className="flex flex-wrap gap-1.5">
                    {(memberResult.after_roles || []).length > 0 ? (
                      memberResult.after_roles.map((r) => {
                        const added = !(memberResult.subject?.before_roles || []).includes(r);
                        return (
                          <span
                            key={`after-${r}`}
                            className={`px-2 py-0.5 rounded font-mono text-xs border ${
                              added
                                ? 'bg-sage-bg text-sage-ink border-sage-border font-semibold'
                                : 'bg-inset text-ink-secondary border-line'
                            }`}
                          >
                            {added ? '+ ' : ''}
                            {r}
                          </span>
                        );
                      })
                    ) : (
                      <span className="text-xs text-ink-muted italic">No roles</span>
                    )}
                  </div>
                </div>
              </div>
            </div>

            {/* Step-by-Step Timeline & Discord Previews */}
            <div className="grid grid-cols-1 lg:grid-cols-2 divide-y lg:divide-y-0 lg:divide-x divide-line">
              <div className="p-5 space-y-3">
                <h4 className="font-display text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                  Simulated Action Timeline
                </h4>
                <ol className="space-y-2.5">
                  {(memberResult.steps || []).map((step, idx) => (
                    <li
                      key={`${step.order ?? idx}-${step.target}`}
                      className="flex items-start gap-3 rounded-lg bg-canvas border border-line px-3.5 py-2.5 text-xs"
                    >
                      <span className="font-mono text-[11px] font-bold text-accent-ink tabular-nums pt-0.5 shrink-0">
                        {String(step.order ?? idx + 1).padStart(2, '0')}
                      </span>
                      <div className="min-w-0 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-semibold text-ink">{step.target}</span>
                          {step.kind && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-inset text-ink-muted border border-line">
                              {String(step.kind).replace(/_/g, ' ')}
                            </span>
                          )}
                        </div>
                        <p className="text-ink-secondary leading-relaxed">{step.detail}</p>
                      </div>
                    </li>
                  ))}
                </ol>
              </div>

              <div className="p-5 space-y-3">
                <div className="flex items-center justify-between gap-2">
                  <h4 className="font-display text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                    Discord Message &amp; DM Previews
                  </h4>
                  <span className="font-mono text-[10px] text-ink-muted">Zero messages sent</span>
                </div>
                {(memberResult.discord_previews || []).length === 0 ? (
                  <div className="rounded-lg bg-canvas border border-line p-4 text-xs text-ink-muted">
                    No DMs or channel messages would be sent for this scenario.
                  </div>
                ) : (
                  <div className="space-y-2.5">
                    {memberResult.discord_previews.map((preview, idx) => (
                      <div
                        key={`${preview.destination}-${idx}`}
                        className="rounded-xl border border-line bg-canvas overflow-hidden divide-y divide-line"
                      >
                        <div className="px-3.5 py-2 bg-inset/45 flex items-center gap-1.5 text-[11px] font-mono text-ink-secondary">
                          <ChatBubbleLeftRightIcon
                            className="h-3.5 w-3.5 text-accent-ink shrink-0"
                            aria-hidden="true"
                          />
                          <span>{preview.destination}</span>
                        </div>
                        <div className="px-3.5 py-3 space-y-1">
                          <p className="text-xs font-bold text-ink">{preview.title}</p>
                          <p className="text-xs text-ink-secondary leading-relaxed">
                            {preview.body}
                          </p>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>

            {/* 5-Row Command Access Table */}
            <div className="p-5 space-y-3">
              <h4 className="font-display text-xs font-bold uppercase tracking-[0.08em] text-ink-muted">
                Slash Command Access Audit
              </h4>
              <div className="overflow-x-auto rounded-xl border border-line">
                <table className="w-full text-left text-xs border-collapse">
                  <thead>
                    <tr className="bg-inset/45 border-b border-line text-ink-muted font-mono text-[11px] uppercase tracking-[0.05em]">
                      <th scope="col" className="px-4 py-2.5 font-semibold">
                        Command
                      </th>
                      <th scope="col" className="px-4 py-2.5 font-semibold">
                        Access
                      </th>
                      <th scope="col" className="px-4 py-2.5 font-semibold">
                        Reason
                      </th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-line bg-card">
                    {(memberResult.command_access || []).map((row) => (
                      <tr key={row.command}>
                        <td className="px-4 py-2.5 font-mono font-semibold text-ink whitespace-nowrap">
                          {row.command}
                        </td>
                        <td className="px-4 py-2.5 whitespace-nowrap">
                          {row.allowed ? (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded font-mono text-[11px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
                              <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Allowed
                            </span>
                          ) : (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded font-mono text-[11px] font-semibold bg-inset text-ink-secondary border border-line">
                              <XCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Blocked
                            </span>
                          )}
                        </td>
                        <td className="px-4 py-2.5 text-ink-secondary leading-relaxed">
                          {row.reason}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        ) : null}
      </section>
    </div>
  );
}
