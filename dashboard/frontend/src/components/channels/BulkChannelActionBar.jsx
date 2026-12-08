import React, { useMemo, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  AdjustmentsHorizontalIcon,
  ArrowPathIcon,
  FolderIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { usePreferences } from '../../context/PreferencesContext';
import ConfirmDialog from '../ConfirmDialog';
import ModalPortal from '../ModalPortal';
import {
  AUTO_ARCHIVE_OPTIONS,
  SLOWMODE_PRESETS,
  formatAutoArchive,
  formatSlowmode,
} from './channelConstants';

function computeBulkPreview(selectedChannels, pendingAction, categories) {
  if (!pendingAction) return { affected: [], skipped: [], title: '', description: '' };

  const affected = [];
  const skipped = [];
  const catMap = new Map(categories.map((g) => [g.category.id, g.category.name]));

  for (const ch of selectedChannels) {
    if (ch.kind === 'category') {
      skipped.push({ channel: ch, reason: 'Categories are skipped in bulk channel actions.' });
      continue;
    }

    switch (pendingAction.action) {
      case 'sync_permissions': {
        if (!ch.parent_id) {
          skipped.push({ channel: ch, reason: 'Uncategorized (no parent category).' });
        } else if (ch.lock_status) {
          skipped.push({ channel: ch, reason: 'Active /lock prevents permission sync.' });
        } else if (ch.sync_status === 'synced') {
          skipped.push({ channel: ch, reason: 'Already synced with parent category.' });
        } else {
          affected.push(ch);
        }
        break;
      }
      case 'move_category': {
        const targetPid = pendingAction.parent_id || null;
        if (pendingAction.lock_permissions && ch.lock_status) {
          skipped.push({ channel: ch, reason: 'Active /lock prevents syncing permissions on move.' });
        } else if ((ch.parent_id || null) === targetPid && !pendingAction.lock_permissions) {
          skipped.push({ channel: ch, reason: 'Already in target category.' });
        } else {
          affected.push(ch);
        }
        break;
      }
      case 'set_slowmode': {
        if (!['text', 'forum', 'voice', 'stage'].includes(ch.kind)) {
          skipped.push({ channel: ch, reason: 'Slowmode is not supported on this channel type.' });
        } else if (Number(ch.rate_limit_per_user || 0) === pendingAction.rate_limit_per_user) {
          skipped.push({ channel: ch, reason: 'Already set to this slowmode.' });
        } else {
          affected.push(ch);
        }
        break;
      }
      case 'set_nsfw': {
        if (Boolean(ch.nsfw) === pendingAction.nsfw) {
          skipped.push({ channel: ch, reason: 'Already matches this age-restriction state.' });
        } else {
          affected.push(ch);
        }
        break;
      }
      case 'set_auto_archive': {
        if (!['text', 'news', 'forum'].includes(ch.kind)) {
          skipped.push({ channel: ch, reason: 'Auto-archive is only supported on Text, Announcement, and Forum channels.' });
        } else if (Number(ch.default_auto_archive_duration || 1440) === pendingAction.default_auto_archive_duration) {
          skipped.push({ channel: ch, reason: 'Already set to this auto-archive duration.' });
        } else {
          affected.push(ch);
        }
        break;
      }
      default:
        break;
    }
  }

  let title = 'Confirm bulk channel action';
  let description = '';
  if (pendingAction.action === 'sync_permissions') {
    title = 'Sync permissions for selected channels?';
    description = `Will replace custom permission overwrites on ${affected.length} channel(s) to match their parent categories.`;
  } else if (pendingAction.action === 'move_category') {
    const destLabel = pendingAction.parent_id
      ? catMap.get(pendingAction.parent_id) || 'selected category'
      : 'Uncategorized (Top-Level)';
    title = `Move channels to ${destLabel}?`;
    description = pendingAction.lock_permissions
      ? `Will move ${affected.length} channel(s) into ${destLabel} and sync their permissions with the category.`
      : `Will move ${affected.length} channel(s) into ${destLabel} while keeping existing permissions.`;
  } else if (pendingAction.action === 'set_slowmode') {
    const label = formatSlowmode(pendingAction.rate_limit_per_user);
    title = `Set slowmode to ${label}?`;
    description = `Will update slowmode to ${label} on ${affected.length} eligible channel(s).`;
  } else if (pendingAction.action === 'set_nsfw') {
    title = pendingAction.nsfw ? 'Mark selected channels Age-Restricted (18+)?' : 'Remove Age-Restricted (18+) flag?';
    description = `Will update the age-restriction flag on ${affected.length} channel(s).`;
  } else if (pendingAction.action === 'set_auto_archive') {
    const label = formatAutoArchive(pendingAction.default_auto_archive_duration);
    title = `Set thread auto-archive to ${label}?`;
    description = `Will set default thread auto-archive to ${label} on ${affected.length} eligible channel(s).`;
  }

  return { affected, skipped, title, description };
}

function BulkChannelActionBar({
  selectedChannels = [],
  categories = [],
  canSyncPermissions = false,
  busy = false,
  onClearSelection,
  onExecuteBulk,
}) {
  const { isCalmMotion } = usePreferences();
  const [targetCategoryId, setTargetCategoryId] = useState('');
  const [syncOnMove, setSyncOnMove] = useState(false);
  const [slowmodeSeconds, setSlowmodeSeconds] = useState(10);
  const [autoArchiveMinutes, setAutoArchiveMinutes] = useState(1440);
  const [pendingAction, setPendingAction] = useState(null);

  const count = selectedChannels.length;
  const overLimit = count > 50;

  const preview = useMemo(
    () => computeBulkPreview(selectedChannels, pendingAction, categories),
    [selectedChannels, pendingAction, categories]
  );

  const handleConfirm = async () => {
    if (!pendingAction || overLimit) return;
    const payload = {
      channel_ids: selectedChannels.map((c) => c.id),
      ...pendingAction,
    };
    const ok = await onExecuteBulk(payload);
    if (ok) {
      setPendingAction(null);
    }
  };

  return (
    <>
      <ModalPortal>
        <AnimatePresence>
          {count > 0 && (
            <motion.div
              role="region"
              aria-label="Bulk channel actions"
              initial={isCalmMotion ? { opacity: 0 } : { opacity: 0, y: 20 }}
              animate={isCalmMotion ? { opacity: 1 } : { opacity: 1, y: 0 }}
              exit={isCalmMotion ? { opacity: 0 } : { opacity: 0, y: 16 }}
              transition={{ duration: isCalmMotion ? 0.06 : 0.2 }}
              className="fixed bottom-4 left-4 right-4 md:left-[18rem] md:right-6 z-[45] mx-auto max-w-5xl wlm-popover rounded-xl p-3.5"
            >
            <div className="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-line">
              <div className="flex items-center gap-2">
                <AdjustmentsHorizontalIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                <span className="font-display text-sm font-bold text-ink">
                  {count} channel{count === 1 ? '' : 's'} selected
                </span>
                {overLimit && (
                  <span className="px-2 py-0.5 rounded-md text-xs font-semibold bg-clay-bg text-clay-ink border border-clay-border">
                    Max 50 per bulk action
                  </span>
                )}
              </div>
              <button
                type="button"
                disabled={busy}
                onClick={onClearSelection}
                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-inset hover:bg-hover text-ink-secondary border border-line"
              >
                <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                Clear Selection
              </button>
            </div>

            <div className="pt-3 flex flex-wrap items-center gap-2.5 text-xs">
              {/* Move Category group */}
              <div className="flex flex-wrap items-center gap-1.5 bg-inset border border-line rounded-xl px-2 py-1.5">
                <FolderIcon className="h-3.5 w-3.5 text-ink-muted shrink-0" aria-hidden="true" />
                <select
                  aria-label="Bulk target category"
                  disabled={busy || overLimit}
                  value={targetCategoryId}
                  onChange={(e) => {
                    const next = e.target.value;
                    setTargetCategoryId(next);
                    if (!next) setSyncOnMove(false);
                  }}
                  className="bg-card border border-line rounded-lg px-2 py-1 text-xs text-ink max-w-[150px]"
                >
                  <option value="">Uncategorized</option>
                  {categories.map((g) => (
                    <option key={g.category.id} value={g.category.id}>
                      {g.category.name}
                    </option>
                  ))}
                </select>
                <label className="inline-flex items-center gap-1 text-ink-secondary cursor-pointer">
                  <input
                    type="checkbox"
                    disabled={busy || overLimit || !targetCategoryId || !canSyncPermissions}
                    checked={Boolean(syncOnMove && targetCategoryId && canSyncPermissions)}
                    onChange={(e) => setSyncOnMove(e.target.checked)}
                    className="rounded border-line-strong text-accent"
                  />
                  <span>Sync perms</span>
                </label>
                <button
                  type="button"
                  disabled={busy || overLimit}
                  onClick={() =>
                    setPendingAction({
                      action: 'move_category',
                      parent_id: targetCategoryId || null,
                      lock_permissions: Boolean(syncOnMove && targetCategoryId && canSyncPermissions),
                    })
                  }
                  className="wlm-pressable px-2.5 py-1 rounded-lg font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-45"
                >
                  Move
                </button>
              </div>

              {/* Sync Permissions */}
              <button
                type="button"
                disabled={busy || overLimit || !canSyncPermissions}
                title={
                  canSyncPermissions
                    ? 'Sync selected channels with their parent categories'
                    : 'Manage Roles permission is required to sync permissions'
                }
                onClick={() => setPendingAction({ action: 'sync_permissions' })}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-xl font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border disabled:opacity-45"
              >
                <ArrowPathIcon className="h-3.5 w-3.5" aria-hidden="true" />
                Sync Permissions
              </button>

              {/* Set Slowmode */}
              <div className="flex items-center gap-1.5 bg-inset border border-line rounded-xl px-2 py-1.5">
                <select
                  aria-label="Bulk slowmode value"
                  disabled={busy || overLimit}
                  value={slowmodeSeconds}
                  onChange={(e) => setSlowmodeSeconds(Number(e.target.value))}
                  className="bg-card border border-line rounded-lg px-2 py-1 text-xs text-ink"
                >
                  {SLOWMODE_PRESETS.map((p) => (
                    <option key={p.value} value={p.value}>
                      Slowmode: {p.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  disabled={busy || overLimit}
                  onClick={() =>
                    setPendingAction({
                      action: 'set_slowmode',
                      rate_limit_per_user: slowmodeSeconds,
                    })
                  }
                  className="wlm-pressable px-2.5 py-1 rounded-lg font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
                >
                  Apply
                </button>
              </div>

              {/* Set NSFW */}
              <div className="flex items-center gap-1 bg-inset border border-line rounded-xl px-2 py-1.5">
                <button
                  type="button"
                  disabled={busy || overLimit}
                  onClick={() => setPendingAction({ action: 'set_nsfw', nsfw: true })}
                  className="wlm-pressable px-2 py-1 rounded-lg font-medium bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
                >
                  Mark 18+
                </button>
                <button
                  type="button"
                  disabled={busy || overLimit}
                  onClick={() => setPendingAction({ action: 'set_nsfw', nsfw: false })}
                  className="wlm-pressable px-2 py-1 rounded-lg font-medium bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
                >
                  Clear 18+
                </button>
              </div>

              {/* Set Auto-Archive */}
              <div className="flex items-center gap-1.5 bg-inset border border-line rounded-xl px-2 py-1.5">
                <select
                  aria-label="Bulk auto-archive duration"
                  disabled={busy || overLimit}
                  value={autoArchiveMinutes}
                  onChange={(e) => setAutoArchiveMinutes(Number(e.target.value))}
                  className="bg-card border border-line rounded-lg px-2 py-1 text-xs text-ink"
                >
                  {AUTO_ARCHIVE_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      Archive: {opt.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  disabled={busy || overLimit}
                  onClick={() =>
                    setPendingAction({
                      action: 'set_auto_archive',
                      default_auto_archive_duration: autoArchiveMinutes,
                    })
                  }
                  className="wlm-pressable px-2.5 py-1 rounded-lg font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-45"
                >
                  Apply
                </button>
              </div>
            </div>
          </motion.div>
        )}
        </AnimatePresence>
      </ModalPortal>

      {/* Preview ConfirmDialog */}
      <ConfirmDialog
        open={Boolean(pendingAction)}
        variant={pendingAction?.action === 'sync_permissions' ? 'warning' : 'primary'}
        title={preview.title}
        description={preview.description}
        confirmLabel={`Apply to ${preview.affected.length} Channel${preview.affected.length === 1 ? '' : 's'}`}
        confirmDisabled={preview.affected.length === 0 || overLimit}
        busy={busy}
        onConfirm={handleConfirm}
        onCancel={() => setPendingAction(null)}
      >
        <div className="space-y-3 max-h-60 overflow-y-auto text-xs">
          {preview.affected.length > 0 && (
            <div className="space-y-1">
              <p className="font-semibold text-ink">
                Will update ({preview.affected.length}):
              </p>
              <div className="flex flex-wrap gap-1.5">
                {preview.affected.map((ch) => (
                  <span
                    key={ch.id}
                    className="px-2 py-0.5 rounded-md bg-sage-bg text-sage-ink border border-sage-border font-medium"
                  >
                    #{ch.name}
                  </span>
                ))}
              </div>
            </div>
          )}

          {preview.skipped.length > 0 && (
            <div className="space-y-1">
              <p className="font-semibold text-ochre-ink">
                Will skip ({preview.skipped.length}):
              </p>
              <ul className="space-y-1">
                {preview.skipped.map(({ channel, reason }) => (
                  <li
                    key={channel.id}
                    className="px-2.5 py-1.5 rounded-lg bg-inset border border-line text-ink-secondary"
                  >
                    <span className="font-semibold text-ink">#{channel.name}:</span> {reason}
                  </li>
                ))}
              </ul>
            </div>
          )}

          {preview.affected.length === 0 && (
            <p className="px-3 py-2 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink">
              None of the selected channels are eligible for this action.
            </p>
          )}
        </div>
      </ConfirmDialog>
    </>
  );
}

export default BulkChannelActionBar;
