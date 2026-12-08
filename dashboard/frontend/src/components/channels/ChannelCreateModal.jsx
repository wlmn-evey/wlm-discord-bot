import React, { useEffect, useId, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { XMarkIcon } from '@heroicons/react/24/outline';
import { usePreferences } from '../../context/PreferencesContext';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { useModalEscape } from '../modalStack';
import ModalPortal from '../ModalPortal';
import ForumTagsEditor from './ForumTagsEditor';
import {
  AUTO_ARCHIVE_OPTIONS,
  CHANNEL_KINDS,
  SLOWMODE_PRESETS,
  formatBitrateKbps,
  getChannelKindMeta,
} from './channelConstants';

const CREATABLE_KIND_KEYS = ['text', 'news', 'forum', 'voice', 'stage', 'category'];

function ChannelCreateModal({
  open,
  initialKind = 'text',
  initialParentId = '',
  categories = [],
  guildEmojis = [],
  hasCommunity = false,
  hasNewsFeature = false,
  guildMaxBitrate = 96000,
  stageMaxBitrate = 64000,
  canSyncPermissions = false,
  busy = false,
  onClose,
  onCreate,
}) {
  const { isCalmMotion } = usePreferences();
  const dialogRef = useRef(null);
  const titleId = useId();
  useFocusTrap(dialogRef, open);
  useModalEscape(open, onClose, busy);

  const [kind, setKind] = useState(initialKind);
  const [name, setName] = useState('');
  const [parentId, setParentId] = useState(initialParentId);
  const [syncWithCategory, setSyncWithCategory] = useState(false);
  const [topic, setTopic] = useState('');
  const [nsfw, setNsfw] = useState(false);
  const [slowmode, setSlowmode] = useState(0);
  const [autoArchive, setAutoArchive] = useState(1440);
  const [bitrate, setBitrate] = useState(64000);
  const [userLimit, setUserLimit] = useState(0);
  const [requireTag, setRequireTag] = useState(false);
  const [availableTags, setAvailableTags] = useState([]);
  const [error, setError] = useState('');

  useEffect(() => {
    if (!open) return;
    setKind(initialKind || 'text');
    setName('');
    setParentId(initialKind === 'category' ? '' : initialParentId || '');
    setSyncWithCategory(Boolean(initialParentId && initialKind !== 'category' && canSyncPermissions));
    setTopic('');
    setNsfw(false);
    setSlowmode(0);
    setAutoArchive(1440);
    setBitrate(64000);
    setUserLimit(0);
    setRequireTag(false);
    setAvailableTags([]);
    setError('');
  }, [open, initialKind, initialParentId, canSyncPermissions]);

  const kindMeta = getChannelKindMeta(kind);
  const maxBitrate = kind === 'stage' ? stageMaxBitrate : guildMaxBitrate;
  const maxUserLimit = kind === 'stage' ? 10000 : 99;

  const isKindDisabled = (k) => {
    const meta = CHANNEL_KINDS[k];
    if (!meta) return true;
    if (meta.communityRequired && !hasCommunity) return true;
    if (meta.newsFeatureRequired && !hasNewsFeature) return true;
    return false;
  };

  const handleSubmit = async (e) => {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) {
      setError('Enter a channel name.');
      return;
    }
    if (kind === 'forum' && requireTag && availableTags.length === 0) {
      setError('Add at least one tag before enabling Require tag on new posts.');
      return;
    }

    const payload = {
      name: trimmed,
      kind,
    };

    if (kind !== 'category') {
      if (parentId) {
        payload.parent_id = parentId;
        payload.sync_with_category = Boolean(syncWithCategory && canSyncPermissions);
      }
      if (kindMeta.supportsTopic && topic.trim()) {
        payload.topic = topic;
      }
      if (kindMeta.supportsNsfw) {
        payload.nsfw = Boolean(nsfw);
      }
      if (kindMeta.supportsSlowmode && slowmode > 0) {
        payload.rate_limit_per_user = Number(slowmode);
      }
      if (kindMeta.supportsAutoArchive) {
        payload.default_auto_archive_duration = Number(autoArchive);
      }
      if (kindMeta.supportsVoice) {
        payload.bitrate = Math.min(Number(bitrate), maxBitrate);
        payload.user_limit = Math.min(Number(userLimit) || 0, maxUserLimit);
      }
      if (kindMeta.supportsForum) {
        payload.available_tags = availableTags;
        payload.require_tag = Boolean(requireTag);
      }
    }

    setError('');
    await onCreate(payload);
  };

  return (
    <ModalPortal>
      <AnimatePresence>
        {open && (
        <div
          className="fixed inset-0 z-[60] flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
        >
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: isCalmMotion ? 0.05 : 0.16 }}
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={() => !busy && onClose?.()}
            aria-hidden="true"
          />
          <motion.div
            ref={dialogRef}
            tabIndex={-1}
            initial={isCalmMotion ? { opacity: 0 } : { opacity: 0, scale: 0.96, y: 8 }}
            animate={isCalmMotion ? { opacity: 1 } : { opacity: 1, scale: 1, y: 0 }}
            exit={isCalmMotion ? { opacity: 0 } : { opacity: 0, scale: 0.97, y: 6 }}
            transition={{ duration: isCalmMotion ? 0.06 : 0.2 }}
            className="wlm-popover relative z-10 w-full max-w-xl max-h-[90vh] overflow-y-auto rounded-2xl p-6 focus:outline-none"
          >
            <div className="flex items-start justify-between gap-3 mb-4">
              <div>
                <h2 id={titleId} className="font-display text-lg font-bold text-ink">
                  {kind === 'category' ? 'Create New Category' : 'Create New Channel'}
                </h2>
                <p className="text-xs text-ink-muted mt-0.5">
                  Creates the {kind === 'category' ? 'category' : 'channel'} live in Discord and records an admin audit entry.
                </p>
              </div>
              <button
                type="button"
                disabled={busy}
                onClick={() => !busy && onClose?.()}
                aria-label="Close create dialog"
                className="wlm-pressable p-1 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
              >
                <XMarkIcon className="h-5 w-5" aria-hidden="true" />
              </button>
            </div>

            <form onSubmit={handleSubmit} className="space-y-4">
              {/* Kind selector */}
              <div>
                <span className="block text-xs font-semibold uppercase tracking-wider text-ink-muted mb-2">
                  Type
                </span>
                <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
                  {CREATABLE_KIND_KEYS.map((k) => {
                    const meta = CHANNEL_KINDS[k];
                    const Icon = meta.icon;
                    const disabled = isKindDisabled(k);
                    const active = kind === k;
                    return (
                      <button
                        key={k}
                        type="button"
                        disabled={disabled || busy}
                        onClick={() => {
                          setKind(k);
                          if (k === 'category') {
                            setParentId('');
                            setSyncWithCategory(false);
                          } else if (k === 'stage' && bitrate > stageMaxBitrate) {
                            setBitrate(stageMaxBitrate);
                          }
                        }}
                        title={
                          disabled
                            ? 'Requires Community Server enabled in Discord'
                            : meta.description
                        }
                        className={`wlm-pressable flex items-center gap-2 px-3 py-2 rounded-xl text-left text-xs font-semibold border disabled:opacity-45 ${
                          active
                            ? 'bg-accent-soft text-accent-ink border-accent-border'
                            : 'bg-inset text-ink border-line hover:bg-hover'
                        }`}
                      >
                        <Icon className="h-4 w-4 shrink-0" aria-hidden="true" />
                        <span className="truncate">{meta.shortLabel}</span>
                      </button>
                    );
                  })}
                </div>
                {(!hasCommunity || !hasNewsFeature) && (
                  <p className="text-[11px] text-ink-muted mt-1.5">
                    Announcement, Forum, and Stage channels require Discord Community Server enabled.
                  </p>
                )}
              </div>

              {/* Name */}
              <div>
                <label htmlFor="create-channel-name" className="block text-xs font-medium text-ink-secondary mb-1">
                  {kind === 'category' ? 'Category Name' : 'Channel Name'}
                </label>
                <input
                  id="create-channel-name"
                  type="text"
                  required
                  maxLength={100}
                  disabled={busy}
                  value={name}
                  placeholder={kind === 'category' ? 'Community Events' : 'welcome-lounge'}
                  onChange={(e) => setName(e.target.value)}
                  className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                />
              </div>

              {/* Parent Category + Sync Toggle */}
              {kind !== 'category' && (
                <div className="space-y-2.5">
                  <div>
                    <label htmlFor="create-channel-parent" className="block text-xs font-medium text-ink-secondary mb-1">
                      Parent Category
                    </label>
                    <select
                      id="create-channel-parent"
                      disabled={busy}
                      value={parentId}
                      onChange={(e) => {
                        const next = e.target.value;
                        setParentId(next);
                        if (!next) setSyncWithCategory(false);
                      }}
                      className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                    >
                      <option value="">Uncategorized (Top-Level)</option>
                      {categories.map((g) => (
                        <option key={g.category.id} value={g.category.id}>
                          {g.category.name}
                        </option>
                      ))}
                    </select>
                  </div>

                  {parentId && (
                    <label className="flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5 cursor-pointer">
                      <div>
                        <p className="text-xs font-semibold text-ink">Sync permissions with category</p>
                        <p className="text-xs text-ink-muted">
                          {canSyncPermissions
                            ? 'Copies the selected category permission overwrites onto the new channel.'
                            : 'Manage Roles permission is required to sync category overwrites.'}
                        </p>
                      </div>
                      <input
                        type="checkbox"
                        disabled={busy || !canSyncPermissions}
                        checked={Boolean(syncWithCategory && canSyncPermissions)}
                        onChange={(e) => setSyncWithCategory(e.target.checked)}
                        className="h-4 w-4 rounded border-line-strong text-accent"
                      />
                    </label>
                  )}
                </div>
              )}

              {/* Topic */}
              {kindMeta.supportsTopic && (
                <div>
                  <div className="flex items-center justify-between gap-2 mb-1">
                    <label htmlFor="create-channel-topic" className="text-xs font-medium text-ink-secondary">
                      {kind === 'forum' ? 'Post Guidelines (optional)' : 'Channel Topic (optional)'}
                    </label>
                    <span className="text-[11px] font-mono text-ink-muted">
                      {topic.length} / {kindMeta.maxTopicLength}
                    </span>
                  </div>
                  <textarea
                    id="create-channel-topic"
                    rows={3}
                    maxLength={kindMeta.maxTopicLength}
                    disabled={busy}
                    value={topic}
                    onChange={(e) => setTopic(e.target.value)}
                    className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                  />
                </div>
              )}

              {/* Slowmode & Auto-Archive */}
              {(kindMeta.supportsSlowmode || kindMeta.supportsAutoArchive) && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  {kindMeta.supportsSlowmode && (
                    <div>
                      <label htmlFor="create-channel-slowmode" className="block text-xs font-medium text-ink-secondary mb-1">
                        Slowmode
                      </label>
                      <select
                        id="create-channel-slowmode"
                        disabled={busy}
                        value={slowmode}
                        onChange={(e) => setSlowmode(Number(e.target.value))}
                        className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                      >
                        {SLOWMODE_PRESETS.map((p) => (
                          <option key={p.value} value={p.value}>
                            {p.label}
                          </option>
                        ))}
                      </select>
                    </div>
                  )}

                  {kindMeta.supportsAutoArchive && (
                    <div>
                      <label htmlFor="create-channel-archive" className="block text-xs font-medium text-ink-secondary mb-1">
                        Default Thread Auto-Archive
                      </label>
                      <select
                        id="create-channel-archive"
                        disabled={busy}
                        value={autoArchive}
                        onChange={(e) => setAutoArchive(Number(e.target.value))}
                        className="w-full px-3 py-2 rounded-xl text-sm bg-inset border border-line text-ink"
                      >
                        {AUTO_ARCHIVE_OPTIONS.map((opt) => (
                          <option key={opt.value} value={opt.value}>
                            {opt.label}
                          </option>
                        ))}
                      </select>
                    </div>
                  )}
                </div>
              )}

              {/* Voice / Stage */}
              {kindMeta.supportsVoice && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div>
                    <label htmlFor="create-channel-bitrate" className="block text-xs font-medium text-ink-secondary mb-1">
                      Bitrate: {formatBitrateKbps(Math.min(bitrate, maxBitrate))}
                    </label>
                    <input
                      id="create-channel-bitrate"
                      type="range"
                      min={8000}
                      max={maxBitrate}
                      step={1000}
                      disabled={busy}
                      value={Math.min(bitrate, maxBitrate)}
                      onChange={(e) => setBitrate(Number(e.target.value))}
                      className="w-full accent-accent"
                    />
                  </div>
                  <div>
                    <label htmlFor="create-channel-user-limit" className="block text-xs font-medium text-ink-secondary mb-1">
                      User Limit (0 = Unlimited)
                    </label>
                    <input
                      id="create-channel-user-limit"
                      type="number"
                      min={0}
                      max={maxUserLimit}
                      disabled={busy}
                      value={userLimit}
                      onChange={(e) =>
                        setUserLimit(Math.max(0, Math.min(maxUserLimit, Number(e.target.value) || 0)))
                      }
                      className="w-full px-3 py-2 rounded-xl text-sm font-mono bg-inset border border-line text-ink"
                    />
                  </div>
                </div>
              )}

              {/* Forum Setup */}
              {kindMeta.supportsForum && (
                <div className="space-y-3 pt-1">
                  <label className="flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5 cursor-pointer">
                    <span className="text-xs font-semibold text-ink">Require tag on new posts</span>
                    <input
                      type="checkbox"
                      disabled={busy}
                      checked={requireTag}
                      onChange={(e) => setRequireTag(e.target.checked)}
                      className="h-4 w-4 rounded border-line-strong text-accent"
                    />
                  </label>
                  <ForumTagsEditor
                    tags={availableTags}
                    guildEmojis={guildEmojis}
                    disabled={busy}
                    onChange={setAvailableTags}
                  />
                </div>
              )}

              {/* NSFW */}
              {kindMeta.supportsNsfw && (
                <label className="flex items-center justify-between gap-3 rounded-xl bg-inset border border-line px-3 py-2.5 cursor-pointer">
                  <span className="text-xs font-semibold text-ink">Age-Restricted (18+)</span>
                  <input
                    type="checkbox"
                    disabled={busy}
                    checked={nsfw}
                    onChange={(e) => setNsfw(e.target.checked)}
                    className="h-4 w-4 rounded border-line-strong text-accent"
                  />
                </label>
              )}

              {error && (
                <p className="text-xs text-clay-ink bg-clay-bg border border-clay-border rounded-xl px-3 py-2">
                  {error}
                </p>
              )}

              <div className="flex items-center justify-end gap-2 pt-2 border-t border-line">
                <button
                  type="button"
                  disabled={busy}
                  onClick={onClose}
                  className="wlm-pressable px-4 py-2 rounded-xl text-sm font-medium bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busy}
                  className="wlm-pressable px-4 py-2 rounded-xl text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  {busy
                    ? 'Creating...'
                    : kind === 'category'
                      ? 'Create Category'
                      : 'Create Channel'}
                </button>
              </div>
            </form>
          </motion.div>
        </div>
      )}
      </AnimatePresence>
    </ModalPortal>
  );
}

export default ChannelCreateModal;
