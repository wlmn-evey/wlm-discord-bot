import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { AnimatePresence, motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  CheckIcon,
  ClipboardDocumentIcon,
  DocumentDuplicateIcon,
  ExclamationTriangleIcon,
  LockClosedIcon,
  ShieldCheckIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { guildPath } from '../../api';
import { usePreferences } from '../../context/PreferencesContext';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { useModalEscape } from '../modalStack';
import ModalPortal from '../ModalPortal';
import ForumTagsEditor from './ForumTagsEditor';
import {
  AUTO_ARCHIVE_OPTIONS,
  FORUM_LAYOUT_OPTIONS,
  FORUM_SORT_ORDER_OPTIONS,
  RTC_REGION_OPTIONS,
  SLOWMODE_PRESETS,
  VIDEO_QUALITY_OPTIONS,
  formatBitrateKbps,
  getChannelKindMeta,
} from './channelConstants';

function createFormState(channel) {
  if (!channel) return null;
  const defEmoji = channel.default_reaction_emoji || null;
  const defaultReactionMode = defEmoji?.emoji_id
    ? 'custom'
    : defEmoji?.emoji_name
      ? 'unicode'
      : 'none';
  return {
    name: channel.name || '',
    kind: channel.kind || 'text',
    parent_id: channel.parent_id || '',
    topic: channel.topic || '',
    nsfw: Boolean(channel.nsfw),
    rate_limit_per_user: Number(channel.rate_limit_per_user || 0),
    default_auto_archive_duration: Number(channel.default_auto_archive_duration || 1440),
    default_thread_rate_limit_per_user: Number(channel.default_thread_rate_limit_per_user || 0),
    bitrate: Number(channel.bitrate || 64000),
    user_limit: Number(channel.user_limit || 0),
    rtc_region: channel.rtc_region || '',
    video_quality_mode: Number(channel.video_quality_mode || 1),
    available_tags: (channel.available_tags || []).map((t) => ({
      id: t.id || null,
      name: t.name || '',
      moderated: Boolean(t.moderated),
      emoji_id: t.emoji_id || null,
      emoji_name: t.emoji_name || null,
    })),
    default_sort_order:
      channel.default_sort_order === null || channel.default_sort_order === undefined
        ? ''
        : String(channel.default_sort_order),
    default_forum_layout: Number(channel.default_forum_layout || 0),
    defaultReactionMode,
    defaultReactionUnicode: defEmoji?.emoji_name || '',
    defaultReactionCustomId: defEmoji?.emoji_id || '',
    require_tag: Boolean(channel.require_tag),
  };
}

function buildPatchPayload(channel, form) {
  if (!channel || !form) return {};
  const kindMeta = getChannelKindMeta(form.kind);
  const patch = {};

  if (form.name.trim() !== (channel.name || '')) {
    patch.name = form.name.trim();
  }
  if (
    (channel.kind === 'text' || channel.kind === 'news') &&
    form.kind !== channel.kind
  ) {
    patch.kind = form.kind;
  }
  if (channel.kind !== 'category') {
    const origParent = channel.parent_id || '';
    if (form.parent_id !== origParent) {
      patch.parent_id = form.parent_id || null;
    }
  }
  if (kindMeta.supportsTopic) {
    const origTopic = channel.topic || '';
    if (form.topic !== origTopic) {
      patch.topic = form.topic === '' ? null : form.topic;
    }
  }
  if (kindMeta.supportsNsfw && Boolean(form.nsfw) !== Boolean(channel.nsfw)) {
    patch.nsfw = Boolean(form.nsfw);
  }
  if (
    kindMeta.supportsSlowmode &&
    Number(form.rate_limit_per_user) !== Number(channel.rate_limit_per_user || 0)
  ) {
    patch.rate_limit_per_user = Number(form.rate_limit_per_user);
  }
  if (
    kindMeta.supportsAutoArchive &&
    Number(form.default_auto_archive_duration) !==
      Number(channel.default_auto_archive_duration || 1440)
  ) {
    patch.default_auto_archive_duration = Number(form.default_auto_archive_duration);
  }
  if (
    kindMeta.supportsThreadSlowmode &&
    Number(form.default_thread_rate_limit_per_user) !==
      Number(channel.default_thread_rate_limit_per_user || 0)
  ) {
    patch.default_thread_rate_limit_per_user = Number(form.default_thread_rate_limit_per_user);
  }
  if (kindMeta.supportsVoice) {
    if (Number(form.bitrate) !== Number(channel.bitrate || 64000)) {
      patch.bitrate = Number(form.bitrate);
    }
    if (Number(form.user_limit) !== Number(channel.user_limit || 0)) {
      patch.user_limit = Number(form.user_limit);
    }
    const origRegion = channel.rtc_region || '';
    if (form.rtc_region !== origRegion) {
      patch.rtc_region = form.rtc_region || null;
    }
    if (Number(form.video_quality_mode) !== Number(channel.video_quality_mode || 1)) {
      patch.video_quality_mode = Number(form.video_quality_mode);
    }
  }
  if (kindMeta.supportsForum) {
    const normalizeTags = (arr) =>
      (arr || []).map((t) => ({
        id: t.id || null,
        name: (t.name || '').trim(),
        moderated: Boolean(t.moderated),
        emoji_id: t.emoji_id || null,
        emoji_name: t.emoji_name || null,
      }));
    const nextTags = normalizeTags(form.available_tags);
    const origTags = normalizeTags(channel.available_tags);
    if (JSON.stringify(nextTags) !== JSON.stringify(origTags)) {
      patch.available_tags = nextTags;
    }
    const origSort =
      channel.default_sort_order === null || channel.default_sort_order === undefined
        ? ''
        : String(channel.default_sort_order);
    if (form.default_sort_order !== origSort) {
      patch.default_sort_order =
        form.default_sort_order === '' ? null : Number(form.default_sort_order);
    }
    if (Number(form.default_forum_layout) !== Number(channel.default_forum_layout || 0)) {
      patch.default_forum_layout = Number(form.default_forum_layout);
    }
    if (Boolean(form.require_tag) !== Boolean(channel.require_tag)) {
      patch.require_tag = Boolean(form.require_tag);
    }
    const nextReaction =
      form.defaultReactionMode === 'unicode' && form.defaultReactionUnicode.trim()
        ? { emoji_id: null, emoji_name: form.defaultReactionUnicode.trim() }
        : form.defaultReactionMode === 'custom' && form.defaultReactionCustomId
          ? { emoji_id: form.defaultReactionCustomId, emoji_name: null }
          : null;
    const origReaction = channel.default_reaction_emoji
      ? {
          emoji_id: channel.default_reaction_emoji.emoji_id || null,
          emoji_name: channel.default_reaction_emoji.emoji_name || null,
        }
      : null;
    if (JSON.stringify(nextReaction) !== JSON.stringify(origReaction)) {
      patch.default_reaction_emoji = nextReaction;
    }
  }

  return patch;
}

function usageToneClass(tone) {
  if (tone === 'critical') return 'bg-clay-bg text-clay-ink border-clay-border';
  if (tone === 'warning') return 'bg-ochre-bg text-ochre-ink border-ochre-border';
  return 'bg-sky-bg text-sky-ink border-sky-border';
}

function InspectorBody({
  channel,
  guildId,
  categories,
  guildEmojis,
  guildMaxBitrate,
  stageMaxBitrate,
  hasNewsFeature,
  canEdit,
  atChannelLimit = false,
  saving,
  syncing,
  embedded = false,
  onDirtyChange,
  onSave,
  onRequestSync,
  onRequestClone,
  onRequestDelete,
  onCloseMobile,
}) {
  const [form, setForm] = useState(() => createFormState(channel));
  const [copiedId, setCopiedId] = useState(false);
  const [validationError, setValidationError] = useState('');
  const copyTimerRef = useRef(null);

  useEffect(() => {
    setForm(createFormState(channel));
    setValidationError('');
  }, [channel]);

  useEffect(
    () => () => {
      if (copyTimerRef.current) {
        window.clearTimeout(copyTimerRef.current);
      }
    },
    []
  );

  const patch = useMemo(() => buildPatchPayload(channel, form), [channel, form]);
  const isDirty = Object.keys(patch).length > 0;

  useEffect(() => {
    onDirtyChange?.(isDirty);
  }, [isDirty, onDirtyChange]);

  useEffect(
    () => () => {
      onDirtyChange?.(false);
    },
    [onDirtyChange]
  );

  if (!channel || !form) {
    return (
      <div className="wlm-ledger rounded-xl p-8 text-center space-y-2">
        <p className="font-display text-sm font-bold text-ink">Select a channel or category</p>
        <p className="text-xs text-ink-muted max-w-xs mx-auto leading-relaxed">
          Click any row on the left to inspect settings, check permission sync status, or manage forum tags and voice limits.
        </p>
      </div>
    );
  }

  const kindMeta = getChannelKindMeta(form.kind);
  const Icon = kindMeta.icon;
  const channelEditable = canEdit && channel.actor_can_manage && channel.bot_can_manage;
  const canCloneChannel = Boolean(channelEditable && channel.kind !== 'other' && !atChannelLimit);
  const cloneDisabledReason = (() => {
    if (atChannelLimit) return 'Server channel limit reached.';
    if (channel.kind === 'other') return 'This channel type cannot be cloned from Channels Studio.';
    if (!channelEditable) return 'Manage Channels permission is required for both you and the bot to clone.';
    return null;
  })();
  const maxBitrate = form.kind === 'stage' ? stageMaxBitrate : guildMaxBitrate;
  const isLegacyOverCapBitrate = kindMeta.supportsVoice && Number(form.bitrate) > maxBitrate;
  const maxUserLimit = form.kind === 'stage' ? 10000 : 99;
  const isCategory = channel.kind === 'category';
  const usages = channel.usages || [];

  const syncDisabledReason = (() => {
    if (isCategory) return 'Categories define defaults for child channels.';
    if (!channel.parent_id) return 'Uncategorized channels have no parent category to sync with.';
    if (channel.sync_status === 'synced') return 'Permissions already match the parent category.';
    if (channel.lock_status) {
      return 'This channel currently has an active /lock. Unlock it first before syncing permissions.';
    }
    if (!channel.actor_can_sync_permissions) {
      return 'You need Manage Permissions (Manage Roles) and the category allow bits in Discord to sync.';
    }
    if (!channel.bot_can_sync_permissions) {
      return 'The bot needs Manage Roles and the category allow permissions to sync.';
    }
    return null;
  })();

  const handleCopyId = async () => {
    try {
      await navigator.clipboard?.writeText(channel.id);
      setCopiedId(true);
      if (copyTimerRef.current) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedId(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      // Clipboard unavailable
    }
  };

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (!channelEditable || !isDirty) return;
    if (!form.name.trim()) {
      setValidationError('Channel name cannot be empty.');
      return;
    }
    if (form.kind === 'forum' && form.require_tag && form.available_tags.length === 0) {
      setValidationError('Add at least one forum tag before requiring tags on new posts.');
      return;
    }
    setValidationError('');
    await onSave(channel.id, patch);
  };

  const rolesDeepLink = guildPath(
    guildId,
    `/roles-permissions?tab=matrix&channel=${channel.id}`
  );

  return (
    <form
      onSubmit={handleSubmit}
      className={
        embedded
          ? 'bg-card flex flex-col min-h-full'
          : 'wlm-ledger rounded-xl overflow-hidden flex flex-col'
      }
    >
      {/* Inspector Header */}
      <div className="px-4 py-3.5 bg-inset border-b border-line space-y-2.5">
        <div className="flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5 min-w-0">
            <span className="p-2 rounded-xl bg-card border border-line text-accent-ink shrink-0">
              <Icon className="h-4 w-4" aria-hidden="true" />
            </span>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h2 className="font-display text-base font-bold text-ink truncate">
                  {isCategory ? channel.name : `#${channel.name}`}
                </h2>
                {isDirty && (
                  <span className="px-1.5 py-0.5 rounded-md text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border shrink-0">
                    Unsaved
                  </span>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2 mt-0.5 text-xs text-ink-muted">
                <span>{kindMeta.label}</span>
                <button
                  type="button"
                  onClick={handleCopyId}
                  className="inline-flex items-center gap-1 font-mono text-[11px] text-ink-secondary hover:text-ink px-1.5 py-0.5 rounded-md bg-card border border-line"
                  title="Copy channel ID"
                >
                  <span>{channel.id}</span>
                  {copiedId ? (
                    <CheckIcon className="h-3 w-3 text-sage-ink" aria-hidden="true" />
                  ) : (
                    <ClipboardDocumentIcon className="h-3 w-3" aria-hidden="true" />
                  )}
                </button>
              </div>
            </div>
          </div>

          {onCloseMobile && (
            <button
              type="button"
              onClick={onCloseMobile}
              aria-label="Close inspector"
              className="xl:hidden wlm-pressable p-1.5 rounded-lg text-ink-muted hover:text-ink hover:bg-hover"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {!isCategory && (
            <button
              type="button"
              disabled={!canCloneChannel}
              title={cloneDisabledReason || `Clone #${channel.name}`}
              onClick={() => onRequestClone(channel)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-card hover:bg-hover text-ink border border-line disabled:opacity-50 disabled:cursor-not-allowed"
            >
              <DocumentDuplicateIcon className="h-3.5 w-3.5" aria-hidden="true" />
              Clone
            </button>
          )}
          <button
            type="button"
            disabled={!channelEditable || channel.is_discord_system_protected}
            title={
              channel.is_discord_system_protected
                ? 'Discord forbids deleting Community Rules or Community Updates channels.'
                : `Delete ${channel.name}`
            }
            onClick={() => onRequestDelete(channel)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border disabled:opacity-45 disabled:cursor-not-allowed"
          >
            <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
            Delete
          </button>
        </div>
      </div>

      {/* Scrollable Inspector Content */}
      <div className="divide-y divide-line">
        {/* Bot Usage & Lock Safety Card */}
        {(usages.length > 0 || channel.lock_status || channel.is_discord_system_protected) && (
          <div className="p-4 space-y-2.5 bg-card">
            {channel.lock_status && (
              <div className="rounded-xl bg-clay-bg border border-clay-border p-3 flex items-start gap-2 text-xs text-clay-ink">
                <LockClosedIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <div>
                  <p className="font-semibold">Active /lock in progress</p>
                  <p className="mt-0.5 text-ink-secondary">
                    Permission sync and permission-copy cloning are paused while locked so pre-lock snapshots stay intact.
                  </p>
                </div>
              </div>
            )}

            {channel.is_discord_system_protected && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3 flex items-start gap-2 text-xs text-ochre-ink">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <div>
                  <p className="font-semibold">Protected Discord Community channel</p>
                  <p className="mt-0.5 text-ink-secondary">
                    Discord requires Community Rules and Community Updates channels and prevents deleting them.
                  </p>
                </div>
              </div>
            )}

            {usages.length > 0 && (
              <div className="space-y-1.5">
                <p className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                  Bot &amp; Server References ({usages.length})
                </p>
                <div className="flex flex-wrap gap-1.5">
                  {usages.map((u) => (
                    <span
                      key={`${u.key}-${u.label}`}
                      className={`px-2 py-0.5 rounded-lg text-xs font-medium border ${usageToneClass(u.tone)}`}
                    >
                      {u.label}
                    </span>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}

        {/* Permission Sync Card */}
        <div className="p-4 space-y-3 bg-card">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <ShieldCheckIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
              <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                Permission Sync
              </h3>
            </div>
            {!isCategory && (
              <span
                className={`px-2 py-0.5 rounded-lg text-xs font-semibold border ${
                  channel.sync_status === 'synced'
                    ? 'bg-sage-bg text-sage-ink border-sage-border'
                    : channel.sync_status === 'custom'
                      ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                      : 'bg-inset text-ink-muted border-line'
                }`}
              >
                {channel.sync_status === 'synced'
                  ? 'Synced with Category'
                  : channel.sync_status === 'custom'
                    ? 'Custom Overwrites'
                    : 'Top-Level Channel'}
              </span>
            )}
          </div>

          <p className="text-xs text-ink-secondary">
            {channel.role_overwrite_count} role overwrite
            {channel.role_overwrite_count === 1 ? '' : 's'}, {channel.member_overwrite_count}{' '}
            member overwrite{channel.member_overwrite_count === 1 ? '' : 's'}.
          </p>

          <div className="flex flex-wrap items-center gap-2">
            {!isCategory && (
              <button
                type="button"
                disabled={Boolean(syncDisabledReason) || syncing}
                title={syncDisabledReason || 'Copy parent category overwrites to this channel'}
                onClick={() => onRequestSync(channel)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border disabled:opacity-45"
              >
                <ArrowPathIcon className="h-3.5 w-3.5" aria-hidden="true" />
                {syncing ? 'Syncing...' : 'Sync with Category'}
              </button>
            )}
            <Link
              to={rolesDeepLink}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-medium bg-inset hover:bg-hover text-ink border border-line"
            >
              <span>Manage Role Overwrites</span>
              <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
            </Link>
          </div>

          {!isCategory && syncDisabledReason && channel.sync_status !== 'synced' && (
            <p className="text-xs text-ink-muted">{syncDisabledReason}</p>
          )}
        </div>

        {/* Section 1: General */}
        <div className="p-4 space-y-3.5 bg-card">
          <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
            General
          </h3>

          <div>
            <label htmlFor="inspector-channel-name" className="block text-xs font-medium text-ink-secondary mb-1">
              {isCategory ? 'Category Name' : 'Channel Name'}
            </label>
            <input
              id="inspector-channel-name"
              type="text"
              maxLength={100}
              disabled={!channelEditable}
              value={form.name}
              onChange={(e) => setForm((f) => ({ ...f, name: e.target.value }))}
              className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
            />
          </div>

          {!isCategory && (
            <div>
              <label htmlFor="inspector-channel-parent" className="block text-xs font-medium text-ink-secondary mb-1">
                Parent Category
              </label>
              <select
                id="inspector-channel-parent"
                disabled={!channelEditable}
                value={form.parent_id}
                onChange={(e) => setForm((f) => ({ ...f, parent_id: e.target.value }))}
                className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
              >
                <option value="">Uncategorized (Top-Level)</option>
                {categories.map((g) => (
                  <option key={g.category.id} value={g.category.id}>
                    {g.category.name}
                  </option>
                ))}
              </select>
            </div>
          )}

          {(channel.kind === 'text' || channel.kind === 'news') && hasNewsFeature && (
            <div className="flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5">
              <div>
                <p className="text-xs font-semibold text-ink">Announcement Channel</p>
                <p className="text-xs text-ink-muted">
                  Convert between standard Text and followable Announcement channel.
                </p>
              </div>
              <input
                type="checkbox"
                aria-label="Announcement Channel"
                disabled={!channelEditable}
                checked={form.kind === 'news'}
                onChange={(e) =>
                  setForm((f) => ({
                    ...f,
                    kind: e.target.checked ? 'news' : 'text',
                  }))
                }
                className="h-4 w-4 rounded border-line-strong text-accent"
              />
            </div>
          )}

          {kindMeta.supportsTopic && (
            <div>
              <div className="flex items-center justify-between gap-2 mb-1">
                <label htmlFor="inspector-channel-topic" className="text-xs font-medium text-ink-secondary">
                  {form.kind === 'forum' ? 'Post Guidelines' : 'Channel Topic'}
                </label>
                <span className="text-[11px] font-mono tabular-nums text-ink-muted">
                  {form.topic.length} / {kindMeta.maxTopicLength}
                </span>
              </div>
              <textarea
                id="inspector-channel-topic"
                rows={form.kind === 'forum' ? 4 : 3}
                maxLength={kindMeta.maxTopicLength}
                disabled={!channelEditable}
                value={form.topic}
                placeholder={
                  form.kind === 'forum'
                    ? 'Guidelines shown when members start a new forum post...'
                    : 'Tell members what this channel is for...'
                }
                onChange={(e) => setForm((f) => ({ ...f, topic: e.target.value }))}
                className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
              />
            </div>
          )}

          {kindMeta.supportsNsfw && (
            <label className="flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5 cursor-pointer">
              <div>
                <p className="text-xs font-semibold text-ink">Age-Restricted (18+)</p>
                <p className="text-xs text-ink-muted">
                  Requires members to confirm age before viewing content.
                </p>
              </div>
              <input
                type="checkbox"
                disabled={!channelEditable}
                checked={form.nsfw}
                onChange={(e) => setForm((f) => ({ ...f, nsfw: e.target.checked }))}
                className="h-4 w-4 rounded border-line-strong text-accent"
              />
            </label>
          )}
        </div>

        {/* Section 2: Activity & Threads */}
        {(kindMeta.supportsSlowmode ||
          kindMeta.supportsAutoArchive ||
          kindMeta.supportsThreadSlowmode) && (
          <div className="p-4 space-y-3.5 bg-card">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
              Activity &amp; Threads
            </h3>

            {kindMeta.supportsSlowmode && (
              <div className="space-y-2">
                <div className="flex items-center justify-between gap-2">
                  <label htmlFor="inspector-slowmode" className="text-xs font-medium text-ink-secondary">
                    Slowmode (seconds)
                  </label>
                  <input
                    id="inspector-slowmode"
                    type="number"
                    min={0}
                    max={21600}
                    disabled={!channelEditable}
                    value={form.rate_limit_per_user}
                    onChange={(e) =>
                      setForm((f) => ({
                        ...f,
                        rate_limit_per_user: Math.max(0, Math.min(21600, Number(e.target.value) || 0)),
                      }))
                    }
                    className="w-24 px-2 py-1 rounded-lg text-xs font-mono text-right bg-inset border border-line text-ink disabled:opacity-60"
                  />
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {SLOWMODE_PRESETS.map((preset) => {
                    const active = Number(form.rate_limit_per_user) === preset.value;
                    return (
                      <button
                        key={preset.value}
                        type="button"
                        disabled={!channelEditable}
                        onClick={() =>
                          setForm((f) => ({ ...f, rate_limit_per_user: preset.value }))
                        }
                        className={`wlm-pressable px-2 py-1 rounded-lg text-xs font-medium border disabled:opacity-50 ${
                          active
                            ? 'bg-accent-soft text-accent-ink border-accent-border'
                            : 'bg-inset text-ink-secondary border-line hover:bg-hover'
                        }`}
                      >
                        {preset.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            )}

            {kindMeta.supportsAutoArchive && (
              <div>
                <label htmlFor="inspector-auto-archive" className="block text-xs font-medium text-ink-secondary mb-1">
                  Default Thread Auto-Archive
                </label>
                <select
                  id="inspector-auto-archive"
                  disabled={!channelEditable}
                  value={form.default_auto_archive_duration}
                  onChange={(e) =>
                    setForm((f) => ({
                      ...f,
                      default_auto_archive_duration: Number(e.target.value),
                    }))
                  }
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
                >
                  {AUTO_ARCHIVE_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
            )}

            {kindMeta.supportsThreadSlowmode && (
              <div>
                <label htmlFor="inspector-thread-slowmode" className="block text-xs font-medium text-ink-secondary mb-1">
                  Default Thread Slowmode (seconds)
                </label>
                <input
                  id="inspector-thread-slowmode"
                  type="number"
                  min={0}
                  max={21600}
                  disabled={!channelEditable}
                  value={form.default_thread_rate_limit_per_user}
                  onChange={(e) =>
                    setForm((f) => ({
                      ...f,
                      default_thread_rate_limit_per_user: Math.max(
                        0,
                        Math.min(21600, Number(e.target.value) || 0)
                      ),
                    }))
                  }
                  className="w-full px-3 py-2 rounded-xl text-sm font-mono bg-inset border border-line text-ink disabled:opacity-60"
                />
              </div>
            )}
          </div>
        )}

        {/* Section 3: Voice & Video */}
        {kindMeta.supportsVoice && (
          <div className="p-4 space-y-3.5 bg-card">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
              Voice &amp; Video
            </h3>

            <div className="space-y-2">
              <div className="flex items-center justify-between gap-2 mb-1">
                <label htmlFor="inspector-bitrate" className="text-xs font-medium text-ink-secondary">
                  Bitrate
                </label>
                <span className="text-xs font-mono font-semibold text-ink tabular-nums">
                  {isLegacyOverCapBitrate
                    ? `${formatBitrateKbps(form.bitrate)} legacy (slider clamped to ${formatBitrateKbps(maxBitrate)})`
                    : `${formatBitrateKbps(form.bitrate)} (max ${formatBitrateKbps(maxBitrate)})`}
                </span>
              </div>
              <input
                id="inspector-bitrate"
                type="range"
                min={8000}
                max={maxBitrate}
                step={1000}
                disabled={!channelEditable}
                value={Math.min(form.bitrate, maxBitrate)}
                onChange={(e) => setForm((f) => ({ ...f, bitrate: Number(e.target.value) }))}
                className="w-full accent-accent"
              />
              {isLegacyOverCapBitrate && (
                <div className="rounded-lg bg-ochre-bg border border-ochre-border px-3 py-2 text-xs text-ochre-ink flex flex-wrap items-center justify-between gap-2">
                  <span>
                    This channel retains a legacy {formatBitrateKbps(form.bitrate)} bitrate above the current server cap ({formatBitrateKbps(maxBitrate)}). Lower it to save bitrate changes.
                  </span>
                  {channelEditable && (
                    <button
                      type="button"
                      onClick={() => setForm((f) => ({ ...f, bitrate: maxBitrate }))}
                      className="wlm-pressable px-2.5 py-1 rounded-md text-[11px] font-semibold bg-card border border-ochre-border text-ink hover:bg-hover shrink-0"
                    >
                      Reset to server max
                    </button>
                  )}
                </div>
              )}
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label htmlFor="inspector-user-limit" className="block text-xs font-medium text-ink-secondary mb-1">
                  User Limit (0 = Unlimited)
                </label>
                <input
                  id="inspector-user-limit"
                  type="number"
                  min={0}
                  max={maxUserLimit}
                  disabled={!channelEditable}
                  value={form.user_limit}
                  onChange={(e) =>
                    setForm((f) => ({
                      ...f,
                      user_limit: Math.max(0, Math.min(maxUserLimit, Number(e.target.value) || 0)),
                    }))
                  }
                  className="w-full px-3 py-2 rounded-xl text-sm font-mono bg-inset border border-line text-ink disabled:opacity-60"
                />
              </div>

              <div>
                <label htmlFor="inspector-video-quality" className="block text-xs font-medium text-ink-secondary mb-1">
                  Video Quality
                </label>
                <select
                  id="inspector-video-quality"
                  disabled={!channelEditable}
                  value={form.video_quality_mode}
                  onChange={(e) =>
                    setForm((f) => ({ ...f, video_quality_mode: Number(e.target.value) }))
                  }
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
                >
                  {VIDEO_QUALITY_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div>
              <label htmlFor="inspector-rtc-region" className="block text-xs font-medium text-ink-secondary mb-1">
                Voice Region Override
              </label>
              <select
                id="inspector-rtc-region"
                disabled={!channelEditable}
                value={form.rtc_region}
                onChange={(e) => setForm((f) => ({ ...f, rtc_region: e.target.value }))}
                className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
              >
                {RTC_REGION_OPTIONS.map((opt) => (
                  <option key={opt.value || 'auto'} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </div>
          </div>
        )}

        {/* Section 4: Forum Setup */}
        {kindMeta.supportsForum && (
          <div className="p-4 space-y-4 bg-card">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
              Forum Setup
            </h3>

            <label className="flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5 cursor-pointer">
              <div>
                <p className="text-xs font-semibold text-ink">Require tag on new posts</p>
                <p className="text-xs text-ink-muted">
                  Members must choose at least one tag when creating a forum post.
                </p>
              </div>
              <input
                type="checkbox"
                disabled={!channelEditable}
                checked={form.require_tag}
                onChange={(e) => setForm((f) => ({ ...f, require_tag: e.target.checked }))}
                className="h-4 w-4 rounded border-line-strong text-accent"
              />
            </label>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label htmlFor="inspector-sort-order" className="block text-xs font-medium text-ink-secondary mb-1">
                  Default Sort Order
                </label>
                <select
                  id="inspector-sort-order"
                  disabled={!channelEditable}
                  value={form.default_sort_order}
                  onChange={(e) => setForm((f) => ({ ...f, default_sort_order: e.target.value }))}
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
                >
                  {FORUM_SORT_ORDER_OPTIONS.map((opt) => (
                    <option key={opt.value || 'default'} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>

              <div>
                <label htmlFor="inspector-forum-layout" className="block text-xs font-medium text-ink-secondary mb-1">
                  Default Layout
                </label>
                <select
                  id="inspector-forum-layout"
                  disabled={!channelEditable}
                  value={form.default_forum_layout}
                  onChange={(e) =>
                    setForm((f) => ({ ...f, default_forum_layout: Number(e.target.value) }))
                  }
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink disabled:opacity-60"
                >
                  {FORUM_LAYOUT_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div className="space-y-2">
              <label htmlFor="inspector-reaction-mode" className="block text-xs font-medium text-ink-secondary">
                Default Post Reaction Emoji
              </label>
              <div className="flex flex-wrap items-center gap-2">
                <select
                  id="inspector-reaction-mode"
                  disabled={!channelEditable}
                  value={form.defaultReactionMode}
                  onChange={(e) =>
                    setForm((f) => ({ ...f, defaultReactionMode: e.target.value }))
                  }
                  className="px-2.5 py-1.5 rounded-xl text-xs bg-inset border border-line text-ink disabled:opacity-60"
                >
                  <option value="none">None</option>
                  <option value="unicode">Unicode emoji</option>
                  {guildEmojis.length > 0 && <option value="custom">Server emoji</option>}
                </select>

                {form.defaultReactionMode === 'unicode' && (
                  <input
                    type="text"
                    disabled={!channelEditable}
                    value={form.defaultReactionUnicode}
                    maxLength={16}
                    placeholder="❤️"
                    aria-label="Default reaction unicode emoji"
                    onChange={(e) =>
                      setForm((f) => ({ ...f, defaultReactionUnicode: e.target.value }))
                    }
                    className="w-24 px-2.5 py-1.5 rounded-xl text-sm bg-inset border border-line text-ink"
                  />
                )}

                {form.defaultReactionMode === 'custom' && (
                  <select
                    aria-label="Default reaction server emoji"
                    disabled={!channelEditable}
                    value={form.defaultReactionCustomId}
                    onChange={(e) =>
                      setForm((f) => ({ ...f, defaultReactionCustomId: e.target.value }))
                    }
                    className="px-2.5 py-1.5 rounded-xl text-xs bg-inset border border-line text-ink"
                  >
                    <option value="">Choose server emoji</option>
                    {guildEmojis.map((em) => (
                      <option key={em.id} value={em.id}>
                        :{em.name}:
                      </option>
                    ))}
                  </select>
                )}
              </div>
            </div>

            <ForumTagsEditor
              tags={form.available_tags}
              guildEmojis={guildEmojis}
              disabled={!channelEditable}
              onChange={(nextTags) => setForm((f) => ({ ...f, available_tags: nextTags }))}
            />
          </div>
        )}
      </div>

      {/* Validation error & Sticky Footer */}
      {validationError && (
        <div className="px-4 py-2.5 bg-clay-bg border-t border-clay-border text-xs text-clay-ink">
          {validationError}
        </div>
      )}

      {!channelEditable && (
        <div className="px-4 py-2.5 bg-inset border-t border-line text-xs text-ink-muted">
          Read-only view: live Discord Manage Channels permission is required for both you and the bot to save changes.
        </div>
      )}

      <div className="sticky bottom-0 px-4 py-3 bg-inset border-t border-line flex items-center justify-end gap-2">
        <button
          type="button"
          disabled={!isDirty || saving}
          onClick={() => {
            setForm(createFormState(channel));
            setValidationError('');
          }}
          className="wlm-pressable px-3.5 py-2 rounded-xl text-xs font-medium bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
        >
          Reset
        </button>
        <button
          type="submit"
          disabled={!channelEditable || !isDirty || saving}
          className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-45"
        >
          {saving ? 'Saving...' : 'Save Changes'}
        </button>
      </div>
    </form>
  );
}

function useIsDesktopXl() {
  const [isDesktop, setIsDesktop] = useState(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return true;
    }
    const mq = window.matchMedia('(min-width: 1280px)');
    return mq ? Boolean(mq.matches) : true;
  });

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return undefined;
    }
    const mq = window.matchMedia('(min-width: 1280px)');
    if (!mq) {
      return undefined;
    }
    const sync = () => setIsDesktop(Boolean(mq.matches));
    sync();
    if (typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', sync);
      return () => mq.removeEventListener('change', sync);
    }
    mq.addListener?.(sync);
    return () => mq.removeListener?.(sync);
  }, []);

  return isDesktop;
}

function ChannelInspectorPane({
  mobileOpen,
  onCloseMobile,
  ...bodyProps
}) {
  const { isCalmMotion } = usePreferences();
  const isDesktopXl = useIsDesktopXl();
  const showMobileDrawer = !isDesktopXl && Boolean(mobileOpen && bodyProps.channel);
  const drawerRef = useRef(null);
  useFocusTrap(drawerRef, showMobileDrawer);
  useModalEscape(showMobileDrawer, onCloseMobile, bodyProps.saving);

  if (isDesktopXl) {
    return (
      <aside
        aria-label="Channel inspector"
        className="xl:sticky xl:top-16 max-h-[calc(100vh-5.5rem)] overflow-y-auto"
      >
        <InspectorBody {...bodyProps} onCloseMobile={null} />
      </aside>
    );
  }

  return (
    <ModalPortal>
      <AnimatePresence>
        {showMobileDrawer && (
        <div
          className="fixed inset-0 z-50 flex justify-end"
          role="dialog"
          aria-modal="true"
          aria-label="Channel inspector drawer"
        >
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: isCalmMotion ? 0.05 : 0.16 }}
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={() => !bodyProps.saving && onCloseMobile?.()}
            aria-hidden="true"
          />
          <motion.div
            ref={drawerRef}
            tabIndex={-1}
            initial={isCalmMotion ? { opacity: 0 } : { opacity: 0, x: 28 }}
            animate={isCalmMotion ? { opacity: 1 } : { opacity: 1, x: 0 }}
            exit={isCalmMotion ? { opacity: 0 } : { opacity: 0, x: 20 }}
            transition={{ duration: isCalmMotion ? 0.08 : 0.22 }}
            className="relative z-10 w-full max-w-lg h-full bg-card border-l border-line overflow-y-auto focus:outline-none"
          >
            <InspectorBody {...bodyProps} embedded onCloseMobile={onCloseMobile} />
          </motion.div>
        </div>
      )}
      </AnimatePresence>
    </ModalPortal>
  );
}

export default ChannelInspectorPane;
