import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  ArrowTrendingUpIcon,
  BeakerIcon,
  ExclamationTriangleIcon,
  PencilSquareIcon,
  PlusIcon,
  ShieldExclamationIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { handleRovingKeyDown } from '../utils/a11y';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TimeDisplay from '../components/TimeDisplay';
import ConfirmDialog from '../components/ConfirmDialog';

const RULE_TYPE_LABELS = {
  keyword: 'Keyword / Phrase',
  regex: 'Regex',
  spam_rate: 'Spam Rate',
  mention_limit: 'Mention Limit',
  link_filter: 'Link Filter',
};

function formatRuleSummary(rule) {
  if (rule.rule_type === 'spam_rate') {
    const max = rule.config?.max_messages ?? '?';
    const win = rule.config?.window_seconds ?? '?';
    return `More than ${max} messages within ${win}s`;
  }
  if (rule.rule_type === 'mention_limit') {
    const max = rule.config?.max_mentions ?? '?';
    return `More than ${max} mentions in a single message`;
  }
  if (rule.rule_type === 'link_filter') {
    const mode = rule.config?.mode === 'allowlist' ? 'Allowlist only' : 'Blocklist';
    return `${mode}: ${rule.pattern || '(none)'}`;
  }
  return rule.pattern || 'Custom rule';
}

const TIER_BADGES = {
  shadow: 'bg-gray-700 text-gray-200 border-gray-600',
  soft: 'bg-amber-500/15 text-amber-300 border-amber-500/40',
  enforce: 'bg-rose-500/15 text-rose-300 border-rose-500/40',
};

const EMPTY_RULE = {
  id: null,
  name: '',
  rule_type: 'keyword',
  pattern: '',
  tier: 'shadow',
  action: 'warn',
  action_duration_minutes: '10',
  track: 'content',
  max_messages: '5',
  window_seconds: '10',
  max_mentions: '5',
  link_mode: 'blocklist',
  exempt_channel_ids: [],
  exempt_role_ids: [],
  enabled: true,
};

const EMPTY_TIER = {
  id: null,
  track: 'content',
  tier_order: '1',
  severity_threshold: '3',
  recommended_action: 'timeout',
  duration_minutes: '60',
  label: '',
};

export default function AutomodShield() {
  const toast = useToast();
  const { textChannels, roles } = useGuildMetadata();

  const [tab, setTab] = useState('rules');
  const [raidMode, setRaidMode] = useState(null);
  const [raidDuration, setRaidDuration] = useState('30');
  const [raidReason, setRaidReason] = useState('');
  const [raidAlertOnJoin, setRaidAlertOnJoin] = useState(true);

  const [rules, setRules] = useState([]);
  const [ruleForm, setRuleForm] = useState(EMPTY_RULE);

  const [tiers, setTiers] = useState([]);
  const [tierForm, setTierForm] = useState(EMPTY_TIER);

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
  const loadGuard = useAbortableRequest();

  const loadAll = useCallback(async () => {
    const { signal, isCurrent } = loadGuard.begin();
    setLoading(true);
    try {
      const [raidRes, rulesRes, tiersRes] = await Promise.all([
        apiFetch('/api/moderation/raid-mode', { signal }),
        apiFetch('/api/automod/rules', { signal }),
        apiFetch('/api/moderation/escalation', { signal }),
      ]);
      if (!isCurrent()) return;
      setRaidMode(raidRes);
      setRules(rulesRes.rules || []);
      setTiers(tiersRes.tiers || []);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message || 'Failed to load Automod & Raid Shield data.');
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [toast, loadGuard]);

  useEffect(() => {
    loadAll();
  }, [loadAll]);

  const handleActivateRaid = async (e) => {
    e.preventDefault();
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

  const buildRulePayload = () => {
    let config = {};
    if (ruleForm.rule_type === 'spam_rate') {
      config = {
        max_messages: Number(ruleForm.max_messages),
        window_seconds: Number(ruleForm.window_seconds),
      };
    } else if (ruleForm.rule_type === 'mention_limit') {
      config = { max_mentions: Number(ruleForm.max_mentions) };
    } else if (ruleForm.rule_type === 'link_filter') {
      config = { mode: ruleForm.link_mode };
    }
    return {
      name: ruleForm.name.trim(),
      rule_type: ruleForm.rule_type,
      pattern: ruleForm.pattern.trim(),
      config,
      tier: ruleForm.tier,
      action: ruleForm.action,
      action_duration_minutes:
        ruleForm.action === 'timeout' && ruleForm.action_duration_minutes
          ? Number(ruleForm.action_duration_minutes)
          : null,
      track: ruleForm.track,
      exempt_channel_ids: ruleForm.exempt_channel_ids,
      exempt_role_ids: ruleForm.exempt_role_ids,
      enabled: ruleForm.enabled,
    };
  };

  const handleSaveRule = async (e) => {
    e.preventDefault();
    setBusy(true);
    try {
      const payload = buildRulePayload();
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
    if (!promoteTarget || busy) return;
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
    if (!deleteRuleTarget || busy) return;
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
    if (!deleteTierTarget || busy) return;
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

  return (
    <PageGuideLayout
      pageKey="automod"
      title="Automod & Raid Shield"
      subtitle="Configure anti-evasion automod rules with shadow/soft/enforce rollout, advisory escalation ladders, and timed Raid Mode."
      actions={
        <button
          type="button"
          onClick={loadAll}
          disabled={loading}
          className="inline-flex items-center gap-1.5 rounded-lg bg-gray-800 hover:bg-gray-700 border border-gray-700 px-3 py-2 text-xs font-semibold text-gray-200"
        >
          <ArrowPathIcon className={`h-4 w-4 ${loading ? 'animate-spin' : ''}`} />
          Refresh
        </button>
      }
    >
      <div className="space-y-6">
        {/* Raid Mode Banner & Controls */}
        <section
          className={`rounded-xl border p-5 space-y-4 ${
            raidMode?.active
              ? 'bg-red-950/45 border-red-600/70'
              : 'bg-gray-800 border-gray-700'
          }`}
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-3">
              <ShieldExclamationIcon
                className={`h-7 w-7 ${raidMode?.active ? 'text-red-400' : 'text-emerald-400'}`}
              />
              <div>
                <h3 className="text-base font-bold text-white">
                  {raidMode?.active ? 'Raid Mode is ACTIVE' : 'Raid Mode is Inactive'}
                </h3>
                <p className="text-xs text-gray-300">
                  {raidMode?.active ? (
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
            {raidMode?.active && (
              <button
                type="button"
                disabled={busy}
                onClick={handleDeactivateRaid}
                className="rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
              >
                End Raid Mode Early
              </button>
            )}
          </div>

          {!raidMode?.active && (
            <form onSubmit={handleActivateRaid} className="grid grid-cols-1 md:grid-cols-4 gap-3 items-end">
              <div>
                <label htmlFor={`${fieldId}-raid-dur`} className="block text-xs text-gray-300 mb-1">Duration (minutes)</label>
                <input
                  id={`${fieldId}-raid-dur`}
                  type="number"
                  min={5}
                  max={360}
                  value={raidDuration}
                  onChange={(e) => setRaidDuration(e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                />
              </div>
              <div className="md:col-span-2">
                <label htmlFor={`${fieldId}-raid-reason`} className="block text-xs text-gray-300 mb-1">Reason (logged to #mod-log)</label>
                <input
                  id={`${fieldId}-raid-reason`}
                  type="text"
                  maxLength={300}
                  value={raidReason}
                  onChange={(e) => setRaidReason(e.target.value)}
                  placeholder="e.g. Sudden wave of newly-created spam accounts"
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                />
              </div>
              <div className="flex flex-col gap-2">
                <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={raidAlertOnJoin}
                    onChange={(e) => setRaidAlertOnJoin(e.target.checked)}
                    className="rounded border-gray-600 bg-gray-900 accent-red-500"
                  />
                  Alert on new joins
                </label>
                <button
                  type="submit"
                  disabled={busy}
                  className="rounded-lg bg-red-600 hover:bg-red-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
                >
                  Activate Raid Mode
                </button>
              </div>
            </form>
          )}
        </section>

        {/* Tabs */}
        {(() => {
          const automodTabs = [
            { id: 'rules', label: `Automod Rules (${rules.length})` },
            { id: 'tester', label: 'Live Rule Tester' },
            { id: 'escalation', label: `Escalation Ladder (${tiers.length})` },
          ];
          return (
            <div
              className="flex flex-wrap gap-2 border-b border-gray-800 pb-3"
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
                    className={`rounded-lg px-3.5 py-2 text-sm font-medium transition ${
                      selected
                        ? 'bg-indigo-600 text-white'
                        : 'bg-gray-800 text-gray-300 hover:bg-gray-700 border border-gray-700'
                    }`}
                  >
                    {t.label}
                  </button>
                );
              })}
            </div>
          );
        })()}

        {/* Tab 1: Automod Rules */}
        {tab === 'rules' && (
          <div
            id={`${fieldId}-panel-rules`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-rules`}
            className="grid grid-cols-1 lg:grid-cols-5 gap-6"
          >
            <form
              onSubmit={handleSaveRule}
              className="lg:col-span-2 bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3.5 h-fit"
            >
              <h3 className="text-sm font-semibold text-white flex items-center gap-1.5">
                <PlusIcon className="h-4 w-4 text-indigo-400" />
                {ruleForm.id ? `Edit Rule #${ruleForm.id}` : 'Create Automod Rule'}
              </h3>
              <div>
                <label htmlFor={`${fieldId}-rule-name`} className="block text-xs text-gray-300 mb-1">Rule Name</label>
                <input
                  id={`${fieldId}-rule-name`}
                  type="text"
                  required
                  maxLength={80}
                  value={ruleForm.name}
                  onChange={(e) => setRuleForm((p) => ({ ...p, name: e.target.value }))}
                  placeholder="e.g. Scam Nitro Link Blocker"
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                />
              </div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-rule-type`} className="block text-xs text-gray-300 mb-1">Rule Type</label>
                  <select
                    id={`${fieldId}-rule-type`}
                    value={ruleForm.rule_type}
                    onChange={(e) => setRuleForm((p) => ({ ...p, rule_type: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="keyword">Keyword / Phrase</option>
                    <option value="regex">Regex (linear-time)</option>
                    <option value="spam_rate">Spam Rate</option>
                    <option value="mention_limit">Mention Limit</option>
                    <option value="link_filter">Link Domain Filter</option>
                  </select>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-rule-tier`} className="block text-xs text-gray-300 mb-1">Rollout Tier</label>
                  <select
                    id={`${fieldId}-rule-tier`}
                    value={ruleForm.tier}
                    onChange={(e) => setRuleForm((p) => ({ ...p, tier: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="shadow">Shadow (log only)</option>
                    <option value="soft">Soft (delete + DM)</option>
                    <option value="enforce">Enforce (delete + action)</option>
                  </select>
                </div>
              </div>

              {(ruleForm.rule_type === 'keyword' ||
                ruleForm.rule_type === 'regex' ||
                ruleForm.rule_type === 'link_filter') && (
                <div>
                  <label htmlFor={`${fieldId}-rule-pattern`} className="block text-xs text-gray-300 mb-1">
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white font-mono"
                  />
                </div>
              )}

              {ruleForm.rule_type === 'link_filter' && (
                <div>
                  <label htmlFor={`${fieldId}-link-mode`} className="block text-xs text-gray-300 mb-1">Link Filter Mode</label>
                  <select
                    id={`${fieldId}-link-mode`}
                    value={ruleForm.link_mode}
                    onChange={(e) => setRuleForm((p) => ({ ...p, link_mode: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="blocklist">Blocklist (block listed domains)</option>
                    <option value="allowlist">Allowlist (block all links except listed)</option>
                  </select>
                </div>
              )}

              {ruleForm.rule_type === 'spam_rate' && (
                <div className="grid grid-cols-2 gap-3">
                  <div>
                    <label htmlFor={`${fieldId}-max-msgs`} className="block text-xs text-gray-300 mb-1">Max Messages</label>
                    <input
                      id={`${fieldId}-max-msgs`}
                      type="number"
                      min={2}
                      max={50}
                      value={ruleForm.max_messages}
                      onChange={(e) => setRuleForm((p) => ({ ...p, max_messages: e.target.value }))}
                      className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                    />
                  </div>
                  <div>
                    <label htmlFor={`${fieldId}-win-secs`} className="block text-xs text-gray-300 mb-1">Window (seconds)</label>
                    <input
                      id={`${fieldId}-win-secs`}
                      type="number"
                      min={2}
                      max={300}
                      value={ruleForm.window_seconds}
                      onChange={(e) =>
                        setRuleForm((p) => ({ ...p, window_seconds: e.target.value }))
                      }
                      className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                    />
                  </div>
                </div>
              )}

              {ruleForm.rule_type === 'mention_limit' && (
                <div>
                  <label htmlFor={`${fieldId}-max-mentions`} className="block text-xs text-gray-300 mb-1">Max Mentions per Message</label>
                  <input
                    id={`${fieldId}-max-mentions`}
                    type="number"
                    min={1}
                    max={50}
                    value={ruleForm.max_mentions}
                    onChange={(e) => setRuleForm((p) => ({ ...p, max_mentions: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
              )}

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-enforce-action`} className="block text-xs text-gray-300 mb-1">Enforce Action</label>
                  <select
                    id={`${fieldId}-enforce-action`}
                    value={ruleForm.action}
                    onChange={(e) => setRuleForm((p) => ({ ...p, action: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="warn">Formal Warning</option>
                    <option value="timeout">Timeout</option>
                    <option value="kick">Kick</option>
                    <option value="ban">Ban</option>
                  </select>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-esc-track`} className="block text-xs text-gray-300 mb-1">Escalation Track</label>
                  <select
                    id={`${fieldId}-esc-track`}
                    value={ruleForm.track}
                    onChange={(e) => setRuleForm((p) => ({ ...p, track: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="content">Content (90d)</option>
                    <option value="conduct">Conduct (180d)</option>
                  </select>
                </div>
              </div>

              {ruleForm.action === 'timeout' && (
                <div>
                  <label htmlFor={`${fieldId}-timeout-dur`} className="block text-xs text-gray-300 mb-1">Timeout Duration (minutes)</label>
                  <input
                    id={`${fieldId}-timeout-dur`}
                    type="number"
                    min={1}
                    max={40320}
                    value={ruleForm.action_duration_minutes}
                    onChange={(e) =>
                      setRuleForm((p) => ({ ...p, action_duration_minutes: e.target.value }))
                    }
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
              )}

              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-exempt-ch`} className="block text-xs text-gray-300 mb-1">Exempt Channels</label>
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2 py-1 text-xs text-white"
                  >
                    {textChannels.map((c) => (
                      <option key={c.id} value={c.id}>
                        #{c.name}
                      </option>
                    ))}
                  </select>
                  <p className="text-[10px] text-gray-500 mt-1">
                    Hold Ctrl/Cmd to pick multiple ({ruleForm.exempt_channel_ids.length} selected)
                  </p>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-exempt-roles`} className="block text-xs text-gray-300 mb-1">Exempt Roles</label>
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2 py-1 text-xs text-white"
                  >
                    {roles.map((r) => (
                      <option key={r.id} value={r.id}>
                        @{r.name}
                      </option>
                    ))}
                  </select>
                  <p className="text-[10px] text-gray-500 mt-1">
                    Hold Ctrl/Cmd to pick multiple ({ruleForm.exempt_role_ids.length} selected)
                  </p>
                </div>
              </div>

              <label className="flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={ruleForm.enabled}
                  onChange={(e) => setRuleForm((p) => ({ ...p, enabled: e.target.checked }))}
                  className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
                />
                Rule enabled
              </label>

              <div className="flex gap-2">
                <button
                  type="submit"
                  disabled={busy}
                  className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
                >
                  {busy ? 'Saving...' : ruleForm.id ? 'Update Rule' : 'Create Rule'}
                </button>
                {ruleForm.id && (
                  <button
                    type="button"
                    onClick={() => setRuleForm(EMPTY_RULE)}
                    className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3 py-2 text-xs font-semibold text-gray-100"
                  >
                    Cancel
                  </button>
                )}
              </div>
            </form>

            <div className="lg:col-span-3 bg-gray-800 border border-gray-700 rounded-xl divide-y divide-gray-700/70">
              {rules.length === 0 ? (
                <p className="p-8 text-center text-sm text-gray-400">
                  No automod rules yet. Start new rules in <strong>Shadow</strong> mode, verify hits in{' '}
                  <code className="text-indigo-300">#mod-log</code>, and promote to Soft or Enforce when confident.
                </p>
              ) : (
                rules.map((r) => (
                  <div key={r.id} className="p-4 flex flex-wrap items-start justify-between gap-3">
                    <div className="space-y-1 min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <p className="text-sm font-semibold text-white">{r.name}</p>
                        <span
                          className={`rounded-full border px-2 py-0.5 text-[11px] font-semibold uppercase ${
                            TIER_BADGES[r.tier] || 'bg-gray-700 text-gray-200 border-gray-600'
                          }`}
                        >
                          {r.tier}
                        </span>
                        <span className="rounded-full bg-gray-700 px-2 py-0.5 text-[11px] text-gray-200">
                          {RULE_TYPE_LABELS[r.rule_type] || r.rule_type}
                        </span>
                        {!r.enabled && (
                          <span className="rounded-full bg-gray-900 border border-gray-700 px-2 py-0.5 text-[11px] text-gray-400">
                            Paused
                          </span>
                        )}
                      </div>
                      <p
                        className={`text-xs text-gray-300 break-all ${
                          r.rule_type === 'regex' || r.rule_type === 'keyword' ? 'font-mono' : ''
                        }`}
                      >
                        {formatRuleSummary(r)}
                      </p>
                      <p className="text-[11px] text-gray-400">
                        Action: <strong className="text-gray-200">{r.action}</strong>
                        {r.action_duration_minutes ? ` (${r.action_duration_minutes}m)` : ''} · Track:{' '}
                        <span className="capitalize">{r.track}</span> · Hits:{' '}
                        <strong className="text-gray-200">{r.hit_count}</strong>
                        {r.last_triggered_at && (
                          <>
                            {' '}
                            (last <TimeDisplay value={r.last_triggered_at} />)
                          </>
                        )}
                      </p>
                    </div>
                    <div className="flex items-center gap-1.5 shrink-0">
                      {r.tier !== 'enforce' && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => setPromoteTarget(r)}
                          title={`Promote from ${r.tier} to ${r.tier === 'shadow' ? 'soft' : 'enforce'}`}
                          className="inline-flex items-center gap-1 rounded-lg bg-amber-600 hover:bg-amber-500 px-2.5 py-1.5 text-xs font-semibold text-on-accent"
                        >
                          <ArrowTrendingUpIcon className="h-3.5 w-3.5" />
                          Promote
                        </button>
                      )}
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
                        className="p-1.5 rounded-lg bg-gray-700 hover:bg-gray-600 text-gray-200"
                        title="Edit rule"
                        aria-label={`Edit rule ${r.name}`}
                      >
                        <PencilSquareIcon className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => setDeleteRuleTarget(r)}
                        className="p-1.5 rounded-lg bg-rose-900/50 hover:bg-rose-800/70 text-rose-200"
                        title="Delete rule"
                        aria-label={`Delete rule ${r.name}`}
                      >
                        <TrashIcon className="h-4 w-4" />
                      </button>
                    </div>
                  </div>
                ))
              )}
            </div>
          </div>
        )}

        {/* Tab 2: Live Dry-Run Tester */}
        {tab === 'tester' && (
          <div
            id={`${fieldId}-panel-tester`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-tester`}
            className="bg-gray-800 border border-gray-700 rounded-xl p-6 space-y-4"
          >
            <h3 className="text-sm font-semibold text-white flex items-center gap-2">
              <BeakerIcon className="h-5 w-5 text-indigo-400" />
              Dry-Run Message Against Enabled Rules
            </h3>
            <form onSubmit={handleRunTest} className="space-y-3">
              <textarea
                aria-label="Sample message for dry-run check"
                rows={3}
                value={testContent}
                onChange={(e) => setTestContent(e.target.value)}
                placeholder="Paste a sample message (including Unicode homoglyphs, spaced-out letters, or links)..."
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3.5 py-2.5 text-sm text-white"
              />
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-test-mentions`} className="block text-xs text-gray-300 mb-1">Simulated Mentions</label>
                  <input
                    id={`${fieldId}-test-mentions`}
                    type="number"
                    min={0}
                    max={100}
                    value={testMentions}
                    onChange={(e) => setTestMentions(e.target.value)}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
                <div>
                  <label htmlFor={`${fieldId}-test-msgs`} className="block text-xs text-gray-300 mb-1">Simulated Recent Messages</label>
                  <input
                    id={`${fieldId}-test-msgs`}
                    type="number"
                    min={1}
                    max={100}
                    value={testSimMsgs}
                    onChange={(e) => setTestSimMsgs(e.target.value)}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
                <div>
                  <label htmlFor={`${fieldId}-test-ch`} className="block text-xs text-gray-300 mb-1">Channel (tests exemptions)</label>
                  <select
                    id={`${fieldId}-test-ch`}
                    value={testChannel}
                    onChange={(e) => setTestChannel(e.target.value)}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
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
                className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
              >
                {busy ? 'Testing...' : 'Run Dry-Run Check'}
              </button>
            </form>

            {testResult && (
              <div className="space-y-3 border-t border-gray-700 pt-4">
                <div className="rounded-lg bg-gray-900 border border-gray-700 p-3 text-xs space-y-1">
                  <p className="text-gray-400">
                    Normalized text:{' '}
                    <code className="text-indigo-300">{testResult.normalized.normalized || '(empty)'}</code>
                  </p>
                  <p className="text-gray-400">
                    Space-collapsed:{' '}
                    <code className="text-indigo-300">{testResult.normalized.collapsed || '(empty)'}</code>
                  </p>
                </div>
                {testResult.matches.length === 0 ? (
                  <p className="text-sm text-emerald-300">No enabled rules matched this message.</p>
                ) : (
                  <div className="space-y-2">
                    {testResult.matches.map((m) => (
                      <div
                        key={m.rule_id}
                        className="rounded-lg bg-amber-950/40 border border-amber-600/50 p-3 text-xs flex flex-wrap items-center justify-between gap-2"
                      >
                        <div>
                          <p className="font-semibold text-amber-200">
                            <ExclamationTriangleIcon className="h-4 w-4 inline mr-1" />
                            {m.rule_name} ({m.rule_type})
                          </p>
                          <p className="text-gray-200 mt-0.5">{m.matched_detail}</p>
                        </div>
                        <span className="rounded-full bg-gray-900 border border-gray-700 px-2.5 py-0.5 uppercase font-semibold text-amber-200">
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

        {/* Tab 3: Advisory Escalation Ladder */}
        {tab === 'escalation' && (
          <div
            id={`${fieldId}-panel-escalation`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-escalation`}
            className="grid grid-cols-1 lg:grid-cols-5 gap-6"
          >
            <form
              onSubmit={handleSaveTier}
              className="lg:col-span-2 bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3.5 h-fit"
            >
              <h3 className="text-sm font-semibold text-white">
                {tierForm.id ? `Edit Tier #${tierForm.id}` : 'Add Escalation Tier'}
              </h3>
              <p className="text-xs text-gray-400">
                Advisory thresholds help staff stay consistent. Content track decays over 90 days; Conduct track decays over 180 days (full weight for 30 days, 50% thereafter).
              </p>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-tier-track`} className="block text-xs text-gray-300 mb-1">Track</label>
                  <select
                    id={`${fieldId}-tier-track`}
                    value={tierForm.track}
                    onChange={(e) => setTierForm((p) => ({ ...p, track: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="content">Content (90d)</option>
                    <option value="conduct">Conduct (180d)</option>
                  </select>
                </div>
                <div>
                  <label htmlFor={`${fieldId}-tier-order`} className="block text-xs text-gray-300 mb-1">Tier Order</label>
                  <input
                    id={`${fieldId}-tier-order`}
                    type="number"
                    min={1}
                    max={50}
                    required
                    value={tierForm.tier_order}
                    onChange={(e) => setTierForm((p) => ({ ...p, tier_order: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
              </div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={`${fieldId}-tier-sev`} className="block text-xs text-gray-300 mb-1">Severity Threshold</label>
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                  />
                </div>
                <div>
                  <label htmlFor={`${fieldId}-tier-action`} className="block text-xs text-gray-300 mb-1">Recommended Action</label>
                  <select
                    id={`${fieldId}-tier-action`}
                    value={tierForm.recommended_action}
                    onChange={(e) =>
                      setTierForm((p) => ({ ...p, recommended_action: e.target.value }))
                    }
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-2.5 py-2 text-xs text-white"
                  >
                    <option value="warn">Warn</option>
                    <option value="timeout">Timeout</option>
                    <option value="kick">Kick</option>
                    <option value="ban">Ban</option>
                  </select>
                </div>
              </div>
              <div>
                <label htmlFor={`${fieldId}-tier-label`} className="block text-xs text-gray-300 mb-1">Label</label>
                <input
                  id={`${fieldId}-tier-label`}
                  type="text"
                  required
                  maxLength={80}
                  value={tierForm.label}
                  onChange={(e) => setTierForm((p) => ({ ...p, label: e.target.value }))}
                  placeholder="e.g. Tier 2 — 1-Hour Cooldown"
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                />
              </div>
              <div>
                <label htmlFor={`${fieldId}-tier-dur`} className="block text-xs text-gray-300 mb-1">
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
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
                />
              </div>
              <div className="flex gap-2">
                <button
                  type="submit"
                  disabled={busy}
                  className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-4 py-2 text-xs font-semibold text-white"
                >
                  {busy ? 'Saving...' : tierForm.id ? 'Update Tier' : 'Add Tier'}
                </button>
                {tierForm.id && (
                  <button
                    type="button"
                    onClick={() => setTierForm(EMPTY_TIER)}
                    className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3 py-2 text-xs font-semibold text-gray-100"
                  >
                    Cancel
                  </button>
                )}
              </div>
            </form>

            <div className="lg:col-span-3 space-y-4">
              {['content', 'conduct'].map((track) => {
                const trackTiers = tiers.filter((t) => t.track === track);
                return (
                  <div
                    key={track}
                    className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden"
                  >
                    <div className="px-4 py-3 bg-gray-900/70 border-b border-gray-700 flex items-center justify-between">
                      <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-300">
                        {track === 'content' ? 'Content Track (90-day decay)' : 'Conduct Track (180-day decay)'}
                      </h4>
                      <span className="text-xs text-gray-400">{trackTiers.length} tier(s)</span>
                    </div>
                    {trackTiers.length === 0 ? (
                      <p className="p-4 text-xs text-gray-400">
                        No escalation tiers configured for the {track} track yet.
                      </p>
                    ) : (
                      <div className="divide-y divide-gray-700/70">
                        {trackTiers.map((t) => (
                          <div
                            key={t.id}
                            className="px-4 py-3 flex items-center justify-between gap-3 text-xs"
                          >
                            <div>
                              <p className="font-semibold text-white">
                                #{t.tier_order} · {t.label}
                              </p>
                              <p className="text-gray-400">
                                Score ≥ <strong className="text-amber-300">{t.severity_threshold}</strong> →{' '}
                                <strong className="text-indigo-300 uppercase">{t.recommended_action}</strong>
                                {t.duration_minutes ? ` (${t.duration_minutes}m)` : ''}
                              </p>
                            </div>
                            <div className="flex gap-1.5">
                              <button
                                type="button"
                                onClick={() =>
                                  setTierForm({
                                    id: t.id,
                                    track: t.track,
                                    tier_order: String(t.tier_order),
                                    severity_threshold: String(t.severity_threshold),
                                    recommended_action: t.recommended_action,
                                    duration_minutes: t.duration_minutes ? String(t.duration_minutes) : '',
                                    label: t.label,
                                  })
                                }
                                title={`Edit escalation tier ${t.label}`}
                                aria-label={`Edit escalation tier ${t.label}`}
                                className="p-1.5 rounded bg-gray-700 hover:bg-gray-600 text-gray-200"
                              >
                                <PencilSquareIcon className="h-4 w-4" />
                              </button>
                              <button
                                type="button"
                                disabled={busy}
                                onClick={() => setDeleteTierTarget(t)}
                                title={`Delete escalation tier ${t.label}`}
                                aria-label={`Delete escalation tier ${t.label}`}
                                className="p-1.5 rounded bg-rose-900/50 hover:bg-rose-800/70 text-rose-200 disabled:opacity-50"
                              >
                                <TrashIcon className="h-4 w-4" />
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

      <ConfirmDialog
        open={Boolean(promoteTarget)}
        variant="warning"
        title={`Promote "${promoteTarget?.name}" to ${promoteTarget?.tier === 'shadow' ? 'Soft' : 'Enforce'} tier?`}
        description={
          promoteTarget?.tier === 'shadow'
            ? `Promoting this rule from Shadow to Soft means matching messages will immediately be deleted and members will receive a gentle DM notice.`
            : `Promoting this rule from Soft to Enforce means matching messages will be deleted and the live "${promoteTarget?.action}" moderation action will execute automatically.`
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
