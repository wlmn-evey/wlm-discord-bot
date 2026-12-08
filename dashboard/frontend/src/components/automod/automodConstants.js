export const RULE_TYPE_LABELS = {
  keyword: 'Keyword / Phrase',
  regex: 'Regex',
  spam_rate: 'Spam Rate',
  mention_limit: 'Mention Limit',
  link_filter: 'Link Filter',
};

export const TIER_BADGES = {
  shadow: 'bg-inset text-ink-secondary border-line-strong',
  soft: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  enforce: 'bg-clay-bg text-clay-ink border-clay-border',
};

export const PROPOSAL_STATUS_BADGES = {
  pending: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  approved: 'bg-sage-bg text-sage-ink border-sage-border',
  rejected: 'bg-clay-bg text-clay-ink border-clay-border',
  withdrawn: 'bg-inset text-ink-muted border-line',
};

export const ROLE_LABELS = {
  bot_owner: 'Bot Owner',
  admin: 'Admin',
  moderator: 'Moderator',
  welcome_wagon: 'Welcome Wagon',
};

export const DESTRUCTIVE_ENFORCE_ACTIONS = new Set(['timeout', 'kick', 'ban']);

export const EMPTY_RULE = {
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

export function formatRuleSummary(rule) {
  if (!rule) return 'Custom rule';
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

export function buildRulePayloadFromForm(form, tierOverride = null) {
  let config = {};
  if (form.rule_type === 'spam_rate') {
    config = {
      max_messages: Number(form.max_messages),
      window_seconds: Number(form.window_seconds),
    };
  } else if (form.rule_type === 'mention_limit') {
    config = { max_mentions: Number(form.max_mentions) };
  } else if (form.rule_type === 'link_filter') {
    config = { mode: form.link_mode };
  }
  return {
    name: form.name.trim(),
    rule_type: form.rule_type,
    pattern: form.pattern.trim(),
    config,
    tier: tierOverride || form.tier,
    action: form.action,
    action_duration_minutes:
      form.action === 'timeout' && form.action_duration_minutes
        ? Number(form.action_duration_minutes)
        : null,
    track: form.track,
    exempt_channel_ids: form.exempt_channel_ids || [],
    exempt_role_ids: form.exempt_role_ids || [],
    enabled: form.enabled ?? true,
  };
}

export function allowedPromotionTiers(currentTier) {
  if (currentTier === 'shadow') {
    return [
      { value: 'soft', label: 'Soft (delete + DM)' },
      { value: 'enforce', label: 'Enforce (delete + action)' },
    ];
  }
  if (currentTier === 'soft') {
    return [{ value: 'enforce', label: 'Enforce (delete + action)' }];
  }
  return [];
}

export function enforcePermissionHint(action) {
  if (action === 'ban') {
    return 'Enacting an enforce ban rule requires live Discord Ban Members (or Administrator) permission.';
  }
  if (action === 'kick') {
    return 'Enacting an enforce kick rule requires live Discord Kick Members (or Administrator) permission.';
  }
  if (action === 'timeout') {
    return 'Enacting an enforce timeout rule requires live Discord Moderate Members (or Administrator) permission.';
  }
  return null;
}

export function formatRoleLabel(role) {
  if (!role) return 'Staff';
  const key = String(role).toLowerCase();
  return ROLE_LABELS[key] || role;
}
