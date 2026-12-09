import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  BeakerIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  SparklesIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { provisionChannel, provisionRole, stageRehearsalAction } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import {
  parseRoleColorHex,
  roleColorHex,
  wcagContrastLabel,
  wcagContrastRatio,
} from '../roles/permissionDefs';
import {
  CHANNEL_KIND_LABELS,
  INLINE_ROLE_COLOR_SWATCHES,
  PRIVACY_PRESET_OPTIONS,
  matchSuggestedCategory,
  normalizeDiscordChannelName,
  readSafeGuildMetadata,
  resolveChannelPreset,
  resolveRolePreset,
} from './slotPresets';

const DISCORD_DARK_BG = '#313338';
const DISCORD_LIGHT_BG = '#f2f3f5';

/**
 * Compact modal launched directly from ChannelPicker, RolePicker, or CategoryPicker
 * to let the bot create and configure a missing Discord channel, category, or role
 * without leaving the current settings form.
 */
export default function InlineProvisionModal({
  open,
  resourceType = 'channel', // 'channel' | 'category' | 'role'
  preset = null,
  initialName = '',
  allowedKinds = null,
  bindToSetting = false,
  provisionContext = null,
  forceLive = false,
  onClose,
  onCreated,
}) {
  const rawMeta = useGuildMetadata();
  const meta = useMemo(() => readSafeGuildMetadata(rawMeta), [rawMeta]);
  const isRehearsal = Boolean(rawMeta?.rehearsalMode && !forceLive);
  const upsertStagedAction =
    typeof rawMeta?.upsertStagedAction === 'function' ? rawMeta.upsertStagedAction : null;
  const toast = useToast();

  const dialogRef = useRef(null);
  const nameInputRef = useRef(null);
  const titleId = useId();

  const isRole = resourceType === 'role';
  const isCategory = resourceType === 'category';

  const channelPreset = useMemo(
    () => resolveChannelPreset(isCategory ? 'category' : preset),
    [isCategory, preset]
  );
  const rolePreset = useMemo(() => resolveRolePreset(preset), [preset]);

  const effectiveAllowedKinds = useMemo(() => {
    if (isCategory) return ['category'];
    if (Array.isArray(allowedKinds) && allowedKinds.length > 0) return allowedKinds;
    if (channelPreset.kind === 'forum') return ['forum', 'text'];
    return [channelPreset.kind || 'text'];
  }, [isCategory, allowedKinds, channelPreset.kind]);

  const defaultKind = useMemo(() => {
    if (isCategory) return 'category';
    const wanted = channelPreset.kind || effectiveAllowedKinds[0] || 'text';
    if (effectiveAllowedKinds.includes(wanted)) return wanted;
    return effectiveAllowedKinds[0] || 'text';
  }, [isCategory, channelPreset.kind, effectiveAllowedKinds]);

  // Form state
  const [name, setName] = useState('');
  const [kind, setKind] = useState('text');
  const [parentMode, setParentMode] = useState('existing'); // 'existing' | 'new'
  const [parentId, setParentId] = useState('');
  const [newCategoryName, setNewCategoryName] = useState('');
  const [newCategoryPrivate, setNewCategoryPrivate] = useState(false);
  const [privacyPreset, setPrivacyPreset] = useState('inherit_category');
  const [topic, setTopic] = useState('');
  const [forumTagsText, setForumTagsText] = useState('');
  const [postInitialPanel, setPostInitialPanel] = useState(false);

  // Role-specific form state
  const [colorInt, setColorInt] = useState(0);
  const [colorInput, setColorInput] = useState('');
  const [hoist, setHoist] = useState(false);
  const [mentionable, setMentionable] = useState(false);

  // Submission & recovery states
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState('');
  const [duplicateConflict, setDuplicateConflict] = useState(null);
  const [communityError, setCommunityError] = useState(null);
  const prevOpenRef = useRef(false);

  useEffect(() => {
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;
    if (!open || wasOpen) return;
    setErrorMsg('');
    setDuplicateConflict(null);
    setCommunityError(null);
    setSubmitting(false);

    if (isRole) {
      setName(initialName.trim() || rolePreset.name || 'New Role');
      const col = Number(rolePreset.color || 0);
      setColorInt(col);
      setColorInput(col ? roleColorHex(col) || '' : '');
      setHoist(Boolean(rolePreset.hoist));
      setMentionable(Boolean(rolePreset.mentionable));
    } else if (isCategory) {
      setName(initialName.trim() || channelPreset.name || 'Community');
      setKind('category');
      setPrivacyPreset(channelPreset.privacy_preset || 'public_chat');
      setTopic('');
      setForumTagsText('');
      setPostInitialPanel(false);
    } else {
      const startKind = defaultKind;
      setKind(startKind);
      const startName = initialName.trim() || channelPreset.name || 'new-channel';
      setName(normalizeDiscordChannelName(startName, startKind) || startName);
      setPrivacyPreset(channelPreset.privacy_preset || 'inherit_category');
      setTopic(channelPreset.topic || '');
      const tags = Array.isArray(channelPreset.forum_tags)
        ? channelPreset.forum_tags.map((t) => (typeof t === 'string' ? t : t.name)).filter(Boolean)
        : [];
      setForumTagsText(tags.join(', '));
      setPostInitialPanel(false);

      const matchedCat = matchSuggestedCategory(meta.categories, channelPreset.suggestedCategoryName);
      setParentMode('existing');
      setParentId(matchedCat);
      setNewCategoryName(channelPreset.suggestedCategoryName || '');
      setNewCategoryPrivate(channelPreset.privacy_preset === 'staff_only');
    }
  }, [open, isRole, isCategory, initialName, channelPreset, rolePreset, defaultKind, meta.categories]);

  useFocusTrap(dialogRef, open, { initialFocusRef: nameInputRef });
  useModalEscape(open, onClose, submitting);

  const selectedPrivacyMeta = useMemo(
    () =>
      PRIVACY_PRESET_OPTIONS.find((opt) => opt.value === privacyPreset) ||
      PRIVACY_PRESET_OPTIONS[0],
    [privacyPreset]
  );

  const previewChannelName = useMemo(
    () => normalizeDiscordChannelName(name, kind) || name.trim(),
    [name, kind]
  );

  const roleColorHexValue = colorInt ? roleColorHex(colorInt) : null;
  const darkContrast = roleColorHexValue
    ? wcagContrastRatio(roleColorHexValue, DISCORD_DARK_BG)
    : null;
  const lightContrast = roleColorHexValue
    ? wcagContrastRatio(roleColorHexValue, DISCORD_LIGHT_BG)
    : null;

  const showCommunityHint = !isRole && !isCategory && (kind === 'forum' || kind === 'news') && !meta.hasCommunity;
  const showHierarchyCaution =
    isRole &&
    (meta.botCeilingCompressed || (typeof meta.botTopPosition === 'number' && meta.botTopPosition <= 1));
  const missingGoLivePermissionNote = isRehearsal
    ? isRole
      ? meta.botPermissions?.manage_roles === false
        ? 'Will need Manage Roles when you Go Live.'
        : ''
      : meta.botPermissions?.manage_channels === false
        ? 'Will need Manage Channels when you Go Live.'
        : ''
    : '';

  const resolveSettingKey = (defaultKey) => {
    if (typeof bindToSetting === 'string' && bindToSetting.trim()) return bindToSetting.trim();
    if (bindToSetting === true && defaultKey) return defaultKey;
    return null;
  };

  const submitProvision = async ({ allowDuplicate = false, overrideKind = null } = {}) => {
    const trimmedName = name.trim();
    if (!trimmedName) {
      setErrorMsg(isRole ? 'Enter a role name first.' : 'Enter a channel name first.');
      return;
    }

    setSubmitting(true);
    setErrorMsg('');
    setDuplicateConflict(null);
    setCommunityError(null);

    try {
      if (isRole) {
        const payload = {
          purpose: rolePreset.purpose || 'custom',
          name: trimmedName,
          color: colorInt,
          hoist: Boolean(hoist),
          mentionable: Boolean(mentionable),
          allow_duplicate: allowDuplicate,
          bind_to_setting: Boolean(bindToSetting),
        };
        if (isRehearsal) {
          const res = await stageRehearsalAction(
            {
              action_type: 'create_role',
              purpose: rolePreset.purpose || 'custom',
              setting_key: resolveSettingKey(rolePreset.bindSetting),
              display_name: trimmedName,
              payload,
            },
            meta.guildId
          );
          const previewRole = res?.role || res?.preview_entity || null;
          if (res?.staged_action) {
            upsertStagedAction?.(res.staged_action, previewRole);
          } else if (previewRole) {
            meta.upsertRole?.(previewRole);
          }
          meta.refreshMetadata?.({ fresh: true });
          toast.success(
            `Staged @${previewRole?.name || trimmedName} in Rehearsal Plan and selected it.`
          );
          onCreated?.(previewRole, res);
          onClose?.();
          return;
        }
        const res = await provisionRole(payload, meta.guildId);
        if (res?.role) {
          meta.upsertRole?.(res.role);
        }
        meta.refreshMetadata?.({ fresh: true });
        if (res?.position_warning) {
          toast.warning(res.position_warning);
        } else {
          toast.success(`Created @${res?.role?.name || trimmedName} and selected it.`);
        }
        onCreated?.(res?.role, res);
        onClose?.();
        return;
      }

      const activeKind = overrideKind || (isCategory ? 'category' : kind);
      const finalName =
        activeKind === 'category'
          ? trimmedName
          : normalizeDiscordChannelName(trimmedName, activeKind) || trimmedName;

      const parsedTags =
        activeKind === 'forum'
          ? forumTagsText
              .split(',')
              .map((t) => t.trim())
              .filter(Boolean)
              .slice(0, 20)
              .map((t) => ({ name: t }))
          : undefined;

      const payload = {
        purpose: isCategory ? 'custom' : channelPreset.purpose || 'custom',
        name: finalName,
        kind: activeKind,
        parent_id:
          activeKind === 'category' || parentMode === 'new' ? null : parentId || null,
        create_parent_category:
          activeKind !== 'category' && parentMode === 'new' && newCategoryName.trim()
            ? {
                name: newCategoryName.trim(),
                private_to_staff: Boolean(newCategoryPrivate),
              }
            : null,
        topic: activeKind === 'category' ? null : topic.trim() || null,
        privacy_preset: privacyPreset,
        staff_role_ids:
          Array.isArray(provisionContext?.staff_role_ids) &&
          provisionContext.staff_role_ids.length > 0
            ? provisionContext.staff_role_ids
            : undefined,
        unapproved_role_id: provisionContext?.unapproved_role_id || undefined,
        member_role_id: provisionContext?.member_role_id || undefined,
        forum_tags: parsedTags && parsedTags.length > 0 ? parsedTags : undefined,
        allow_duplicate: allowDuplicate,
        bind_to_setting: Boolean(bindToSetting),
        post_initial_panel: Boolean(postInitialPanel && channelPreset.supportsPostPanel),
      };

      if (isRehearsal) {
        const stagedPayload =
          activeKind === 'category'
            ? { ...payload, private_to_staff: privacyPreset === 'staff_only' }
            : payload;
        const res = await stageRehearsalAction(
          {
            action_type: activeKind === 'category' ? 'create_category' : 'create_channel',
            purpose: isCategory ? 'custom' : channelPreset.purpose || 'custom',
            setting_key: isCategory ? null : resolveSettingKey(channelPreset.bindSetting),
            display_name: finalName,
            payload: stagedPayload,
          },
          meta.guildId
        );
        if (res?.created_category_action) {
          upsertStagedAction?.(res.created_category_action, res.created_category || null);
        } else if (res?.created_category) {
          meta.upsertChannel?.(res.created_category);
        }
        const previewChannel = res?.channel || res?.preview_entity || null;
        if (res?.staged_action) {
          upsertStagedAction?.(res.staged_action, previewChannel);
        } else if (previewChannel) {
          meta.upsertChannel?.(previewChannel);
        }
        meta.refreshMetadata?.({ fresh: true });
        const stagedLabel =
          activeKind === 'category'
            ? previewChannel?.name || finalName
            : `#${previewChannel?.name || finalName}`;
        toast.success(`Staged ${stagedLabel} in Rehearsal Plan and selected it.`);
        onCreated?.(previewChannel, res);
        onClose?.();
        return;
      }

      const res = await provisionChannel(payload, meta.guildId);
      if (res?.created_category) {
        meta.upsertChannel?.(res.created_category);
      }
      if (res?.channel) {
        meta.upsertChannel?.(res.channel);
      }
      meta.refreshMetadata?.({ fresh: true });

      const createdLabel =
        activeKind === 'category'
          ? res?.channel?.name || finalName
          : `#${res?.channel?.name || finalName}`;

      if (Array.isArray(res?.warnings) && res.warnings.length > 0) {
        toast.warning(`Created ${createdLabel}. ${res.warnings[0]}`);
      } else {
        toast.success(`Created ${createdLabel} and selected it.`);
      }

      onCreated?.(res?.channel, res);
      onClose?.();
    } catch (err) {
      if (
        err?.status === 409 &&
        (err?.code === 'channel_already_exists' || err?.code === 'role_already_exists')
      ) {
        const existing = err.data?.existing_channel || err.data?.existing_role || null;
        setDuplicateConflict({
          code: err.code,
          message: err.message,
          existing,
        });
      } else if (err?.status === 400 && err?.code === 'community_required') {
        setCommunityError({
          message: err.message,
          fallbackKind: err.data?.fallback_kind || 'text',
        });
      } else {
        setErrorMsg(err?.message || 'Could not create this Discord resource right now.');
      }
    } finally {
      setSubmitting(false);
    }
  };

  const handleReuseExisting = () => {
    const existing = duplicateConflict?.existing;
    if (!existing) return;
    if (isRole) {
      meta.upsertRole?.(existing);
      toast.info(`Selected existing @${existing.name}.`);
    } else {
      meta.upsertChannel?.(existing);
      toast.info(
        `Selected existing ${existing.kind === 'category' ? existing.name : `#${existing.name}`}.`
      );
    }
    onCreated?.(existing, { reused: true });
    onClose?.();
  };

  const handleColorHexInput = (raw) => {
    setColorInput(raw);
    const parsed = parseRoleColorHex(raw);
    if (parsed !== null) {
      setColorInt(parsed);
    }
  };

  if (!open) return null;

  const modalTitle = isRehearsal
    ? isRole
      ? 'Stage a role in Rehearsal Plan'
      : isCategory
        ? 'Stage a category in Rehearsal Plan'
        : 'Stage a channel in Rehearsal Plan'
    : isRole
      ? 'Let the bot create & set up a role'
      : isCategory
        ? 'Let the bot create a category'
        : 'Let the bot create & set up a channel';

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[80] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
      >
        <div
          className="fixed inset-0 backdrop-blur-[2px]"
          style={{ backgroundColor: 'var(--scrim)' }}
          onClick={() => !submitting && onClose?.()}
          aria-hidden="true"
        />

        <div
          ref={dialogRef}
          tabIndex={-1}
          className="wlm-popover relative z-10 w-full max-w-lg rounded-2xl border border-line-strong bg-card overflow-hidden focus:outline-none max-h-[90vh] flex flex-col"
        >
          {/* Header */}
          <div className="px-5 py-4 border-b border-line bg-inset/35 flex items-start justify-between gap-3">
            <div className="flex items-start gap-2.5">
              <span
                className={`p-2 rounded-xl border shrink-0 ${
                  isRehearsal
                    ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                    : 'bg-accent-soft text-accent-ink border-accent-border'
                }`}
              >
                {isRehearsal ? (
                  <BeakerIcon className="h-4 w-4" aria-hidden="true" />
                ) : (
                  <SparklesIcon className="h-4 w-4" aria-hidden="true" />
                )}
              </span>
              <div>
                <h2 id={titleId} className="font-display text-base font-bold text-ink">
                  {modalTitle}
                </h2>
                <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
                  {isRehearsal
                    ? 'Adds this item to your Staged Plan with zero Discord changes until you Go Live.'
                    : isRole
                      ? rolePreset.description || 'Creates the role in Discord and selects it here immediately.'
                      : isCategory
                        ? 'Creates a new Discord category and selects it right away.'
                        : 'Creates the channel in Discord with safe bot permissions and selects it immediately.'}
                </p>
              </div>
            </div>
            <button
              type="button"
              disabled={submitting}
              onClick={() => !submitting && onClose?.()}
              aria-label="Close modal"
              className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
            >
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          </div>

          {/* Body */}
          <form
            onSubmit={(e) => {
              e.preventDefault();
              submitProvision();
            }}
            className="flex-1 overflow-y-auto px-5 py-4 space-y-4"
          >
            {/* Rehearsal Mode zero-write guarantee notice */}
            {isRehearsal && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-xs text-ochre-ink space-y-1">
                <p className="leading-relaxed">
                  Rehearsal Mode: nothing is created in Discord yet. This item is added to your
                  Staged Plan and created when you Go Live.
                </p>
                {missingGoLivePermissionNote && (
                  <p className="font-semibold text-ink">{missingGoLivePermissionNote}</p>
                )}
              </div>
            )}
            {/* Duplicate 409 conflict recovery */}
            {duplicateConflict && (
              <div
                role="alert"
                className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 space-y-2.5 text-xs text-ochre-ink"
              >
                <div className="flex items-start gap-2">
                  <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <div className="space-y-1">
                    <p className="font-semibold text-ink">
                      {isRole
                        ? `@${duplicateConflict.existing?.name || name} already exists in Discord`
                        : `${isCategory ? '' : '#'}${duplicateConflict.existing?.name || previewChannelName} already exists in Discord`}
                    </p>
                    <p>{duplicateConflict.message}</p>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2 pt-0.5">
                  {duplicateConflict.existing && (
                    <button
                      type="button"
                      disabled={submitting}
                      onClick={handleReuseExisting}
                      className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                    >
                      {isRole
                        ? `Use existing @${duplicateConflict.existing.name}`
                        : `Use existing ${duplicateConflict.existing.kind === 'category' ? duplicateConflict.existing.name : `#${duplicateConflict.existing.name}`}`}
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={submitting}
                    onClick={() => submitProvision({ allowDuplicate: true })}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line"
                  >
                    {isRehearsal ? 'Stage duplicate anyway' : 'Create duplicate anyway'}
                  </button>
                </div>
              </div>
            )}

            {/* Community feature 400 fallback */}
            {communityError && (
              <div
                role="alert"
                className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 space-y-2.5 text-xs text-ochre-ink"
              >
                <div className="flex items-start gap-2">
                  <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <div className="space-y-1">
                    <p className="font-semibold text-ink">Discord Community Mode required</p>
                    <p>{communityError.message}</p>
                    {!effectiveAllowedKinds.includes(communityError.fallbackKind || 'text') && (
                      <p className="text-ink-secondary">
                        This setting requires a Forum channel. Enable Community Mode in Discord
                        Server Settings, then try again.
                      </p>
                    )}
                  </div>
                </div>
                {effectiveAllowedKinds.includes(communityError.fallbackKind || 'text') && (
                  <button
                    type="button"
                    disabled={submitting}
                    onClick={() => {
                      const fallback = communityError.fallbackKind || 'text';
                      setKind(fallback);
                      submitProvision({ overrideKind: fallback });
                    }}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                  >
                    {isRehearsal
                      ? `Stage as Standard Text Channel (#${previewChannelName})`
                      : `Create as Standard Text Channel (#${previewChannelName})`}
                  </button>
                )}
              </div>
            )}

            {/* Generic error */}
            {errorMsg && (
              <div
                role="alert"
                className="rounded-xl bg-clay-bg border border-clay-border px-3.5 py-2.5 text-xs text-clay-ink flex items-start gap-2"
              >
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <span>{errorMsg}</span>
              </div>
            )}

            {/* Name */}
            <div className="space-y-1.5">
              <label htmlFor={`${titleId}-name`} className="block text-xs font-semibold text-ink">
                {isRole ? 'Role Name' : isCategory ? 'Category Name' : 'Channel Name'}
              </label>
              <input
                ref={nameInputRef}
                id={`${titleId}-name`}
                type="text"
                required
                maxLength={100}
                disabled={submitting}
                value={name}
                onChange={(e) => {
                  setName(e.target.value);
                  setDuplicateConflict(null);
                }}
                className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-sm text-ink focus:border-accent focus:outline-none"
              />
              {!isRole && !isCategory && previewChannelName && previewChannelName !== name && (
                <p className="text-[11px] text-ink-muted">
                  Discord name: <span className="font-mono text-ink">#{previewChannelName}</span>
                </p>
              )}
            </div>

            {/* Channel fields */}
            {!isRole && !isCategory && (
              <>
                {effectiveAllowedKinds.length > 1 ? (
                  <div className="space-y-1.5">
                    <label
                      htmlFor={`${titleId}-kind`}
                      className="block text-xs font-semibold text-ink"
                    >
                      Channel Type
                    </label>
                    <div className="grid grid-cols-2 gap-2">
                      {effectiveAllowedKinds.map((k) => {
                        const selected = kind === k;
                        return (
                          <button
                            key={k}
                            type="button"
                            disabled={submitting}
                            onClick={() => {
                              setKind(k);
                              setCommunityError(null);
                            }}
                            className={`px-3 py-2 rounded-lg text-xs font-semibold border text-left transition-colors ${
                              selected
                                ? 'bg-accent-soft text-accent-ink border-accent-border'
                                : 'bg-canvas text-ink-secondary border-line hover:bg-hover hover:text-ink'
                            }`}
                          >
                            {CHANNEL_KIND_LABELS[k] || k}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                ) : (
                  <div className="flex items-center justify-between rounded-lg bg-inset/45 border border-line px-3 py-2 text-xs">
                    <span className="text-ink-muted">Channel Type</span>
                    <span className="font-semibold text-ink">
                      {CHANNEL_KIND_LABELS[kind] || kind}
                    </span>
                  </div>
                )}

                {showCommunityHint && !communityError && (
                  <div className="rounded-xl bg-ochre-bg/70 border border-ochre-border px-3 py-2.5 text-xs text-ochre-ink flex items-start justify-between gap-2">
                    <span>
                      Forum and Announcement channels require Discord Community Mode to be enabled
                      on this server.
                    </span>
                    {effectiveAllowedKinds.includes('text') && (
                      <button
                        type="button"
                        onClick={() => setKind('text')}
                        className="shrink-0 underline font-semibold text-ink"
                      >
                        Use Text instead
                      </button>
                    )}
                  </div>
                )}

                {/* Parent category */}
                <div className="space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <label
                      htmlFor={`${titleId}-parent`}
                      className="block text-xs font-semibold text-ink"
                    >
                      Parent Category
                    </label>
                    <button
                      type="button"
                      disabled={submitting}
                      onClick={() =>
                        setParentMode((m) => (m === 'existing' ? 'new' : 'existing'))
                      }
                      className="text-[11px] font-semibold text-accent-ink hover:underline"
                    >
                      {parentMode === 'existing'
                        ? isRehearsal
                          ? '+ Stage new category'
                          : '+ Create new category'
                        : 'Use existing category'}
                    </button>
                  </div>

                  {parentMode === 'existing' ? (
                    <select
                      id={`${titleId}-parent`}
                      disabled={submitting}
                      value={parentId}
                      onChange={(e) => setParentId(e.target.value)}
                      className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink focus:border-accent"
                    >
                      <option value="">Top-level (no category)</option>
                      {meta.categories.map((cat) => (
                        <option key={cat.id} value={cat.id}>
                          {cat.is_staged ? `${cat.name} (Staged)` : cat.name}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <div className="rounded-xl bg-inset/45 border border-line p-3 space-y-2.5">
                      <input
                        id={`${titleId}-parent`}
                        type="text"
                        maxLength={100}
                        disabled={submitting}
                        value={newCategoryName}
                        onChange={(e) => setNewCategoryName(e.target.value)}
                        placeholder="e.g. Staff & Moderation"
                        className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink"
                      />
                      <label className="inline-flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                        <input
                          type="checkbox"
                          checked={newCategoryPrivate}
                          disabled={submitting}
                          onChange={(e) => setNewCategoryPrivate(e.target.checked)}
                          className="h-3.5 w-3.5 rounded border-line-strong accent-accent"
                        />
                        Make new category private to staff
                      </label>
                    </div>
                  )}
                </div>

                {/* Access / Privacy preset */}
                <div className="space-y-1.5">
                  <label
                    htmlFor={`${titleId}-privacy`}
                    className="block text-xs font-semibold text-ink"
                  >
                    Access &amp; Permissions Preset
                  </label>
                  <select
                    id={`${titleId}-privacy`}
                    disabled={submitting}
                    value={privacyPreset}
                    onChange={(e) => setPrivacyPreset(e.target.value)}
                    className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink focus:border-accent"
                  >
                    {PRIVACY_PRESET_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                  <p className="text-[11px] text-ink-muted leading-relaxed">
                    {selectedPrivacyMeta.summary}
                  </p>
                </div>

                {/* Topic */}
                <div className="space-y-1.5">
                  <label
                    htmlFor={`${titleId}-topic`}
                    className="block text-xs font-semibold text-ink"
                  >
                    Channel Topic (optional)
                  </label>
                  <textarea
                    id={`${titleId}-topic`}
                    rows={2}
                    maxLength={1024}
                    disabled={submitting}
                    value={topic}
                    onChange={(e) => setTopic(e.target.value)}
                    placeholder="Short description shown at the top of the channel in Discord"
                    className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink focus:border-accent"
                  />
                </div>

                {/* Starter Forum tags */}
                {kind === 'forum' && (
                  <div className="space-y-1.5">
                    <label
                      htmlFor={`${titleId}-tags`}
                      className="block text-xs font-semibold text-ink"
                    >
                      Starter Forum Tags (comma-separated)
                    </label>
                    <input
                      id={`${titleId}-tags`}
                      type="text"
                      disabled={submitting}
                      value={forumTagsText}
                      onChange={(e) => setForumTagsText(e.target.value)}
                      placeholder="Unanswered, Answered, Solved"
                      className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink focus:border-accent"
                    />
                  </div>
                )}

                {channelPreset.supportsPostPanel && (
                  <label className="flex items-start gap-2.5 rounded-xl bg-inset/45 border border-line p-3 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={postInitialPanel}
                      disabled={submitting}
                      onChange={(e) => setPostInitialPanel(e.target.checked)}
                      className="mt-0.5 h-3.5 w-3.5 rounded border-line-strong accent-accent"
                    />
                    <span>
                      <strong className="text-ink">
                        {isRehearsal
                          ? 'Stage starter interactive panel'
                          : 'Post starter interactive panel'}
                      </strong>{' '}
                      {isRehearsal
                        ? 'to post after this channel is created when you Go Live.'
                        : 'right after creating this channel.'}
                    </span>
                  </label>
                )}
              </>
            )}

            {/* Category privacy option */}
            {isCategory && (
              <div className="space-y-1.5">
                <label
                  htmlFor={`${titleId}-cat-privacy`}
                  className="block text-xs font-semibold text-ink"
                >
                  Category Visibility
                </label>
                <select
                  id={`${titleId}-cat-privacy`}
                  disabled={submitting}
                  value={privacyPreset}
                  onChange={(e) => setPrivacyPreset(e.target.value)}
                  className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink focus:border-accent"
                >
                  <option value="public_chat">Visible to all members</option>
                  <option value="staff_only">Private to staff roles and the bot</option>
                </select>
              </div>
            )}

            {/* Role fields */}
            {isRole && (
              <>
                <div className="space-y-2">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-ink">Role Color</span>
                    {roleColorHexValue && (
                      <span className="font-mono text-[11px] text-ink-muted">
                        Dark {darkContrast ? `${darkContrast.toFixed(1)}:1 (${wcagContrastLabel(darkContrast)})` : ''} · Light{' '}
                        {lightContrast ? `${lightContrast.toFixed(1)}:1 (${wcagContrastLabel(lightContrast)})` : ''}
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {INLINE_ROLE_COLOR_SWATCHES.map((swatch) => {
                      const active = colorInt === swatch.color;
                      const hex = swatch.color ? roleColorHex(swatch.color) : null;
                      return (
                        <button
                          key={swatch.label}
                          type="button"
                          disabled={submitting}
                          title={swatch.label}
                          aria-label={`Color ${swatch.label}`}
                          aria-pressed={active}
                          onClick={() => {
                            setColorInt(swatch.color);
                            setColorInput(hex || '');
                          }}
                          className={`h-7 w-7 rounded-lg border flex items-center justify-center transition-transform ${
                            active
                              ? 'border-ink ring-2 ring-accent scale-105'
                              : 'border-line hover:scale-105'
                          }`}
                          style={{ backgroundColor: hex || 'var(--bg-inset)' }}
                        >
                          {swatch.color === 0 && (
                            <span className="text-[10px] font-mono text-ink-muted">∅</span>
                          )}
                        </button>
                      );
                    })}
                    <input
                      type="text"
                      aria-label="Custom hex color"
                      maxLength={7}
                      disabled={submitting}
                      value={colorInput}
                      onChange={(e) => handleColorHexInput(e.target.value)}
                      placeholder="#2ecc71"
                      className="w-24 rounded-lg bg-canvas border border-line-strong px-2 py-1.5 text-xs font-mono text-ink"
                    />
                  </div>
                </div>

                <div className="flex flex-wrap gap-4 pt-1">
                  <label className="inline-flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={hoist}
                      disabled={submitting}
                      onChange={(e) => setHoist(e.target.checked)}
                      className="h-3.5 w-3.5 rounded border-line-strong accent-accent"
                    />
                    Display separately in member list
                  </label>
                  <label className="inline-flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={mentionable}
                      disabled={submitting}
                      onChange={(e) => setMentionable(e.target.checked)}
                      className="h-3.5 w-3.5 rounded border-line-strong accent-accent"
                    />
                    Allow anyone to @mention
                  </label>
                </div>

                <div className="rounded-xl bg-sage-bg/55 border border-sage-border px-3 py-2.5 text-xs text-sage-ink flex items-start gap-2">
                  <CheckCircleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                  <span>
                    Created with zero elevated permissions and placed below the bot role so the bot
                    can assign it right away.
                  </span>
                </div>

                {showHierarchyCaution && (
                  <div className="rounded-xl bg-ochre-bg border border-ochre-border px-3 py-2.5 text-xs text-ochre-ink flex items-start gap-2">
                    <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    <span>
                      The bot role is currently near the bottom of your Discord role list. Move the
                      bot role higher in Discord Server Settings &gt; Roles if it cannot assign this
                      role after creation.
                    </span>
                  </div>
                )}
              </>
            )}

            {/* Footer buttons */}
            <div className="flex items-center justify-end gap-2.5 pt-2 border-t border-line">
              <button
                type="button"
                disabled={submitting}
                onClick={() => !submitting && onClose?.()}
                className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={submitting || !name.trim()}
                className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {submitting
                  ? isRehearsal
                    ? 'Staging in Rehearsal Plan...'
                    : 'Creating in Discord...'
                  : isRehearsal
                    ? isRole
                      ? 'Stage & Select Role'
                      : isCategory
                        ? 'Stage & Select Category'
                        : 'Stage & Select Channel'
                    : isRole
                      ? 'Create & Select Role'
                      : isCategory
                        ? 'Create & Select Category'
                        : 'Create & Select Channel'}
              </button>
            </div>
          </form>
        </div>
      </div>
    </ModalPortal>
  );
}
