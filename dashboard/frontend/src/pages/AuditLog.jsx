import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { AnimatePresence, motion } from 'motion/react';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  ChatBubbleLeftRightIcon,
  CheckIcon,
  ClipboardDocumentIcon,
  ClipboardDocumentListIcon,
  Cog6ToothIcon,
  CommandLineIcon,
  ComputerDesktopIcon,
  CpuChipIcon,
  ExclamationTriangleIcon,
  EyeIcon,
  FlagIcon,
  FunnelIcon,
  GlobeAltIcon,
  HeartIcon,
  KeyIcon,
  LockClosedIcon,
  MagnifyingGlassIcon,
  MegaphoneIcon,
  ServerStackIcon,
  ShieldCheckIcon,
  ShieldExclamationIcon,
  SparklesIcon,
  TableCellsIcon,
  TrophyIcon,
  UserCircleIcon,
  UserIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { useDossier } from '../context/DossierContext';
import { usePreferences } from '../context/PreferencesContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import ModalPortal from '../components/ModalPortal';
import { useModalEscape } from '../components/modalStack';
import {
  formatLocalDateTime,
  formatNumber,
  parseTimestamp,
  safeHttpsUrl,
} from '../utils/format';

const PAGE_SIZE_OPTIONS = [25, 50, 100];
const DEFAULT_PAGE_SIZE = 50;
const FILTER_DEBOUNCE_MS = 250;

const CATEGORY_META = {
  config: {
    label: 'Config',
    icon: Cog6ToothIcon,
    badgeClass: 'bg-inset text-ink-secondary border-line',
  },
  roles: {
    label: 'Roles',
    icon: TableCellsIcon,
    badgeClass: 'bg-accent-soft text-accent-ink border-accent-border',
  },
  xp: {
    label: 'XP',
    icon: TrophyIcon,
    badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
  },
  privacy: {
    label: 'Privacy',
    icon: LockClosedIcon,
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
  },
  donations: {
    label: 'Donations',
    icon: HeartIcon,
    badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
  },
  moderation: {
    label: 'Moderation',
    icon: FlagIcon,
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
  automod: {
    label: 'Automod',
    icon: ShieldExclamationIcon,
    badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
  },
  onboarding: {
    label: 'Onboarding',
    icon: SparklesIcon,
    badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
  },
  announcements: {
    label: 'Announcements',
    icon: MegaphoneIcon,
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
  },
  community: {
    label: 'Community',
    icon: ChatBubbleLeftRightIcon,
    badgeClass: 'bg-accent-soft text-accent-ink border-accent-border',
  },
  security: {
    label: 'Security',
    icon: ShieldCheckIcon,
    badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
  },
  owner: {
    label: 'Owner',
    icon: KeyIcon,
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
};

const DEFAULT_CATEGORY_ORDER = [
  'config',
  'roles',
  'xp',
  'privacy',
  'donations',
  'moderation',
  'automod',
  'onboarding',
  'announcements',
  'community',
  'security',
  'owner',
];

const SOURCE_META = {
  dashboard: {
    label: 'Dashboard',
    icon: ComputerDesktopIcon,
    badgeClass: 'bg-accent-soft text-accent-ink border-accent-border',
  },
  discord: {
    label: 'Discord',
    icon: CommandLineIcon,
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
  },
  system: {
    label: 'System',
    icon: CpuChipIcon,
    badgeClass: 'bg-inset text-ink-secondary border-line',
  },
  api: {
    label: 'API',
    icon: ServerStackIcon,
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
};

const SOURCE_ORDER = ['dashboard', 'discord', 'system', 'api'];

const TARGET_TYPE_LABELS = {
  member: 'Member',
  role: 'Role',
  channel: 'Channel',
  guild: 'Server',
  network: 'Network',
  case: 'Case',
  appeal: 'Appeal',
  flag: 'Flag',
  rule: 'Automod Rule',
  tier: 'Escalation Tier',
  template: 'Template',
  dsr: 'Data Request',
  donor_link: 'Donor Link',
  question: 'Q&A Question',
  answer: 'Q&A Answer',
  suggestion: 'Suggestion',
  inquiry: 'Ask a Mod',
  scheduled_message: 'Scheduled Post',
  self_role_group: 'Self-Role Group',
  census_category: 'Census Category',
  rampage: 'Goose Rampage',
  session: 'Session',
  backup: 'Backup',
  settings: 'Settings',
};

function isDiscordSnowflake(value) {
  if (value === null || value === undefined) return false;
  return /^\d{15,22}$/.test(String(value).trim());
}

function isDigitsOnly(value) {
  if (!value) return true;
  return /^\d{1,22}$/.test(String(value).trim());
}

function isGlobalEvent(entry) {
  return entry && String(entry.guild_id) === '0';
}

function getCategoryMeta(categoryId, serverLabel = null) {
  const meta = CATEGORY_META[categoryId];
  if (meta) {
    return { ...meta, label: serverLabel || meta.label };
  }
  const fallbackLabel =
    serverLabel ||
    String(categoryId || 'Other')
      .split('_')
      .filter(Boolean)
      .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
      .join(' ');
  return {
    label: fallbackLabel,
    icon: ClipboardDocumentListIcon,
    badgeClass: 'bg-inset text-ink-secondary border-line',
  };
}

function getSourceMeta(sourceId) {
  return (
    SOURCE_META[sourceId] || {
      label: sourceId ? String(sourceId) : 'Unknown',
      icon: ServerStackIcon,
      badgeClass: 'bg-inset text-ink-secondary border-line',
    }
  );
}

function formatTargetType(targetType) {
  if (!targetType) return null;
  if (TARGET_TYPE_LABELS[targetType]) return TARGET_TYPE_LABELS[targetType];
  return String(targetType)
    .split('_')
    .filter(Boolean)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');
}

function formatActionHeading(action) {
  if (!action) return 'Audit Event';
  const raw = String(action).trim();
  const dotIdx = raw.indexOf('.');
  const body = dotIdx >= 0 ? raw.slice(dotIdx + 1) : raw;
  return body
    .split(/[._\s]+/)
    .filter(Boolean)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');
}

function formatUtcTimestamp(value) {
  const date = parseTimestamp(value);
  if (!date) return 'Unknown UTC';
  return `${date.toISOString().replace('T', ' ').slice(0, 19)} UTC`;
}

function formatDetailKey(key) {
  return String(key)
    .replace(/_/g, ' ')
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

function CategoryBadge({ categoryId, label = null }) {
  const meta = getCategoryMeta(categoryId, label);
  const Icon = meta.icon;
  return (
    <span
      className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 text-xs font-semibold whitespace-nowrap ${meta.badgeClass}`}
    >
      <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      <span>{meta.label}</span>
    </span>
  );
}

function SourceBadge({ sourceId }) {
  const meta = getSourceMeta(sourceId);
  const Icon = meta.icon;
  return (
    <span
      className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-[11px] font-semibold whitespace-nowrap ${meta.badgeClass}`}
    >
      <Icon className="h-3 w-3 shrink-0" aria-hidden="true" />
      <span>{meta.label}</span>
    </span>
  );
}

function CopyButton({ value, label, copiedLabel = 'Copied' }) {
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef(null);

  useEffect(
    () => () => {
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
    },
    []
  );

  const handleCopy = async () => {
    if (!value) return;
    if (!navigator.clipboard?.writeText) {
      return;
    }
    try {
      await navigator.clipboard.writeText(String(value));
      setCopied(true);
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts
    }
  };

  return (
    <button
      type="button"
      onClick={handleCopy}
      className="wlm-pressable inline-flex items-center gap-1 rounded-md border border-line bg-canvas hover:bg-hover px-2 py-1 text-[11px] font-semibold text-ink-secondary hover:text-ink"
      aria-label={copied ? copiedLabel : label}
    >
      {copied ? (
        <CheckIcon className="h-3.5 w-3.5 text-sage-ink" aria-hidden="true" />
      ) : (
        <ClipboardDocumentIcon className="h-3.5 w-3.5" aria-hidden="true" />
      )}
      <span>{copied ? copiedLabel : label}</span>
    </button>
  );
}

function AuditDetailDrawer({
  entry,
  categoryLabels,
  onClose,
  onOpenDossier,
  onFilterByActor,
  onFilterByAction,
  onFilterByTargetUser,
}) {
  const { isCalmMotion } = usePreferences();
  const toast = useToast();
  const drawerRef = useRef(null);
  const closeBtnRef = useRef(null);
  const copyJsonTimerRef = useRef(null);
  const titleId = useId();
  const [copiedJson, setCopiedJson] = useState(false);

  const isOpen = Boolean(entry);
  useFocusTrap(drawerRef, isOpen, { initialFocusRef: closeBtnRef });
  useModalEscape(isOpen, onClose, false);

  useEffect(() => {
    setCopiedJson(false);
    if (copyJsonTimerRef.current) {
      window.clearTimeout(copyJsonTimerRef.current);
      copyJsonTimerRef.current = null;
    }
  }, [entry?.id]);

  useEffect(
    () => () => {
      if (copyJsonTimerRef.current) window.clearTimeout(copyJsonTimerRef.current);
    },
    []
  );

  const handleCopyEventJson = async () => {
    if (!entry) return;
    try {
      if (!navigator.clipboard?.writeText) {
        throw new Error('Clipboard API unavailable');
      }
      await navigator.clipboard.writeText(JSON.stringify(entry, null, 2));
      setCopiedJson(true);
      toast.success(`Copied event #${entry.id} JSON to clipboard.`);
      if (copyJsonTimerRef.current) window.clearTimeout(copyJsonTimerRef.current);
      copyJsonTimerRef.current = window.setTimeout(() => setCopiedJson(false), 1800);
    } catch {
      toast.error('Clipboard access is unavailable in this browser context.');
    }
  };

  const detailEntries = useMemo(() => {
    if (!entry?.details || typeof entry.details !== 'object' || Array.isArray(entry.details)) {
      return [];
    }
    return Object.entries(entry.details);
  }, [entry]);

  const actorAvatar = entry ? safeHttpsUrl(entry.actor_avatar_url) : null;
  const targetAvatar = entry ? safeHttpsUrl(entry.target_avatar_url) : null;
  const actorHasSnowflake = entry ? isDiscordSnowflake(entry.actor_id) : false;
  const targetHasSnowflake = entry ? isDiscordSnowflake(entry.target_user_id) : false;
  const hasActorId = entry && entry.actor_id !== null && entry.actor_id !== undefined && String(entry.actor_id) !== '';
  const isErasedActor = Boolean(entry && entry.actor_name === '[erased]');

  const panelMotionProps = isCalmMotion
    ? {
        initial: { opacity: 0 },
        animate: { opacity: 1 },
        exit: { opacity: 0 },
        transition: { duration: 0.08 },
      }
    : {
        initial: { x: '100%', opacity: 0.92 },
        animate: { x: 0, opacity: 1 },
        exit: { x: '100%', opacity: 0.92 },
        transition: { duration: 0.22, ease: [0.22, 1, 0.36, 1] },
      };

  const backdropMotionProps = isCalmMotion
    ? {
        initial: { opacity: 0 },
        animate: { opacity: 1 },
        exit: { opacity: 0 },
        transition: { duration: 0.08 },
      }
    : {
        initial: { opacity: 0 },
        animate: { opacity: 1 },
        exit: { opacity: 0 },
        transition: { duration: 0.18 },
      };

  return (
    <ModalPortal>
      <AnimatePresence>
        {isOpen && (
        <div
          className="fixed inset-0 z-50 flex justify-end"
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
        >
          <motion.div
            {...backdropMotionProps}
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={onClose}
            aria-hidden="true"
          />

          <motion.div
            ref={drawerRef}
            tabIndex={-1}
            {...panelMotionProps}
            className="relative z-10 w-full max-w-2xl bg-card border-l border-line h-full flex flex-col overflow-hidden focus:outline-none"
          >
            {/* Drawer Header */}
            <div className="px-5 sm:px-6 py-4 bg-rail border-b border-line space-y-3">
              <div className="flex items-start justify-between gap-3">
                <div className="min-w-0 space-y-1.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-xs font-semibold text-ink-muted tabular-nums">
                      Event #{formatNumber(entry.id)}
                    </span>
                    <CategoryBadge
                      categoryId={entry.category}
                      label={categoryLabels[entry.category]}
                    />
                    <SourceBadge sourceId={entry.source} />
                    {isGlobalEvent(entry) && (
                      <span className="inline-flex items-center gap-1 rounded-md border border-ochre-border bg-ochre-bg px-2 py-0.5 text-[11px] font-semibold text-ochre-ink">
                        <GlobeAltIcon className="h-3 w-3 shrink-0" aria-hidden="true" />
                        Global Owner Event
                      </span>
                    )}
                  </div>
                  <h2
                    id={titleId}
                    className="font-display text-lg sm:text-xl font-extrabold text-ink tracking-tight"
                  >
                    {formatActionHeading(entry.action)}
                  </h2>
                  <p className="font-mono text-xs text-ink-muted break-all">{entry.action}</p>
                </div>

                <button
                  ref={closeBtnRef}
                  type="button"
                  onClick={onClose}
                  aria-label="Close audit event details"
                  className="wlm-pressable shrink-0 rounded-lg border border-line bg-card hover:bg-hover p-2 text-ink-secondary hover:text-ink"
                >
                  <XMarkIcon className="h-4 w-4" aria-hidden="true" />
                </button>
              </div>

              <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-muted font-mono tabular-nums">
                <TimeDisplay value={entry.created_at} mode="relative" />
                <span aria-hidden="true">·</span>
                <span>{formatLocalDateTime(entry.created_at)}</span>
                <span aria-hidden="true">·</span>
                <span>{formatUtcTimestamp(entry.created_at)}</span>
              </div>
            </div>

            {/* Scrollable Body */}
            <div className="flex-1 overflow-y-auto px-5 sm:px-6 py-5 space-y-5">
              {/* Full Summary */}
              <section aria-label="Event summary" className="space-y-1.5">
                <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Summary
                </h3>
                <div className="wlm-ledger rounded-lg px-4 py-3 text-sm text-ink leading-relaxed">
                  {entry.summary || 'No summary text recorded.'}
                </div>
              </section>

              {/* Actor & Target Identity Cards */}
              <section
                aria-label="Actor and target identities"
                className="grid grid-cols-1 sm:grid-cols-2 gap-3"
              >
                {/* Actor Card */}
                <div className="wlm-ledger rounded-lg p-4 space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Actor
                    </span>
                    <SourceBadge sourceId={entry.source} />
                  </div>
                  <div className="flex items-center gap-3 min-w-0">
                    {actorAvatar ? (
                      <img
                        src={actorAvatar}
                        alt={entry.actor_name || 'Actor avatar'}
                        className="h-10 w-10 rounded-full border border-line object-cover shrink-0"
                      />
                    ) : !isErasedActor && (entry.source === 'system' || !hasActorId) ? (
                      <CpuChipIcon className="h-9 w-9 text-ink-muted shrink-0" aria-hidden="true" />
                    ) : (
                      <UserCircleIcon
                        className="h-10 w-10 text-ink-muted shrink-0"
                        aria-hidden="true"
                      />
                    )}
                    <div className="min-w-0">
                      <p className="text-sm font-semibold text-ink truncate">
                        {entry.actor_name || (hasActorId ? `User ${entry.actor_id}` : 'System')}
                      </p>
                      <p className="font-mono text-xs text-ink-muted truncate">
                        {isErasedActor
                          ? 'Anonymized (GDPR erased)'
                          : hasActorId
                            ? `ID ${entry.actor_id}`
                            : 'Automated / System'}
                      </p>
                    </div>
                  </div>
                  {(hasActorId || actorHasSnowflake) && (
                    <div className="flex flex-wrap items-center gap-2 pt-1 border-t border-line">
                      {hasActorId && (
                        <CopyButton value={entry.actor_id} label="Copy ID" copiedLabel="Copied ID" />
                      )}
                      {actorHasSnowflake && (
                        <button
                          type="button"
                          onClick={() => onOpenDossier(entry.actor_id, entry.actor_name)}
                          className="wlm-pressable inline-flex items-center gap-1 rounded-md border border-accent-border bg-accent-soft hover:bg-accent-soft-hover px-2.5 py-1 text-[11px] font-semibold text-accent-ink"
                        >
                          <UserIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Open Dossier
                        </button>
                      )}
                    </div>
                  )}
                </div>

                {/* Target Card */}
                <div className="wlm-ledger rounded-lg p-4 space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Target
                    </span>
                    {entry.target_type && (
                      <span className="inline-flex items-center rounded-md border border-line bg-inset px-1.5 py-0.5 font-mono text-[11px] font-semibold text-ink-secondary">
                        {formatTargetType(entry.target_type)}
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-3 min-w-0">
                    {targetAvatar ? (
                      <img
                        src={targetAvatar}
                        alt={entry.target_label || 'Target avatar'}
                        className="h-10 w-10 rounded-full border border-line object-cover shrink-0"
                      />
                    ) : targetHasSnowflake ? (
                      <UserCircleIcon
                        className="h-10 w-10 text-ink-muted shrink-0"
                        aria-hidden="true"
                      />
                    ) : (
                      <ClipboardDocumentListIcon
                        className="h-9 w-9 text-ink-muted shrink-0"
                        aria-hidden="true"
                      />
                    )}
                    <div className="min-w-0">
                      <p className="text-sm font-semibold text-ink truncate">
                        {entry.target_label || entry.target_id || 'Server Scope'}
                      </p>
                      <p className="font-mono text-xs text-ink-muted truncate">
                        {entry.target_id
                          ? `Target ID ${entry.target_id}`
                          : entry.target_user_id
                            ? `Member ID ${entry.target_user_id}`
                            : isGlobalEvent(entry)
                              ? 'Platform-wide (All Servers)'
                              : `Guild ${entry.guild_id}`}
                      </p>
                    </div>
                  </div>
                  {(entry.target_id || targetHasSnowflake) && (
                    <div className="flex flex-wrap items-center gap-2 pt-1 border-t border-line">
                      {(entry.target_id || entry.target_user_id) && (
                        <CopyButton
                          value={entry.target_id || entry.target_user_id}
                          label="Copy ID"
                          copiedLabel="Copied ID"
                        />
                      )}
                      {targetHasSnowflake && (
                        <button
                          type="button"
                          onClick={() => onOpenDossier(entry.target_user_id, entry.target_label)}
                          className="wlm-pressable inline-flex items-center gap-1 rounded-md border border-accent-border bg-accent-soft hover:bg-accent-soft-hover px-2.5 py-1 text-[11px] font-semibold text-accent-ink"
                        >
                          <UserIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Open Dossier
                        </button>
                      )}
                    </div>
                  )}
                </div>
              </section>

              {/* Structured Details Table */}
              <section aria-label="Structured event details" className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Sanitized Metadata Details
                  </h3>
                  <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                    {formatNumber(detailEntries.length)}{' '}
                    {detailEntries.length === 1 ? 'field' : 'fields'}
                  </span>
                </div>

                <div className="wlm-ledger rounded-lg overflow-hidden divide-y divide-line">
                  {detailEntries.length === 0 ? (
                    <p className="px-4 py-4 text-xs text-ink-muted">
                      No additional structured metadata was recorded for this event.
                    </p>
                  ) : (
                    detailEntries.map(([key, value]) => {
                      const isNested = value !== null && typeof value === 'object';
                      return (
                        <div
                          key={key}
                          className="grid grid-cols-1 sm:grid-cols-12 gap-1.5 sm:gap-4 px-4 py-2.5 text-xs"
                        >
                          <div className="sm:col-span-4 min-w-0">
                            <span className="font-semibold text-ink-secondary block">
                              {formatDetailKey(key)}
                            </span>
                            <span className="font-mono text-[11px] text-ink-muted break-all">
                              {key}
                            </span>
                          </div>
                          <div className="sm:col-span-8 min-w-0">
                            {isNested ? (
                              <pre className="font-mono text-xs text-ink bg-inset border border-line rounded-lg p-2.5 overflow-x-auto whitespace-pre-wrap break-words">
                                {JSON.stringify(value, null, 2)}
                              </pre>
                            ) : (
                              <span className="font-mono text-xs text-ink break-words">
                                {value === null || value === undefined
                                  ? 'None'
                                  : typeof value === 'boolean'
                                    ? value
                                      ? 'true'
                                      : 'false'
                                    : String(value)}
                              </span>
                            )}
                          </div>
                        </div>
                      );
                    })
                  )}
                </div>
              </section>
            </div>

            {/* Drawer Footer: Pivot Filters & Copy JSON */}
            <div className="px-5 sm:px-6 py-3.5 bg-rail border-t border-line flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                {hasActorId && (
                  <button
                    type="button"
                    onClick={() => onFilterByActor(String(entry.actor_id), entry.actor_name)}
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-line bg-card hover:bg-hover px-3 py-1.5 text-xs font-semibold text-ink"
                  >
                    <FunnelIcon className="h-3.5 w-3.5 text-accent-ink" aria-hidden="true" />
                    Filter by Actor
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => onFilterByAction(entry.action)}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-line bg-card hover:bg-hover px-3 py-1.5 text-xs font-semibold text-ink"
                >
                  <FunnelIcon className="h-3.5 w-3.5 text-accent-ink" aria-hidden="true" />
                  Filter by Action
                </button>
                {targetHasSnowflake && (
                  <button
                    type="button"
                    onClick={() =>
                      onFilterByTargetUser(String(entry.target_user_id), entry.target_label)
                    }
                    className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-line bg-card hover:bg-hover px-3 py-1.5 text-xs font-semibold text-ink"
                  >
                    <FunnelIcon className="h-3.5 w-3.5 text-accent-ink" aria-hidden="true" />
                    Filter by Target
                  </button>
                )}
              </div>

              <button
                type="button"
                onClick={handleCopyEventJson}
                className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-accent-border bg-accent-soft hover:bg-accent-soft-hover px-3 py-1.5 text-xs font-semibold text-accent-ink"
              >
                {copiedJson ? (
                  <CheckIcon className="h-3.5 w-3.5 text-sage-ink" aria-hidden="true" />
                ) : (
                  <ClipboardDocumentIcon className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                {copiedJson ? 'Copied JSON' : 'Copy Event JSON'}
              </button>
            </div>
          </motion.div>
        </div>
      )}
      </AnimatePresence>
    </ModalPortal>
  );
}

export default function AuditLog({ user = null, activeGuild = null }) {
  const toast = useToast();
  const { openDossier, refreshTick } = useDossier();
  const { isCalmMotion } = usePreferences();
  const [searchParams, setSearchParams] = useSearchParams();
  const fieldId = useId();
  const listGuard = useAbortableRequest();
  const deepLinkGuard = useAbortableRequest();
  const entryParam = searchParams.get('entry');

  const isBotOwner = Boolean(user?.is_bot_owner || user?.capabilities?.is_bot_owner);

  // Filter state
  const [category, setCategory] = useState('');
  const [action, setAction] = useState('');
  const [source, setSource] = useState('');
  const [searchInput, setSearchInput] = useState('');
  const [debouncedSearch, setDebouncedSearch] = useState('');
  const [actorIdInput, setActorIdInput] = useState('');
  const [debouncedActorId, setDebouncedActorId] = useState('');
  const [actorFilterLabel, setActorFilterLabel] = useState('');
  const [targetUserIdInput, setTargetUserIdInput] = useState('');
  const [debouncedTargetUserId, setDebouncedTargetUserId] = useState('');
  const [targetFilterLabel, setTargetFilterLabel] = useState('');
  const [fromDate, setFromDate] = useState('');
  const [toDate, setToDate] = useState('');
  const [includeGlobal, setIncludeGlobal] = useState(false);

  // Pagination state
  const [limit, setLimit] = useState(DEFAULT_PAGE_SIZE);
  const [offset, setOffset] = useState(0);

  // Data state
  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [exporting, setExporting] = useState(false);
  const [selectedEntry, setSelectedEntry] = useState(null);

  // Debounce text & ID inputs
  useEffect(() => {
    const trimmed = searchInput.trim();
    if (trimmed === debouncedSearch) return undefined;
    const timer = window.setTimeout(() => {
      setDebouncedSearch(trimmed);
      setOffset(0);
    }, FILTER_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [searchInput, debouncedSearch]);

  useEffect(() => {
    const trimmed = actorIdInput.trim();
    if (trimmed === debouncedActorId) return undefined;
    const timer = window.setTimeout(() => {
      setDebouncedActorId(trimmed);
      setOffset(0);
    }, FILTER_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [actorIdInput, debouncedActorId]);

  useEffect(() => {
    const trimmed = targetUserIdInput.trim();
    if (trimmed === debouncedTargetUserId) return undefined;
    const timer = window.setTimeout(() => {
      setDebouncedTargetUserId(trimmed);
      setOffset(0);
    }, FILTER_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [targetUserIdInput, debouncedTargetUserId]);

  const actorIdValid = isDigitsOnly(actorIdInput.trim());
  const targetUserIdValid = isDigitsOnly(targetUserIdInput.trim());
  const dateRangeInvalid = Boolean(fromDate && toDate && fromDate > toDate);

  const hasActiveFilters = Boolean(
    category ||
      action ||
      source ||
      searchInput.trim() ||
      actorIdInput.trim() ||
      targetUserIdInput.trim() ||
      fromDate ||
      toDate ||
      (isBotOwner && includeGlobal)
  );

  const buildFilterParams = useCallback(
    ({ includePagination = true } = {}) => {
      const params = new URLSearchParams();
      if (category) params.set('category', category);
      if (action) params.set('action', action);
      if (source) params.set('source', source);
      if (debouncedSearch) params.set('q', debouncedSearch);
      if (debouncedActorId && isDigitsOnly(debouncedActorId)) {
        params.set('actor_id', debouncedActorId);
      }
      if (debouncedTargetUserId && isDigitsOnly(debouncedTargetUserId)) {
        params.set('target_user_id', debouncedTargetUserId);
      }
      if (fromDate) params.set('from', fromDate);
      if (toDate) params.set('to', toDate);
      if (isBotOwner && includeGlobal) params.set('include_global', 'true');
      if (includePagination) {
        params.set('limit', String(limit));
        params.set('offset', String(offset));
      }
      return params;
    },
    [
      category,
      action,
      source,
      debouncedSearch,
      debouncedActorId,
      debouncedTargetUserId,
      fromDate,
      toDate,
      isBotOwner,
      includeGlobal,
      limit,
      offset,
    ]
  );

  const loadAuditLog = useCallback(async () => {
    if (dateRangeInvalid) return;
    if (!isDigitsOnly(debouncedActorId) || !isDigitsOnly(debouncedTargetUserId)) return;

    const { signal, isCurrent } = listGuard.begin();
    setLoading(true);
    setError(null);
    try {
      const params = buildFilterParams({ includePagination: true });
      const res = await apiFetch(`/api/audit-log?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const total = res.total_count ?? 0;
      if (offset > 0 && (total === 0 || offset >= total)) {
        const clamped = total === 0 ? 0 : Math.floor((total - 1) / limit) * limit;
        setOffset(clamped);
        return;
      }
      setData(res);
      setError(null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      const msg = err?.message || 'Could not load admin audit log entries.';
      setError(msg);
      toast.error(msg);
    } finally {
      if (isCurrent()) {
        setLoading(false);
      }
    }
  }, [
    buildFilterParams,
    dateRangeInvalid,
    debouncedActorId,
    debouncedTargetUserId,
    limit,
    listGuard,
    offset,
    toast,
  ]);

  useEffect(() => {
    loadAuditLog();
  }, [loadAuditLog, refreshTick]);

  // Support reactive deep-link ?entry=<id> via GET /api/audit-log/{id}
  useEffect(() => {
    if (!entryParam || !/^\d+$/.test(entryParam.trim())) return undefined;
    const { signal, isCurrent } = deepLinkGuard.begin();
    apiFetch(`/api/audit-log/${encodeURIComponent(entryParam.trim())}`, { signal })
      .then((res) => {
        if (!isCurrent() || !res?.entry) return;
        setSelectedEntry(res.entry);
      })
      .catch((err) => {
        if (isAbortError(err) || !isCurrent()) return;
        toast.error(err?.message || `Could not open audit event #${entryParam}.`);
      });
    return () => deepLinkGuard.abort();
  }, [entryParam, deepLinkGuard, toast]);

  const handleCloseDetailDrawer = useCallback(() => {
    setSelectedEntry(null);
    if (searchParams.has('entry')) {
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          next.delete('entry');
          return next;
        },
        { replace: true }
      );
    }
  }, [searchParams, setSearchParams]);

  const handleClearFilters = useCallback(() => {
    setCategory('');
    setAction('');
    setSource('');
    setSearchInput('');
    setDebouncedSearch('');
    setActorIdInput('');
    setDebouncedActorId('');
    setActorFilterLabel('');
    setTargetUserIdInput('');
    setDebouncedTargetUserId('');
    setTargetFilterLabel('');
    setFromDate('');
    setToDate('');
    setIncludeGlobal(false);
    setOffset(0);
  }, []);

  const handleExportCsv = async () => {
    if (exporting) return;
    if (dateRangeInvalid) {
      toast.warning('Fix the date range before exporting CSV.');
      return;
    }
    if (!actorIdValid || !targetUserIdValid) {
      toast.warning('Actor ID and Target User ID must contain digits only before exporting CSV.');
      return;
    }

    try {
      setExporting(true);
      const params = buildFilterParams({ includePagination: false });
      const liveQ = searchInput.trim();
      const liveActor = actorIdInput.trim();
      const liveTargetUser = targetUserIdInput.trim();
      if (liveQ) params.set('q', liveQ);
      else params.delete('q');
      if (liveActor && isDigitsOnly(liveActor)) params.set('actor_id', liveActor);
      else params.delete('actor_id');
      if (liveTargetUser && isDigitsOnly(liveTargetUser)) params.set('target_user_id', liveTargetUser);
      else params.delete('target_user_id');
      const qs = params.toString();
      const exportPath = `/api/audit-log/export.csv${qs ? `?${qs}` : ''}`;
      const result = await apiDownload(exportPath, {
        filenameFallback: 'wlm-audit-log.csv',
        returnMeta: true,
      });
      const filename =
        typeof result === 'string' ? result : result?.filename || 'wlm-audit-log.csv';
      const truncated = Boolean(typeof result === 'object' && result?.truncated);

      if (truncated) {
        toast.warning(
          `Downloaded ${filename}, truncated to the first 5,000 matching events. Narrow your filters or date range to export the rest.`
        );
      } else {
        toast.success(`Downloaded ${filename}.`);
      }
    } catch (err) {
      toast.error(err?.message || 'Could not export audit log CSV.');
    } finally {
      setExporting(false);
    }
  };

  const handlePivotByActor = useCallback((actorId, actorName) => {
    const clean = String(actorId).trim();
    setActorIdInput(clean);
    setDebouncedActorId(clean);
    setActorFilterLabel(actorName || '');
    setOffset(0);
    handleCloseDetailDrawer();
  }, [handleCloseDetailDrawer]);

  const handlePivotByAction = useCallback((actionName) => {
    setAction(actionName);
    setOffset(0);
    handleCloseDetailDrawer();
  }, [handleCloseDetailDrawer]);

  const handlePivotByTargetUser = useCallback((targetUserId, targetLabel) => {
    const clean = String(targetUserId).trim();
    setTargetUserIdInput(clean);
    setDebouncedTargetUserId(clean);
    setTargetFilterLabel(targetLabel || '');
    setOffset(0);
    handleCloseDetailDrawer();
  }, [handleCloseDetailDrawer]);

  const summary = useMemo(
    () => ({
      total_all: data?.summary?.total_all ?? 0,
      last_24h: data?.summary?.last_24h ?? 0,
      distinct_actors_24h: data?.summary?.distinct_actors_24h ?? 0,
      by_category: data?.summary?.by_category || {},
      by_source: data?.summary?.by_source || {},
    }),
    [data]
  );

  const entries = data?.entries || [];
  const totalCount = data?.total_count ?? 0;

  const categoriesList = useMemo(() => {
    if (Array.isArray(data?.categories) && data.categories.length > 0) {
      return data.categories;
    }
    return DEFAULT_CATEGORY_ORDER.map((id) => ({
      id,
      label: CATEGORY_META[id]?.label || id,
    }));
  }, [data?.categories]);

  const categoryLabels = useMemo(() => {
    const map = {};
    for (const item of categoriesList) {
      map[item.id] = item.label;
    }
    return map;
  }, [categoriesList]);

  const actionOptions = useMemo(() => {
    const serverActions = Array.isArray(data?.available_actions) ? data.available_actions : [];
    if (action && !serverActions.includes(action)) {
      return [action, ...serverActions];
    }
    return serverActions;
  }, [data?.available_actions, action]);

  const ribbonMetrics = useMemo(() => {
    const items = [
      {
        id: 'total_all',
        label: 'Total Events',
        value: formatNumber(summary.total_all),
        tone: 'neutral',
      },
      {
        id: 'last_24h',
        label: 'Last 24h',
        value: formatNumber(summary.last_24h),
        tone: summary.last_24h > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'actors_24h',
        label: 'Active Staff 24h',
        value: formatNumber(summary.distinct_actors_24h),
        tone: summary.distinct_actors_24h > 0 ? 'success' : 'neutral',
      },
    ];
    if (hasActiveFilters) {
      items.push({
        id: 'matching',
        label: 'Matching',
        value: formatNumber(totalCount),
        tone: 'warning',
      });
    }
    return items;
  }, [summary, hasActiveFilters, totalCount]);

  const startIndex = totalCount === 0 ? 0 : offset + 1;
  const endIndex = Math.min(offset + limit, totalCount);
  const currentPage = Math.floor(offset / limit) + 1;
  const totalPages = Math.max(1, Math.ceil(totalCount / limit));

  return (
    <PageGuideLayout
      pageKey="auditLog"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Admin Audit Log"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={handleExportCsv}
                disabled={exporting}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                <ArrowDownTrayIcon className="h-3.5 w-3.5" aria-hidden="true" />
                {exporting ? 'Exporting...' : 'Export CSV'}
              </button>
              <button
                type="button"
                onClick={loadAuditLog}
                disabled={loading}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loading && !isCalmMotion ? 'animate-spin' : ''}`}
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
      <div className="space-y-4">
        {/* Dispatch Header & Asymmetric Telemetry Strip */}
        <section
          aria-label="Admin audit log overview"
          className="wlm-ledger rounded-xl overflow-hidden bg-card"
        >
          <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line">
            <div className="lg:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
              <div>
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                  Admin Audit Log
                </h1>
                <p className="text-sm text-ink-secondary mt-1.5 max-w-lg leading-relaxed">
                  Review every administrative change
                  {activeGuild?.name ? ` for ${activeGuild.name}` : ''} across server settings,
                  roles, XP, privacy, donations, moderation, and automation in one append-only
                  ledger.
                </p>
              </div>
            </div>

            <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Total Events
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(summary.total_all)}
                </span>
                <span className="text-xs font-medium text-ink-muted">Append-only trail</span>
              </div>

              <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Last 24h
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(summary.last_24h)}
                </span>
                <span
                  className={`text-xs font-medium ${
                    summary.last_24h > 0 ? 'text-accent-ink' : 'text-ink-muted'
                  }`}
                >
                  Recent activity
                </span>
              </div>

              <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Active Staff 24h
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(summary.distinct_actors_24h)}
                </span>
                <span
                  className={`text-xs font-medium ${
                    summary.distinct_actors_24h > 0 ? 'text-sage-ink' : 'text-ink-muted'
                  }`}
                >
                  Distinct actors
                </span>
              </div>

              <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  {hasActiveFilters ? 'Matching' : 'Top Sources'}
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {hasActiveFilters
                    ? formatNumber(totalCount)
                    : formatNumber(
                        (summary.by_source.dashboard || 0) + (summary.by_source.discord || 0)
                      )}
                </span>
                <span className="text-xs font-medium text-ink-muted font-mono tabular-nums truncate">
                  {hasActiveFilters
                    ? 'Current filter view'
                    : `Web ${formatNumber(summary.by_source.dashboard || 0)} / Bot ${formatNumber(summary.by_source.discord || 0)}`}
                </span>
              </div>
            </div>
          </div>
        </section>

        {/* Category Strip & Hairline Filter Bar */}
          <section
            aria-label="Audit log filters"
            className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
          >
            {/* 1-click Category Pills */}
            <div className="px-4 sm:px-5 py-3 bg-card">
              <div
                role="group"
                aria-label="Filter by category"
                className="flex flex-wrap items-center gap-1.5"
              >
                <button
                  type="button"
                  aria-pressed={category === ''}
                  onClick={() => {
                    setCategory('');
                    setOffset(0);
                  }}
                  className={`wlm-pressable inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-semibold ${
                    category === ''
                      ? 'bg-accent-soft border-accent-border text-accent-ink'
                      : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                  }`}
                >
                  <ClipboardDocumentListIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>All</span>
                  <span className="font-mono text-[11px] tabular-nums opacity-85">
                    {formatNumber(summary.total_all)}
                  </span>
                </button>

                {categoriesList.map((cat) => {
                  const meta = getCategoryMeta(cat.id, cat.label);
                  const Icon = meta.icon;
                  const count = summary.by_category?.[cat.id] ?? 0;
                  const active = category === cat.id;
                  return (
                    <button
                      key={cat.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => {
                        setCategory(active ? '' : cat.id);
                        setOffset(0);
                      }}
                      className={`wlm-pressable inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-semibold ${
                        active
                          ? 'bg-accent-soft border-accent-border text-accent-ink'
                          : 'bg-canvas border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      <span>{meta.label}</span>
                      <span className="font-mono text-[11px] tabular-nums opacity-85">
                        {formatNumber(count)}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Structured Filter Inputs */}
            <div className="px-4 sm:px-5 py-3.5 bg-inset/35 space-y-3">
              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-12 gap-3">
                {/* Search Input */}
                <div className="lg:col-span-4 space-y-1">
                  <label
                    htmlFor={`${fieldId}-search`}
                    className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                  >
                    Search
                  </label>
                  <div className="relative">
                    <MagnifyingGlassIcon
                      className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 h-4 w-4 text-ink-muted"
                      aria-hidden="true"
                    />
                    <input
                      id={`${fieldId}-search`}
                      type="search"
                      value={searchInput}
                      onChange={(e) => setSearchInput(e.target.value)}
                      placeholder="Summary, action, actor, target, or details..."
                      className="w-full rounded-lg border border-line-strong bg-card pl-9 pr-8 py-2 text-sm text-ink placeholder:text-ink-muted"
                    />
                    {searchInput && (
                      <button
                        type="button"
                        onClick={() => {
                          setSearchInput('');
                          setDebouncedSearch('');
                          setOffset(0);
                        }}
                        aria-label="Clear search query"
                        className="absolute right-2 top-1/2 -translate-y-1/2 rounded-md p-1 text-ink-muted hover:text-ink hover:bg-hover"
                      >
                        <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                  </div>
                </div>

                {/* Action Select */}
                <div className="lg:col-span-3 space-y-1">
                  <label
                    htmlFor={`${fieldId}-action`}
                    className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                  >
                    Action
                  </label>
                  <select
                    id={`${fieldId}-action`}
                    value={action}
                    onChange={(e) => {
                      setAction(e.target.value);
                      setOffset(0);
                    }}
                    className="w-full rounded-lg border border-line-strong bg-card px-3 py-2 text-sm text-ink font-mono"
                  >
                    <option value="">All actions</option>
                    {actionOptions.map((act) => (
                      <option key={act} value={act}>
                        {act}
                      </option>
                    ))}
                  </select>
                </div>

                {/* Source Select */}
                <div className="lg:col-span-2 space-y-1">
                  <label
                    htmlFor={`${fieldId}-source`}
                    className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                  >
                    Source
                  </label>
                  <select
                    id={`${fieldId}-source`}
                    value={source}
                    onChange={(e) => {
                      setSource(e.target.value);
                      setOffset(0);
                    }}
                    className="w-full rounded-lg border border-line-strong bg-card px-3 py-2 text-sm text-ink"
                  >
                    <option value="">All sources</option>
                    {SOURCE_ORDER.map((src) => {
                      const count = summary.by_source?.[src];
                      const label = SOURCE_META[src].label;
                      return (
                        <option key={src} value={src}>
                          {count !== undefined ? `${label} (${formatNumber(count)})` : label}
                        </option>
                      );
                    })}
                  </select>
                </div>

                {/* Date Range: From / To */}
                <div className="lg:col-span-3 grid grid-cols-2 gap-2">
                  <div className="space-y-1">
                    <label
                      htmlFor={`${fieldId}-from`}
                      className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                    >
                      From (UTC)
                    </label>
                    <input
                      id={`${fieldId}-from`}
                      type="date"
                      value={fromDate}
                      aria-invalid={dateRangeInvalid}
                      onChange={(e) => {
                        setFromDate(e.target.value);
                        setOffset(0);
                      }}
                      className="w-full rounded-lg border border-line-strong bg-card px-2.5 py-2 text-xs font-mono text-ink"
                    />
                  </div>
                  <div className="space-y-1">
                    <label
                      htmlFor={`${fieldId}-to`}
                      className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                    >
                      To (UTC)
                    </label>
                    <input
                      id={`${fieldId}-to`}
                      type="date"
                      value={toDate}
                      aria-invalid={dateRangeInvalid}
                      onChange={(e) => {
                        setToDate(e.target.value);
                        setOffset(0);
                      }}
                      className="w-full rounded-lg border border-line-strong bg-card px-2.5 py-2 text-xs font-mono text-ink"
                    />
                  </div>
                </div>
              </div>

              {/* Second Filter Row: Actor ID, Target User ID, Bot Owner Toggle, Clear Filters */}
              <div className="flex flex-wrap items-end justify-between gap-3 pt-1">
                <div className="flex flex-wrap items-end gap-3 flex-1 min-w-[260px]">
                  <div className="w-full sm:w-52 space-y-1">
                    <label
                      htmlFor={`${fieldId}-actor-id`}
                      className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                    >
                      Actor Discord ID
                    </label>
                    <input
                      id={`${fieldId}-actor-id`}
                      type="text"
                      inputMode="numeric"
                      value={actorIdInput}
                      onChange={(e) => {
                        setActorIdInput(e.target.value);
                        setActorFilterLabel('');
                      }}
                      placeholder="e.g. 222222222222222222"
                      aria-invalid={!actorIdValid}
                      className="w-full rounded-lg border border-line-strong bg-card px-3 py-1.5 text-xs font-mono text-ink placeholder:text-ink-muted"
                    />
                  </div>

                  <div className="w-full sm:w-52 space-y-1">
                    <label
                      htmlFor={`${fieldId}-target-user-id`}
                      className="block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
                    >
                      Target Member ID
                    </label>
                    <input
                      id={`${fieldId}-target-user-id`}
                      type="text"
                      inputMode="numeric"
                      value={targetUserIdInput}
                      onChange={(e) => {
                        setTargetUserIdInput(e.target.value);
                        setTargetFilterLabel('');
                      }}
                      placeholder="e.g. 333333333333333333"
                      aria-invalid={!targetUserIdValid}
                      className="w-full rounded-lg border border-line-strong bg-card px-3 py-1.5 text-xs font-mono text-ink placeholder:text-ink-muted"
                    />
                  </div>

                  {isBotOwner && (
                    <label
                      htmlFor={`${fieldId}-include-global`}
                      className="inline-flex items-center gap-2 rounded-lg border border-ochre-border bg-ochre-bg px-3 py-1.5 text-xs font-semibold text-ochre-ink cursor-pointer select-none"
                    >
                      <input
                        id={`${fieldId}-include-global`}
                        type="checkbox"
                        checked={includeGlobal}
                        onChange={(e) => {
                          setIncludeGlobal(e.target.checked);
                          setOffset(0);
                        }}
                        className="h-3.5 w-3.5 rounded accent-accent"
                      />
                      <GlobeAltIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      <span>Include Global Owner Events</span>
                    </label>
                  )}
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {hasActiveFilters && (
                    <button
                      type="button"
                      onClick={handleClearFilters}
                      className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-line bg-card hover:bg-hover px-3 py-1.5 text-xs font-semibold text-ink-secondary hover:text-ink"
                    >
                      <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Clear Filters
                    </button>
                  )}
                </div>
              </div>

              {/* Active Pivoted Filter Chips & Validation Notices */}
              {(actorFilterLabel || targetFilterLabel || !actorIdValid || !targetUserIdValid || dateRangeInvalid) && (
                <div className="flex flex-wrap items-center gap-2 pt-1">
                  {actorFilterLabel && actorIdInput && (
                    <span className="inline-flex items-center gap-1.5 rounded-md border border-accent-border bg-accent-soft px-2 py-1 text-xs font-semibold text-accent-ink">
                      <span>
                        Actor: {actorFilterLabel} ({actorIdInput})
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          setActorIdInput('');
                          setDebouncedActorId('');
                          setActorFilterLabel('');
                          setOffset(0);
                        }}
                        aria-label="Remove actor filter"
                        className="rounded hover:bg-accent-soft-hover p-0.5"
                      >
                        <XMarkIcon className="h-3 w-3" aria-hidden="true" />
                      </button>
                    </span>
                  )}
                  {targetFilterLabel && targetUserIdInput && (
                    <span className="inline-flex items-center gap-1.5 rounded-md border border-accent-border bg-accent-soft px-2 py-1 text-xs font-semibold text-accent-ink">
                      <span>
                        Target: {targetFilterLabel} ({targetUserIdInput})
                      </span>
                      <button
                        type="button"
                        onClick={() => {
                          setTargetUserIdInput('');
                          setDebouncedTargetUserId('');
                          setTargetFilterLabel('');
                          setOffset(0);
                        }}
                        aria-label="Remove target user filter"
                        className="rounded hover:bg-accent-soft-hover p-0.5"
                      >
                        <XMarkIcon className="h-3 w-3" aria-hidden="true" />
                      </button>
                    </span>
                  )}
                  {!actorIdValid && (
                    <span role="alert" className="text-xs font-medium text-ochre-ink">
                      Actor Discord ID must contain digits only.
                    </span>
                  )}
                  {!targetUserIdValid && (
                    <span role="alert" className="text-xs font-medium text-ochre-ink">
                      Target Member ID must contain digits only.
                    </span>
                  )}
                  {dateRangeInvalid && (
                    <span role="alert" className="text-xs font-medium text-ochre-ink">
                      Start date must be on or before end date.
                    </span>
                  )}
                </div>
              )}
            </div>
          </section>

          {/* Error Banner */}
          {error && (
            <div
              role="alert"
              className="rounded-xl border border-clay-border bg-clay-bg px-4 py-3 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
            >
              <div className="flex items-center gap-2 min-w-0">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                <span>{error}</span>
              </div>
              <button
                type="button"
                onClick={loadAuditLog}
                className="wlm-pressable rounded-lg bg-clay-fill px-3 py-1.5 text-xs font-semibold text-on-accent shrink-0"
              >
                Retry
              </button>
            </div>
          )}

          {/* 1px Architectural Hairline Audit Ledger */}
          <section
            aria-label="Audit log entries"
            className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
          >
            {/* Desktop Column Header */}
            <div
              aria-hidden="true"
              className="hidden lg:grid lg:grid-cols-12 gap-4 px-5 py-3 bg-inset/55 font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted"
            >
              <div className="lg:col-span-2">Time</div>
              <div className="lg:col-span-2">Category &amp; Action</div>
              <div className="lg:col-span-2">Actor</div>
              <div className="lg:col-span-2">Target</div>
              <div className="lg:col-span-3">Summary</div>
              <div className="lg:col-span-1 text-right">Details</div>
            </div>

            {/* Loading Skeleton */}
            {loading && entries.length === 0 ? (
              <div
                role="status"
                aria-label="Loading audit log entries"
                className="divide-y divide-line"
              >
                {[1, 2, 3, 4, 5].map((n) => (
                  <div
                    key={n}
                    className="grid grid-cols-1 lg:grid-cols-12 gap-3 lg:gap-4 px-4 sm:px-5 py-4"
                  >
                    <div className="lg:col-span-2">
                      <div className="wlm-skeleton h-4 w-24" />
                    </div>
                    <div className="lg:col-span-2 space-y-1.5">
                      <div className="wlm-skeleton h-5 w-24" />
                      <div className="wlm-skeleton h-3 w-36" />
                    </div>
                    <div className="lg:col-span-2 space-y-1.5">
                      <div className="wlm-skeleton h-4 w-28" />
                      <div className="wlm-skeleton h-4 w-20" />
                    </div>
                    <div className="lg:col-span-2">
                      <div className="wlm-skeleton h-4 w-28" />
                    </div>
                    <div className="lg:col-span-3">
                      <div className="wlm-skeleton h-4 w-full" />
                    </div>
                    <div className="lg:col-span-1 flex lg:justify-end">
                      <div className="wlm-skeleton h-7 w-16" />
                    </div>
                  </div>
                ))}
              </div>
            ) : entries.length === 0 ? (
              <div className="px-6 py-12 text-center space-y-3">
                <ClipboardDocumentListIcon
                  className="h-9 w-9 mx-auto text-ink-muted"
                  aria-hidden="true"
                />
                {hasActiveFilters ? (
                  <>
                    <p className="text-sm font-semibold text-ink">
                      No audit events match your current filters.
                    </p>
                    <p className="text-xs text-ink-muted max-w-md mx-auto leading-relaxed">
                      Try broadening your date range, clearing your search keywords, or switching
                      back to All categories.
                    </p>
                    <div>
                      <button
                        type="button"
                        onClick={handleClearFilters}
                        className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg border border-accent-border bg-accent-soft hover:bg-accent-soft-hover px-3.5 py-2 text-xs font-semibold text-accent-ink"
                      >
                        <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Clear Filters
                      </button>
                    </div>
                  </>
                ) : (
                  <>
                    <p className="text-sm font-semibold text-ink">No admin audit events recorded yet.</p>
                    <p className="text-xs text-ink-muted max-w-md mx-auto leading-relaxed">
                      Administrative changes made from the dashboard, Discord slash commands, or
                      scheduled background tasks will appear here automatically.
                    </p>
                  </>
                )}
              </div>
            ) : (
              <ul className="divide-y divide-line" aria-label="Audit log rows">
                {entries.map((entry) => {
                  const actorAvatar = safeHttpsUrl(entry.actor_avatar_url);
                  const targetAvatar = safeHttpsUrl(entry.target_avatar_url);
                  const actorClickable = isDiscordSnowflake(entry.actor_id);
                  const targetClickable = isDiscordSnowflake(entry.target_user_id);
                  const isErasedActor = entry.actor_name === '[erased]';
                  const isSelected = selectedEntry?.id === entry.id;
                  const targetTypeLabel = formatTargetType(entry.target_type);

                  return (
                    <li
                      key={entry.id}
                      onClick={() => {
                        if (window.getSelection?.()?.toString().trim()) return;
                        setSelectedEntry(entry);
                      }}
                      className={`grid grid-cols-1 lg:grid-cols-12 gap-2.5 lg:gap-4 items-start px-4 sm:px-5 py-3.5 cursor-pointer transition-colors ${
                        isSelected ? 'bg-accent-soft/45' : 'hover:bg-hover/60'
                      }`}
                    >
                      {/* Time */}
                      <div className="lg:col-span-2 flex items-center lg:flex-col lg:items-start justify-between gap-1 min-w-0">
                        <TimeDisplay
                          value={entry.created_at}
                          className="font-mono text-xs font-medium text-ink"
                        />
                        <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                          #{formatNumber(entry.id)}
                        </span>
                      </div>

                      {/* Category & Action */}
                      <div className="lg:col-span-2 space-y-1 min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <CategoryBadge
                            categoryId={entry.category}
                            label={categoryLabels[entry.category]}
                          />
                          {isGlobalEvent(entry) && (
                            <span className="inline-flex items-center gap-1 rounded-md border border-ochre-border bg-ochre-bg px-1.5 py-0.5 text-[11px] font-semibold text-ochre-ink">
                              <GlobeAltIcon className="h-3 w-3 shrink-0" aria-hidden="true" />
                              Global
                            </span>
                          )}
                        </div>
                        <p className="font-mono text-xs text-ink-secondary break-all">
                          {entry.action}
                        </p>
                      </div>

                      {/* Actor */}
                      <div className="lg:col-span-2 space-y-1 min-w-0">
                        <div className="flex items-center gap-2 min-w-0">
                          {actorAvatar ? (
                            <img
                              src={actorAvatar}
                              alt=""
                              aria-hidden="true"
                              className="h-5 w-5 rounded-full border border-line object-cover shrink-0"
                            />
                          ) : !isErasedActor && (entry.source === 'system' || !entry.actor_id) ? (
                            <CpuChipIcon
                              className="h-4 w-4 text-ink-muted shrink-0"
                              aria-hidden="true"
                            />
                          ) : (
                            <UserCircleIcon
                              className="h-5 w-5 text-ink-muted shrink-0"
                              aria-hidden="true"
                            />
                          )}

                          {actorClickable ? (
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                openDossier(entry.actor_id, entry.actor_name);
                              }}
                              className="text-left text-xs font-semibold text-ink hover:text-accent-ink hover:underline truncate"
                              title={`Open dossier for ${entry.actor_name || entry.actor_id}`}
                            >
                              {entry.actor_name || `User ${entry.actor_id}`}
                            </button>
                          ) : (
                            <span
                              className={`text-xs truncate ${
                                entry.actor_name === '[erased]'
                                  ? 'font-mono text-ink-muted'
                                  : 'font-semibold text-ink-secondary'
                              }`}
                            >
                              {entry.actor_name || 'System'}
                            </span>
                          )}
                        </div>
                        <div>
                          <SourceBadge sourceId={entry.source} />
                        </div>
                      </div>

                      {/* Target */}
                      <div className="lg:col-span-2 space-y-1 min-w-0">
                        {targetTypeLabel && (
                          <span className="inline-block font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted">
                            {targetTypeLabel}
                          </span>
                        )}
                        <div className="flex items-center gap-2 min-w-0">
                          {targetAvatar && (
                            <img
                              src={targetAvatar}
                              alt=""
                              aria-hidden="true"
                              className="h-5 w-5 rounded-full border border-line object-cover shrink-0"
                            />
                          )}
                          {targetClickable ? (
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                openDossier(entry.target_user_id, entry.target_label);
                              }}
                              className="text-left text-xs font-semibold text-ink hover:text-accent-ink hover:underline truncate"
                              title={`Open dossier for ${entry.target_label || entry.target_user_id}`}
                            >
                              {entry.target_label || `Member ${entry.target_user_id}`}
                            </button>
                          ) : (
                            <span
                              className={`text-xs truncate ${
                                entry.target_label === '[erased]'
                                  ? 'font-mono text-ink-muted'
                                  : 'font-medium text-ink-secondary'
                              }`}
                            >
                              {entry.target_label || entry.target_id || 'Server'}
                            </span>
                          )}
                        </div>
                      </div>

                      {/* Summary */}
                      <div className="lg:col-span-3 min-w-0">
                        <p className="text-sm text-ink leading-snug break-words">{entry.summary}</p>
                      </div>

                      {/* Explicit Keyboard-Focusable Details Action */}
                      <div className="lg:col-span-1 flex lg:justify-end">
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            setSelectedEntry(entry);
                          }}
                          aria-label={`View details for event #${entry.id}: ${entry.action}`}
                          className="wlm-pressable inline-flex items-center gap-1 rounded-lg border border-accent-border bg-accent-soft hover:bg-accent-soft-hover px-2.5 py-1.5 text-xs font-semibold text-accent-ink"
                        >
                          <EyeIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                          <span>Details</span>
                        </button>
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}

            {/* Hairline Footer Pagination */}
            {totalCount > 0 && (
              <div className="flex flex-wrap items-center justify-between gap-3 px-4 sm:px-5 py-3 bg-inset/35 text-xs text-ink-muted">
                <span className="font-mono tabular-nums">
                  Showing {formatNumber(startIndex)} to {formatNumber(endIndex)} of{' '}
                  {formatNumber(totalCount)}
                </span>

                <div className="flex flex-wrap items-center gap-3">
                  <label className="inline-flex items-center gap-1.5">
                    <span className="font-mono text-[11px] uppercase tracking-wide text-ink-muted">
                      Per page
                    </span>
                    <select
                      aria-label="Rows per page"
                      value={limit}
                      onChange={(e) => {
                        setLimit(Number(e.target.value));
                        setOffset(0);
                      }}
                      className="rounded-lg border border-line-strong bg-card px-2 py-1 text-xs font-mono text-ink"
                    >
                      {PAGE_SIZE_OPTIONS.map((opt) => (
                        <option key={opt} value={opt}>
                          {opt}
                        </option>
                      ))}
                    </select>
                  </label>

                  <span className="font-mono tabular-nums">
                    Page {formatNumber(currentPage)} of {formatNumber(totalPages)}
                  </span>

                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      disabled={offset === 0 || loading}
                      onClick={() => setOffset((prev) => Math.max(0, prev - limit))}
                      className="wlm-pressable rounded-lg border border-line bg-card hover:bg-hover disabled:opacity-40 px-3 py-1.5 font-semibold text-ink"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={offset + limit >= totalCount || loading}
                      onClick={() => setOffset((prev) => prev + limit)}
                      className="wlm-pressable rounded-lg border border-line bg-card hover:bg-hover disabled:opacity-40 px-3 py-1.5 font-semibold text-ink"
                    >
                      Next
                    </button>
                  </div>
                </div>
              </div>
            )}
          </section>
      </div>

      {/* Keyboard-Accessible Event Detail Drawer */}
      <AuditDetailDrawer
        entry={selectedEntry}
        categoryLabels={categoryLabels}
        onClose={handleCloseDetailDrawer}
        onOpenDossier={(userId, fallbackName) => openDossier(userId, fallbackName)}
        onFilterByActor={handlePivotByActor}
        onFilterByAction={handlePivotByAction}
        onFilterByTargetUser={handlePivotByTargetUser}
      />
    </PageGuideLayout>
  );
}
