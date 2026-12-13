/**
 * Shared non-component helpers, constants, and status normalizers for
 * Rehearsal Studio, RehearsalBanner, and Stage 0 setup integration.
 */

export const REHEARSAL_UPDATED_EVENT = 'wlm:rehearsal-updated';

export function emitRehearsalUpdated() {
  if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function') {
    window.dispatchEvent(new CustomEvent(REHEARSAL_UPDATED_EVENT));
  }
}

export function isStagedSyntheticId(value) {
  return typeof value === 'string' && value.trim().startsWith('staged:');
}

export function formatObservationDuration(seconds) {
  const secs = Number(seconds);
  if (!Number.isFinite(secs) || secs <= 0) return 'Just started';
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${mins}m`;
  if (mins > 0) return `${mins}m`;
  return `${Math.max(1, Math.floor(secs))}s`;
}

export const ACTION_TYPE_META = Object.freeze({
  create_category: {
    label: 'Category',
    pluralLabel: 'Categories',
    badgeClass: 'bg-accent-soft text-accent-ink border-accent-border',
    order: 1,
  },
  create_role: {
    label: 'Role',
    pluralLabel: 'Roles',
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    order: 2,
  },
  create_channel: {
    label: 'Channel',
    pluralLabel: 'Channels',
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
    order: 3,
  },
  post_panel: {
    label: 'Starter Panel',
    pluralLabel: 'Panels',
    badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
    order: 4,
  },
  grandfather_cutoff: {
    label: 'Grandfather Cutoff',
    pluralLabel: 'Grandfather Cutoffs',
    badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
    order: 5,
  },
});

export function getActionTypeMeta(actionType) {
  return (
    ACTION_TYPE_META[actionType] || {
      label: String(actionType || 'Action').replace(/_/g, ' '),
      pluralLabel: 'Actions',
      badgeClass: 'bg-inset text-ink-secondary border-line',
      order: 9,
    }
  );
}

export function orderedStagedActions(actions) {
  const rank = (action) => {
    if (action.action_type === 'create_category' && Array.isArray(action.payload?.staff_role_ids) &&
        action.payload.staff_role_ids.some((id) => String(id).startsWith('staged:'))) {
      return getActionTypeMeta('create_role').order + 0.5;
    }
    return getActionTypeMeta(action.action_type).order;
  };
  return [...(Array.isArray(actions) ? actions : [])].sort((a, b) =>
    rank(a) - rank(b) || String(a.created_at || '').localeCompare(String(b.created_at || ''))
  );
}

export function normalizeReadinessStatus(status) {
  const key = String(status || '').toLowerCase();
  if (key === 'pass' || key === 'ok' || key === 'ready') {
    return {
      key: 'pass',
      label: 'Ready',
      badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
      iconColor: 'text-sage-ink',
    };
  }
  if (key === 'block' || key === 'blocker' || key === 'fail' || key === 'error') {
    return {
      key: 'blocker',
      label: 'Blocker',
      badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
      iconColor: 'text-clay-ink',
    };
  }
  if (key === 'warn' || key === 'warning') {
    return {
      key: 'warn',
      label: 'Review',
      badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
      iconColor: 'text-ochre-ink',
    };
  }
  return {
    key: 'info',
    label: 'Info',
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
    iconColor: 'text-sky-ink',
  };
}

export function stagedRecoveryMessage(action) {
  if (action.status === 'applying' || action.status === 'needs_review') {
    return action.error_message || 'Delivery is unconfirmed. Check Discord before removing this item or staging it again.';
  }
  if (action.status === 'binding' || (action.status === 'failed' && action.applied_resource_id)) {
    return [action.error_message, `Go Live will retry using Discord resource ${action.applied_resource_id}.`]
      .filter(Boolean).join(' ');
  }
  if (action.status === 'failed') return action.error_message || 'This step failed. Correct the issue and retry Go Live.';
  return null;
}

export function normalizeGoLiveStepStatus(status) {
  const key = String(status || '').toLowerCase();
  if (key === 'applied' || key === 'created' || key === 'ok') {
    return {
      key: 'applied',
      label: 'Applied',
      badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
    };
  }
  if (key === 'reused_existing' || key === 'reused') {
    return {
      key: 'reused_existing',
      label: 'Reused Existing',
      badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
    };
  }
  if (key === 'needs_review' || key === 'applying') {
    return {
      key: 'needs_review',
      label: 'Check Discord',
      badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (key === 'failed' || key === 'error') {
    return {
      key: 'failed',
      label: 'Failed',
      badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
    };
  }
  return {
    key: 'skipped',
    label: 'Skipped',
    badgeClass: 'bg-inset text-ink-secondary border-line',
  };
}

export const PERSONA_PRESETS = Object.freeze([
  {
    id: 'newcomer_with_pronouns',
    label: 'Newcomer w/ pronouns',
    displayName: 'Sam (she/her)',
    detail: 'Joined today with pronouns set',
    joinedDaysAgo: 0,
    isStaff: false,
  },
  {
    id: 'newcomer_no_pronouns',
    label: 'Newcomer missing pronouns',
    displayName: 'Casey',
    detail: 'Joined today without pronouns',
    joinedDaysAgo: 0,
    isStaff: false,
  },
  {
    id: 'veteran_no_pronouns',
    label: '2-yr Veteran missing pronouns',
    displayName: 'Jordan',
    detail: 'Joined 2+ years ago, holds @Member',
    joinedDaysAgo: 760,
    isStaff: false,
  },
  {
    id: 'staff_no_pronouns',
    label: 'Moderator missing pronouns',
    displayName: 'Taylor (Mod)',
    detail: 'Staff role holder without pronouns',
    joinedDaysAgo: 980,
    isStaff: true,
  },
  {
    id: 'restricted_member',
    label: 'Restricted member',
    displayName: 'Noah',
    detail: 'Holds a moderation restriction role',
    joinedDaysAgo: 180,
    isStaff: false,
  },
]);

export const SIMULATOR_SCENARIOS = Object.freeze([
  {
    id: 'join',
    label: 'Join',
    description: 'Simulates what happens the moment this member joins the server.',
  },
  {
    id: 'nickname_change',
    label: 'Nickname edit',
    description: 'Tests pronoun verification and role transitions when a nickname changes.',
  },
  {
    id: 'enforcement_sweep',
    label: 'Enforcement sweep',
    description: 'Checks whether hourly pronoun enforcement would leave or move this member.',
  },
  {
    id: 'command_access',
    label: 'Command access',
    description: 'Audits which member and staff slash commands this person can run.',
  },
  {
    id: 'supporter_claim',
    label: 'Supporter claim',
    description: 'Tests Givebutter supporter role verification and restriction guards.',
  },
]);

export const SHADOW_EVENT_FILTERS = Object.freeze([
  { id: 'all', label: 'All', eventType: '' },
  {
    id: 'joins',
    label: 'Joins & Nicknames',
    eventType: 'member_join,nickname_update',
  },
  {
    id: 'enforcement',
    label: 'Enforcement & Reconcile',
    eventType: 'pronoun_enforcement,missed_join_reconcile',
  },
  {
    id: 'welcome',
    label: 'Welcome Wagon',
    eventType: 'welcome_checkin,welcome_graduation',
  },
  {
    id: 'automod',
    label: 'Automod',
    eventType: 'automod_trigger',
  },
  {
    id: 'levels',
    label: 'Levels',
    eventType: 'level_up',
  },
]);

export const SHADOW_EVENT_LABELS = Object.freeze({
  member_join: 'Member Join',
  nickname_update: 'Nickname Update',
  pronoun_enforcement: 'Pronoun Enforcement',
  missed_join_reconcile: 'Missed-Join Reconcile',
  welcome_checkin: 'Welcome Check-In',
  welcome_graduation: 'Welcome Graduation',
  automod_trigger: 'Automod Trigger',
  level_up: 'Level Up',
  supporter_grant: 'Supporter Grant',
  command_access: 'Command Access',
});

export function humanizeShadowEventType(eventType) {
  if (!eventType) return 'Event';
  return (
    SHADOW_EVENT_LABELS[eventType] ||
    String(eventType)
      .split('_')
      .filter(Boolean)
      .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
      .join(' ')
  );
}

export const SHADOW_SEVERITIES = Object.freeze([
  { id: '', label: 'All severities' },
  { id: 'circuit_breaker', label: 'Circuit Breaker' },
  { id: 'warning', label: 'Warning' },
  { id: 'action', label: 'Planned Action' },
  { id: 'info', label: 'Info' },
]);

export function getSeverityMeta(severity) {
  const key = String(severity || 'info').toLowerCase();
  if (key === 'circuit_breaker') {
    return {
      label: 'Circuit Breaker',
      badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
    };
  }
  if (key === 'warning') {
    return {
      label: 'Warning',
      badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (key === 'action') {
    return {
      label: 'Planned Action',
      badgeClass: 'bg-accent-soft text-accent-ink border-accent-border',
    };
  }
  return {
    label: 'Info',
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
  };
}
