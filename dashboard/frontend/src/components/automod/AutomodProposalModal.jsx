import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ExclamationTriangleIcon,
  LightBulbIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import {
  EMPTY_RULE,
  RULE_TYPE_LABELS,
  allowedPromotionTiers,
  buildRulePayloadFromForm,
  enforcePermissionHint,
} from './automodConstants';

const MIN_RATIONALE_CHARS = 5;
const MAX_RATIONALE_CHARS = 500;

function AutomodProposalModal({
  open,
  initialMode = 'create_rule',
  initialTargetRule = null,
  initialDraft = null,
  eligibleRules = [],
  textChannels = [],
  roles = [],
  allowShadowTier = false,
  busy = false,
  onClose,
  onSubmit,
}) {
  const dialogRef = useRef(null);
  const fieldId = useId();
  const titleId = useId();

  const promotableRules = useMemo(
    () => (eligibleRules || []).filter((r) => r.tier !== 'enforce'),
    [eligibleRules]
  );

  const [mode, setMode] = useState('create_rule');
  const [targetRuleId, setTargetRuleId] = useState('');
  const [proposedTier, setProposedTier] = useState('soft');
  const [form, setForm] = useState(EMPTY_RULE);
  const [rationale, setRationale] = useState('');
  const [error, setError] = useState('');
  const wasOpenRef = useRef(false);

  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (!justOpened) return;
    const lockedTarget =
      initialTargetRule && initialTargetRule.tier !== 'enforce' ? initialTargetRule : null;
    const startMode =
      lockedTarget || (initialMode === 'promote_rule' && promotableRules.length > 0)
        ? 'promote_rule'
        : 'create_rule';

    setMode(startMode);
    setRationale('');
    setError('');

    if (startMode === 'promote_rule') {
      const picked = lockedTarget || promotableRules[0] || null;
      setTargetRuleId(picked ? String(picked.id) : '');
      const tiers = picked ? allowedPromotionTiers(picked.tier) : [];
      setProposedTier(tiers[0]?.value || 'soft');
      setForm({ ...EMPTY_RULE, tier: tiers[0]?.value || 'soft' });
    } else {
      const draft = initialDraft ? { ...EMPTY_RULE, ...initialDraft, id: null } : EMPTY_RULE;
      const defaultTier =
        initialDraft && (draft.tier === 'soft' || draft.tier === 'enforce')
          ? draft.tier
          : 'soft';
      setTargetRuleId(promotableRules[0] ? String(promotableRules[0].id) : '');
      setProposedTier(defaultTier);
      setForm({ ...draft, tier: defaultTier });
    }
  }, [open, initialMode, initialTargetRule, initialDraft, promotableRules]);

  useFocusTrap(dialogRef, open);
  useModalEscape(open, onClose, busy);

  const selectedTargetRule = useMemo(
    () => promotableRules.find((r) => String(r.id) === String(targetRuleId)) || null,
    [promotableRules, targetRuleId]
  );

  const promotionTierOptions = useMemo(
    () => (selectedTargetRule ? allowedPromotionTiers(selectedTargetRule.tier) : []),
    [selectedTargetRule]
  );

  const handleModeSwitch = (nextMode) => {
    setMode(nextMode);
    setError('');
    if (nextMode === 'promote_rule') {
      const target = selectedTargetRule || promotableRules[0] || null;
      if (target) {
        setTargetRuleId(String(target.id));
        const tiers = allowedPromotionTiers(target.tier);
        setProposedTier(tiers[0]?.value || 'enforce');
      }
    } else if (proposedTier !== 'soft' && proposedTier !== 'enforce' && !allowShadowTier) {
      setProposedTier('soft');
    }
  };

  const handleTargetRuleChange = (nextId) => {
    setTargetRuleId(nextId);
    const nextRule = promotableRules.find((r) => String(r.id) === String(nextId));
    if (nextRule) {
      const tiers = allowedPromotionTiers(nextRule.tier);
      if (!tiers.some((t) => t.value === proposedTier)) {
        setProposedTier(tiers[0]?.value || 'enforce');
      }
    }
  };

  if (!open) return null;

  const trimmedRationale = rationale.trim();
  const rationaleTooShort = trimmedRationale.length < MIN_RATIONALE_CHARS;
  const activeAction = mode === 'promote_rule' ? selectedTargetRule?.action : form.action;
  const permHint = proposedTier === 'enforce' ? enforcePermissionHint(activeAction) : null;

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (busy) return;

    if (trimmedRationale.length < MIN_RATIONALE_CHARS || trimmedRationale.length > MAX_RATIONALE_CHARS) {
      setError(`Rationale must be between ${MIN_RATIONALE_CHARS} and ${MAX_RATIONALE_CHARS} characters.`);
      return;
    }

    let payload;
    if (mode === 'promote_rule') {
      if (!selectedTargetRule) {
        setError('Choose a rule to suggest promoting.');
        return;
      }
      payload = {
        proposal_kind: 'promote_rule',
        target_rule_id: Number(selectedTargetRule.id),
        proposed_tier: proposedTier,
        rule_payload: null,
        rationale: trimmedRationale,
      };
    } else {
      if (!form.name.trim()) {
        setError('Enter a name for the suggested rule.');
        return;
      }
      if (
        (form.rule_type === 'keyword' ||
          form.rule_type === 'regex' ||
          form.rule_type === 'link_filter') &&
        !form.pattern.trim()
      ) {
        setError('Enter a pattern or list of keywords/domains.');
        return;
      }
      payload = {
        proposal_kind: 'create_rule',
        target_rule_id: null,
        proposed_tier: proposedTier,
        rule_payload: buildRulePayloadFromForm(form, proposedTier),
        rationale: trimmedRationale,
      };
    }

    setError('');
    try {
      const ok = await onSubmit(payload);
      if (ok) {
        onClose?.();
      }
    } catch (err) {
      setError(err?.message || 'Could not submit suggestion.');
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
        <div
          ref={dialogRef}
          tabIndex={-1}
          className="wlm-popover relative z-10 w-full max-w-2xl max-h-[90vh] flex flex-col rounded-2xl overflow-hidden focus:outline-none"
        >
          <div className="px-6 py-4 border-b border-line bg-inset/45 flex items-start justify-between gap-3 shrink-0">
            <div className="flex items-start gap-2.5 min-w-0">
              <span className="p-2 rounded-xl bg-accent-soft text-accent-ink border border-accent-border shrink-0">
                <LightBulbIcon className="h-5 w-5" aria-hidden="true" />
              </span>
              <div className="min-w-0">
                <h2 id={titleId} className="font-display text-base font-bold text-ink">
                  {mode === 'promote_rule'
                    ? 'Suggest Rule Promotion for Admins'
                    : 'Suggest Automod Rule for Admins'}
                </h2>
                <p className="text-xs text-ink-muted mt-0.5">
                  Suggestions go to the Admin review queue and do not change live rules until approved.
                </p>
              </div>
            </div>
            <button
              type="button"
              disabled={busy}
              onClick={() => !busy && onClose?.()}
              aria-label="Close suggestion dialog"
              className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          </div>

          <form onSubmit={handleSubmit} className="flex-1 overflow-y-auto p-6 space-y-4 bg-card">
            {!initialTargetRule && promotableRules.length > 0 && (
              <div className="grid grid-cols-2 gap-2">
                <button
                  type="button"
                  disabled={busy}
                  aria-pressed={mode === 'create_rule'}
                  onClick={() => handleModeSwitch('create_rule')}
                  className={`px-3 py-2 rounded-lg text-xs font-semibold border transition-colors ${
                    mode === 'create_rule'
                      ? 'bg-accent-soft border-accent-border text-accent-ink'
                      : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                  }`}
                >
                  Suggest New Rule
                </button>
                <button
                  type="button"
                  disabled={busy}
                  aria-pressed={mode === 'promote_rule'}
                  onClick={() => handleModeSwitch('promote_rule')}
                  className={`px-3 py-2 rounded-lg text-xs font-semibold border transition-colors ${
                    mode === 'promote_rule'
                      ? 'bg-accent-soft border-accent-border text-accent-ink'
                      : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                  }`}
                >
                  Suggest Promotion ({promotableRules.length})
                </button>
              </div>
            )}

            {mode === 'promote_rule' ? (
              <div className="space-y-3.5">
                <div>
                  <label
                    htmlFor={`${fieldId}-target-rule`}
                    className="block text-xs font-medium text-ink-secondary mb-1"
                  >
                    Rule to Promote
                  </label>
                  <select
                    id={`${fieldId}-target-rule`}
                    disabled={busy || Boolean(initialTargetRule)}
                    value={targetRuleId}
                    onChange={(e) => handleTargetRuleChange(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink disabled:opacity-75"
                  >
                    {promotableRules.map((r) => (
                      <option key={r.id} value={String(r.id)}>
                        {r.name} ({RULE_TYPE_LABELS[r.rule_type] || r.rule_type}, currently {r.tier}
                        {r.action ? `, action: ${r.action}` : ''})
                      </option>
                    ))}
                  </select>
                </div>

                <div>
                  <label
                    htmlFor={`${fieldId}-promote-tier`}
                    className="block text-xs font-medium text-ink-secondary mb-1"
                  >
                    Proposed Tier
                  </label>
                  <select
                    id={`${fieldId}-promote-tier`}
                    disabled={busy || promotionTierOptions.length === 0}
                    value={proposedTier}
                    onChange={(e) => setProposedTier(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink"
                  >
                    {promotionTierOptions.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
              </div>
            ) : (
              <div className="space-y-3.5">
                <div>
                  <label
                    htmlFor={`${fieldId}-name`}
                    className="block text-xs font-medium text-ink-secondary mb-1"
                  >
                    Rule Name
                  </label>
                  <input
                    id={`${fieldId}-name`}
                    type="text"
                    required
                    maxLength={80}
                    disabled={busy}
                    value={form.name}
                    onChange={(e) => setForm((p) => ({ ...p, name: e.target.value }))}
                    placeholder="e.g. Phishing Gift Link Filter"
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                  />
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div>
                    <label
                      htmlFor={`${fieldId}-type`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Rule Type
                    </label>
                    <select
                      id={`${fieldId}-type`}
                      disabled={busy}
                      value={form.rule_type}
                      onChange={(e) => setForm((p) => ({ ...p, rule_type: e.target.value }))}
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
                    <label
                      htmlFor={`${fieldId}-tier`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Proposed Tier
                    </label>
                    <select
                      id={`${fieldId}-tier`}
                      disabled={busy}
                      value={proposedTier}
                      onChange={(e) => setProposedTier(e.target.value)}
                      className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                    >
                      {allowShadowTier && <option value="shadow">Shadow (log only)</option>}
                      <option value="soft">Soft (delete + DM)</option>
                      <option value="enforce">Enforce (delete + action)</option>
                    </select>
                  </div>
                </div>

                {(form.rule_type === 'keyword' ||
                  form.rule_type === 'regex' ||
                  form.rule_type === 'link_filter') && (
                  <div>
                    <label
                      htmlFor={`${fieldId}-pattern`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      {form.rule_type === 'regex'
                        ? 'Regex Pattern (max 200 chars)'
                        : form.rule_type === 'link_filter'
                          ? 'Domains (comma or newline separated)'
                          : 'Keywords / Phrases (comma or newline separated)'}
                    </label>
                    <textarea
                      id={`${fieldId}-pattern`}
                      rows={2}
                      required
                      disabled={busy}
                      value={form.pattern}
                      onChange={(e) => setForm((p) => ({ ...p, pattern: e.target.value }))}
                      placeholder={
                        form.rule_type === 'regex'
                          ? 'free\\s+nitro|discord\\.gift'
                          : form.rule_type === 'link_filter'
                            ? 'discord.gg, bit.ly'
                            : 'scam, phishing phrase'
                      }
                      className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted font-mono"
                    />
                  </div>
                )}

                {form.rule_type === 'link_filter' && (
                  <div>
                    <label
                      htmlFor={`${fieldId}-link-mode`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Link Filter Mode
                    </label>
                    <select
                      id={`${fieldId}-link-mode`}
                      disabled={busy}
                      value={form.link_mode}
                      onChange={(e) => setForm((p) => ({ ...p, link_mode: e.target.value }))}
                      className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                    >
                      <option value="blocklist">Blocklist (block listed domains)</option>
                      <option value="allowlist">Allowlist (block all links except listed)</option>
                    </select>
                  </div>
                )}

                {form.rule_type === 'spam_rate' && (
                  <div className="grid grid-cols-2 gap-3">
                    <div>
                      <label
                        htmlFor={`${fieldId}-max-msgs`}
                        className="block text-xs font-medium text-ink-secondary mb-1"
                      >
                        Max Messages
                      </label>
                      <input
                        id={`${fieldId}-max-msgs`}
                        type="number"
                        min={2}
                        max={50}
                        disabled={busy}
                        value={form.max_messages}
                        onChange={(e) => setForm((p) => ({ ...p, max_messages: e.target.value }))}
                        className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                      />
                    </div>
                    <div>
                      <label
                        htmlFor={`${fieldId}-win-secs`}
                        className="block text-xs font-medium text-ink-secondary mb-1"
                      >
                        Window (seconds)
                      </label>
                      <input
                        id={`${fieldId}-win-secs`}
                        type="number"
                        min={2}
                        max={300}
                        disabled={busy}
                        value={form.window_seconds}
                        onChange={(e) => setForm((p) => ({ ...p, window_seconds: e.target.value }))}
                        className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                      />
                    </div>
                  </div>
                )}

                {form.rule_type === 'mention_limit' && (
                  <div>
                    <label
                      htmlFor={`${fieldId}-max-mentions`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Max Mentions per Message
                    </label>
                    <input
                      id={`${fieldId}-max-mentions`}
                      type="number"
                      min={1}
                      max={50}
                      disabled={busy}
                      value={form.max_mentions}
                      onChange={(e) => setForm((p) => ({ ...p, max_mentions: e.target.value }))}
                      className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                    />
                  </div>
                )}

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div>
                    <label
                      htmlFor={`${fieldId}-action`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Enforce Action
                    </label>
                    <select
                      id={`${fieldId}-action`}
                      disabled={busy}
                      value={form.action}
                      onChange={(e) => setForm((p) => ({ ...p, action: e.target.value }))}
                      className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                    >
                      <option value="warn">Formal Warning</option>
                      <option value="timeout">Timeout</option>
                      <option value="kick">Kick</option>
                      <option value="ban">Ban</option>
                    </select>
                  </div>
                  <div>
                    <label
                      htmlFor={`${fieldId}-track`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Escalation Track
                    </label>
                    <select
                      id={`${fieldId}-track`}
                      disabled={busy}
                      value={form.track}
                      onChange={(e) => setForm((p) => ({ ...p, track: e.target.value }))}
                      className="w-full rounded-lg bg-canvas border border-line px-2.5 py-2 text-xs text-ink"
                    >
                      <option value="content">Content (90d)</option>
                      <option value="conduct">Conduct (180d)</option>
                    </select>
                  </div>
                </div>

                {form.action === 'timeout' && (
                  <div>
                    <label
                      htmlFor={`${fieldId}-timeout-dur`}
                      className="block text-xs font-medium text-ink-secondary mb-1"
                    >
                      Timeout Duration (minutes)
                    </label>
                    <input
                      id={`${fieldId}-timeout-dur`}
                      type="number"
                      min={1}
                      max={40320}
                      disabled={busy}
                      value={form.action_duration_minutes}
                      onChange={(e) =>
                        setForm((p) => ({ ...p, action_duration_minutes: e.target.value }))
                      }
                      className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink font-mono tabular-nums"
                    />
                  </div>
                )}

                {(textChannels.length > 0 || roles.length > 0) && (
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                    <div>
                      <label
                        htmlFor={`${fieldId}-exempt-ch`}
                        className="block text-xs font-medium text-ink-secondary mb-1"
                      >
                        Exempt Channels (optional)
                      </label>
                      <select
                        id={`${fieldId}-exempt-ch`}
                        multiple
                        size={3}
                        disabled={busy}
                        value={form.exempt_channel_ids}
                        onChange={(e) =>
                          setForm((p) => ({
                            ...p,
                            exempt_channel_ids: Array.from(
                              e.target.selectedOptions,
                              (o) => o.value
                            ),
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
                    </div>
                    <div>
                      <label
                        htmlFor={`${fieldId}-exempt-roles`}
                        className="block text-xs font-medium text-ink-secondary mb-1"
                      >
                        Exempt Roles (optional)
                      </label>
                      <select
                        id={`${fieldId}-exempt-roles`}
                        multiple
                        size={3}
                        disabled={busy}
                        value={form.exempt_role_ids}
                        onChange={(e) =>
                          setForm((p) => ({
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
                    </div>
                  </div>
                )}
              </div>
            )}

            {permHint && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-xs text-ochre-ink flex items-start gap-2">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <span>{permHint}</span>
              </div>
            )}

            <div>
              <div className="flex items-center justify-between gap-2 mb-1">
                <label
                  htmlFor={`${fieldId}-rationale`}
                  className="text-xs font-medium text-ink-secondary"
                >
                  Rationale for Admins <span className="text-clay-ink">*</span>
                </label>
                <span
                  className={`font-mono text-[11px] tabular-nums ${
                    rationaleTooShort && rationale.length > 0
                      ? 'text-ochre-ink font-semibold'
                      : 'text-ink-muted'
                  }`}
                >
                  {trimmedRationale.length} / {MAX_RATIONALE_CHARS} (min {MIN_RATIONALE_CHARS})
                </span>
              </div>
              <textarea
                id={`${fieldId}-rationale`}
                rows={3}
                required
                minLength={MIN_RATIONALE_CHARS}
                maxLength={MAX_RATIONALE_CHARS}
                disabled={busy}
                value={rationale}
                onChange={(e) => {
                  setRationale(e.target.value);
                  if (error) setError('');
                }}
                placeholder="Share what pattern you noticed, why this tier is needed, or recent shadow-mode hits."
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
              />
            </div>

            {error && (
              <p
                role="alert"
                className="text-xs text-clay-ink bg-clay-bg border border-clay-border rounded-xl px-3.5 py-2.5"
              >
                {error}
              </p>
            )}

            <div className="flex items-center justify-end gap-2 pt-2 border-t border-line">
              <button
                type="button"
                disabled={busy}
                onClick={() => !busy && onClose?.()}
                className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={busy || rationaleTooShort}
                className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {busy ? 'Submitting...' : 'Submit Suggestion'}
              </button>
            </div>
          </form>
        </div>
      </div>
    </ModalPortal>
  );
}

export default AutomodProposalModal;
