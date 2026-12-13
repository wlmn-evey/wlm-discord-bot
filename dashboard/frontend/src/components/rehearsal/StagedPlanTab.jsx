import React, { useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  Cog6ToothIcon,
  FolderIcon,
  HashtagIcon,
  RocketLaunchIcon,
  Squares2X2Icon,
  TagIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { clearRehearsalStaged, deleteRehearsalStaged, guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber, roleColorHex } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';
import { emitRehearsalUpdated, getActionTypeMeta, orderedStagedActions, stagedRecoveryMessage } from './rehearsalUtils';

function humanizeSettingKey(key) {
  if (!key) return '';
  return String(key)
    .replace(/_id(s)?$/, '')
    .split('_')
    .filter(Boolean)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');
}

function formatStagedDisplayName(action) {
  const raw = String(action?.display_name || '').trim();
  if (action?.action_type === 'create_channel') {
    return raw.replace(/^#+/, '');
  }
  if (action?.action_type === 'create_role') {
    return raw.replace(/^@+/, '');
  }
  return raw;
}

function ActionTypeIcon({ actionType }) {
  if (actionType === 'create_category') {
    return <FolderIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />;
  }
  if (actionType === 'create_role') {
    return <TagIcon className="h-4 w-4 text-ochre-ink shrink-0" aria-hidden="true" />;
  }
  if (actionType === 'post_panel') {
    return <Squares2X2Icon className="h-4 w-4 text-sage-ink shrink-0" aria-hidden="true" />;
  }
  return <HashtagIcon className="h-4 w-4 text-sky-ink shrink-0" aria-hidden="true" />;
}

export default function StagedPlanTab({
  guildId,
  stagedActions = [],
  rehearsalMode = false,
  onRefresh,
  onSwitchTab,
}) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const [removingId, setRemovingId] = useState(null);
  const [clearConfirmOpen, setClearConfirmOpen] = useState(false);
  const [clearingAll, setClearingAll] = useState(false);
  const [reviewedItem, setReviewedItem] = useState(null);

  const orderedActions = useMemo(() => orderedStagedActions(stagedActions), [stagedActions]);

  const counts = useMemo(() => {
    const out = { categories: 0, roles: 0, channels: 0, panels: 0 };
    for (const action of orderedActions) {
      if (action.action_type === 'create_category') out.categories += 1;
      else if (action.action_type === 'create_role') out.roles += 1;
      else if (action.action_type === 'post_panel') out.panels += 1;
      else out.channels += 1;
    }
    return out;
  }, [orderedActions]);

  const handleRemoveOne = async (action) => {
    if (!action?.id || removingId) return;
    try {
      setRemovingId(action.id);
      setReviewedItem(null);
      await deleteRehearsalStaged(action.id, guildId);
      guildMeta.removeStagedAction?.(action.id);
      await guildMeta.refreshMetadata?.();
      await onRefresh?.();
      emitRehearsalUpdated();
      toast.success(
        `Removed ${formatStagedDisplayName(action) || 'staged item'} from the Rehearsal Plan.`
      );
    } catch (err) {
      toast.error(err?.message || 'Could not remove that staged item right now.');
    } finally {
      setRemovingId(null);
    }
  };

  const handleClearAll = async () => {
    try {
      setClearingAll(true);
      const res = await clearRehearsalStaged(guildId);
      setClearConfirmOpen(false);
      await guildMeta.refreshMetadata?.();
      await onRefresh?.();
      emitRehearsalUpdated();
      const deletedCount = Number(res?.deleted ?? orderedActions.length);
      toast.info(
        `Cleared ${formatNumber(deletedCount)} staged ${deletedCount === 1 ? 'item' : 'items'} from the Rehearsal Plan.`
      );
    } catch (err) {
      toast.error(err?.message || 'Could not clear staged items right now.');
    } finally {
      setClearingAll(false);
    }
  };

  return (
    <div className="space-y-5">
      {/* Summary Header Strip */}
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4 flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0">
            <h2 className="font-display text-base font-bold text-ink">
              Staged Setup Plan ({formatNumber(orderedActions.length)})
            </h2>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Go Live applies these items in the order shown. It sets channel permissions before
              posting starter panels.
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <Link
              to={guildPath(guildId, '/configuration')}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
            >
              <Cog6ToothIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Setup &amp; Settings</span>
            </Link>
            {orderedActions.length > 0 && (
              <button
                type="button"
                onClick={() => setClearConfirmOpen(true)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg hover:opacity-90 text-clay-ink border border-clay-border"
              >
                <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Clear All</span>
              </button>
            )}
            <button
              type="button"
              onClick={() => onSwitchTab?.('go-live')}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
            >
              <RocketLaunchIcon className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Review &amp; Go Live</span>
            </button>
          </div>
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25 text-xs">
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Categories
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {formatNumber(counts.categories)}
            </span>
          </div>
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Roles
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {formatNumber(counts.roles)}
            </span>
          </div>
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Channels
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {formatNumber(counts.channels)}
            </span>
          </div>
          <div className="px-4 py-3">
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] text-ink-muted block">
              Starter Panels
            </span>
            <span className="font-mono text-lg font-bold text-ink tabular-nums">
              {formatNumber(counts.panels)}
            </span>
          </div>
        </div>
      </div>

      {/* Staged Items Ledger */}
      {orderedActions.length === 0 ? (
        <div className="wlm-ledger rounded-xl bg-card p-8 text-center space-y-3">
          <h3 className="font-display text-base font-bold text-ink">No staged items yet</h3>
          <p className="text-sm text-ink-secondary max-w-xl mx-auto leading-relaxed">
            {rehearsalMode
              ? 'Open Setup & Settings and choose "Let the bot set up..." inside any channel, category, or role picker. Everything you plan stages here with zero Discord mutations until you confirm Go Live.'
              : 'Turn on Rehearsal Mode above, then use Setup & Settings pickers to stage new channels, roles, and panels safely before creating them in Discord.'}
          </p>
          <div className="flex flex-wrap items-center justify-center gap-2 pt-2">
            <Link
              to={guildPath(guildId, '/configuration')}
              className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
            >
              <Cog6ToothIcon className="h-4 w-4" aria-hidden="true" />
              <span>Open Setup &amp; Settings</span>
            </Link>
            <button
              type="button"
              onClick={() => onSwitchTab?.('simulator')}
              className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
            >
              <span>Run Sweep Simulator</span>
            </button>
          </div>
        </div>
      ) : (
        <section
          aria-label="Staged setup actions"
          className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
        >
          {orderedActions.map((action, index) => {
            const meta = getActionTypeMeta(action.action_type);
            const perms = Array.isArray(action.permission_summary)
              ? action.permission_summary.filter(Boolean)
              : [];
            const isRemoving = removingId === action.id;
            const displayName = formatStagedDisplayName(action);
            const recovery = stagedRecoveryMessage(action);
            return (
              <div
                key={action.id}
                className="px-5 py-4 flex flex-col sm:flex-row sm:items-start justify-between gap-4 hover:bg-hover/35 transition-colors"
              >
                <div className="flex items-start gap-3 min-w-0 flex-1">
                  <span className="font-mono text-xs font-bold text-ink-muted tabular-nums pt-0.5 shrink-0">
                    {String(index + 1).padStart(2, '0')}
                  </span>
                  <div className="min-w-0 flex-1 space-y-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <ActionTypeIcon actionType={action.action_type} />
                      {action.action_type === 'create_role' && Number(action.color) > 0 && (
                        <span
                          aria-hidden="true"
                          className="h-3 w-3 rounded-full border border-line shrink-0"
                          style={{ backgroundColor: roleColorHex(action.color) }}
                        />
                      )}
                      <span className="font-display text-sm font-bold text-ink truncate">
                        {displayName}
                      </span>
                      <span
                        className={`inline-flex items-center px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${meta.badgeClass}`}
                      >
                        {meta.label}
                      </span>
                      {action.setting_key && (
                        <span className="inline-flex items-center px-2 py-0.5 rounded-md text-[11px] font-medium bg-inset text-ink-secondary border border-line">
                          Binds to {humanizeSettingKey(action.setting_key)}
                        </span>
                      )}
                      {action.created_at && (
                        <span className="text-[11px] text-ink-muted">
                          Staged <TimeDisplay value={action.created_at} />
                        </span>
                      )}
                    </div>

                    {recovery && (
                      <p className="text-xs font-medium text-ochre-ink">{recovery}</p>
                    )}
                    {action.preview_summary && (
                      <p className="text-xs text-ink-secondary leading-relaxed">
                        {action.preview_summary}
                      </p>
                    )}

                    {perms.length > 0 && (
                      <div className="flex flex-wrap gap-1.5 pt-0.5">
                        {perms.map((chip) => (
                          <span
                            key={chip}
                            className="inline-flex items-center px-2 py-0.5 rounded-md text-[11px] bg-inset text-ink-secondary border border-line"
                          >
                            {chip}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                </div>

                <div className="flex items-center gap-2 shrink-0 sm:pt-0.5">
                  <button
                    type="button"
                    disabled={isRemoving}
                    onClick={() => ['applying', 'needs_review'].includes(action.status)
                      ? setReviewedItem(action)
                      : handleRemoveOne(action)}
                    aria-label={`Remove staged ${displayName}`}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-clay-bg text-ink-secondary hover:text-clay-ink border border-line hover:border-clay-border disabled:opacity-50"
                  >
                    <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>{isRemoving ? 'Removing...' : 'Remove'}</span>
                  </button>
                </div>
              </div>
            );
          })}
        </section>
      )}

      <ConfirmDialog
        open={Boolean(reviewedItem)}
        variant="warning"
        title="Have you checked Discord?"
        description="This action may already have completed. Verify the channel, role or message in Discord before removing the step."
        confirmLabel="I checked Discord · Remove step"
        onConfirm={() => handleRemoveOne(reviewedItem)}
        onCancel={() => setReviewedItem(null)}
      />
      <ConfirmDialog
        open={clearConfirmOpen}
        variant="danger"
        title="Clear all staged rehearsal items?"
        description="This removes queued and failed steps. Verify uncertain deliveries in Discord and remove those entries individually."
        confirmLabel="Clear Staged Plan"
        busy={clearingAll}
        onConfirm={handleClearAll}
        onCancel={() => setClearConfirmOpen(false)}
      />
    </div>
  );
}
