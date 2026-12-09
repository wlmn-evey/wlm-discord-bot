import React, { useMemo, useState } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  InformationCircleIcon,
} from '@heroicons/react/24/outline';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import InlineProvisionModal from './InlineProvisionModal';
import ResourceCombobox from './ResourceCombobox';
import {
  evaluateChannelStatus,
  getChannelPrefix,
  normalizeDiscordChannelName,
  readSafeGuildMetadata,
  resolveChannelPreset,
} from './slotPresets';

function filterChannelsByKind(channels, kind) {
  switch (kind) {
    case 'text_only':
      return channels.filter((c) => c.kind === 'text');
    case 'forum':
      return channels.filter((c) => c.kind === 'forum');
    case 'text_or_forum':
      return channels.filter((c) => c.kind === 'text' || c.kind === 'news' || c.kind === 'forum');
    case 'voice':
      return channels.filter((c) => c.kind === 'voice' || c.kind === 'stage');
    case 'all':
      return channels.filter((c) => c.kind !== 'category');
    case 'text':
    default:
      return channels.filter((c) => c.kind === 'text' || c.kind === 'news');
  }
}

function allowedCreateKindsFor(kind) {
  switch (kind) {
    case 'forum':
      return ['forum'];
    case 'text_or_forum':
      return ['forum', 'text'];
    case 'text_only':
      return ['text'];
    case 'text':
    default:
      return ['text'];
  }
}

/**
 * Unified searchable, category-grouped Discord channel picker with live bot
 * permission diagnostics, smart suggestion highlight, and inline bot creation.
 */
export default function ChannelPicker({
  id,
  label,
  ariaLabel,
  helperText,
  value,
  onChange,
  multiple = false,
  kind = 'text',
  requiredPermissions = ['view', 'send'],
  emptyLabel = 'Not assigned (disabled)',
  placeholder,
  disabled = false,
  allowClear = true,
  allowCreate = true,
  forceLive = false,
  preset = 'custom',
  bindToSetting = false,
  provisionContext = null,
  suggestedId = null,
  suggestedReason = '',
  compact = false,
  onFocusField,
  onCreated,
  className = '',
}) {
  const rawMeta = useGuildMetadata();
  const meta = useMemo(() => readSafeGuildMetadata(rawMeta), [rawMeta]);
  const isRehearsal = Boolean(rawMeta?.rehearsalMode && !forceLive);

  const [createOpen, setCreateOpen] = useState(false);
  const [createSeedName, setCreateSeedName] = useState('');

  const resolvedPreset = useMemo(() => resolveChannelPreset(preset), [preset]);
  const allowedKinds = useMemo(() => allowedCreateKindsFor(kind), [kind]);

  const eligibleChannels = useMemo(
    () => filterChannelsByKind(meta.channels, kind),
    [meta.channels, kind]
  );

  const channelMap = useMemo(
    () => new Map(meta.channels.map((c) => [String(c.id), c])),
    [meta.channels]
  );

  const options = useMemo(() => {
    const list = eligibleChannels.map((ch) => {
      const status = evaluateChannelStatus(ch, requiredPermissions);
      const prefix = getChannelPrefix(ch.kind);
      const groupName =
        kind === 'text_or_forum'
          ? ch.kind === 'forum'
            ? 'Forum Channels'
            : ch.parent_name || 'Text Channels'
          : ch.parent_name || 'Uncategorized';

      return {
        value: ch.id,
        label: `${prefix}${ch.name}`,
        group: groupName,
        searchText: `${ch.name} ${ch.parent_name || ''} ${ch.kind || ''} ${ch.id}`,
        channel: ch,
        status,
        prefix,
      };
    });

    // Preserve a currently saved channel that is missing or temporarily unavailable
    if (!multiple && value) {
      const valStr = String(value);
      if (!list.some((o) => o.value === valStr)) {
        const anyMatch = channelMap.get(valStr);
        if (anyMatch) {
          list.unshift({
            value: valStr,
            label: `${getChannelPrefix(anyMatch.kind)}${anyMatch.name}`,
            group: 'Current selection',
            searchText: `${anyMatch.name} ${valStr}`,
            channel: anyMatch,
            status: evaluateChannelStatus(anyMatch, requiredPermissions),
            prefix: getChannelPrefix(anyMatch.kind),
          });
        } else {
          list.unshift({
            value: valStr,
            label: meta.botConnected
              ? `Missing channel (${valStr})`
              : `Saved channel (${valStr})`,
            group: 'Current selection',
            searchText: valStr,
            channel: null,
            status: {
              status: meta.botConnected ? 'missing' : 'offline',
              label: meta.botConnected ? 'Channel not found in server' : 'Bot offline',
              tone: meta.botConnected ? 'danger' : 'warning',
            },
            prefix: '#',
          });
        }
      }
    }

    return list;
  }, [eligibleChannels, requiredPermissions, kind, multiple, value, channelMap, meta.botConnected]);

  const suggestedOption = useMemo(() => {
    if (!suggestedId) return null;
    return options.find((o) => o.value === String(suggestedId)) || null;
  }, [suggestedId, options]);

  const selectedChips = useMemo(() => {
    if (!multiple || !Array.isArray(value)) return [];
    return value.map((rawId) => {
      const idStr = String(rawId);
      const ch = channelMap.get(idStr);
      if (!ch) {
        return {
          value: idStr,
          label: meta.botConnected ? `Missing (${idStr})` : `#${idStr}`,
          tone: meta.botConnected ? 'danger' : 'default',
        };
      }
      const st = evaluateChannelStatus(ch, requiredPermissions);
      if (ch.is_staged) {
        return {
          value: idStr,
          label: `${getChannelPrefix(ch.kind)}${ch.name}`,
          badge: 'Staged',
          tone: 'warning',
        };
      }
      return {
        value: idStr,
        label: `${getChannelPrefix(ch.kind)}${ch.name}`,
        badge: st.status !== 'ok' ? st.label : null,
        tone: st.tone === 'danger' ? 'danger' : st.tone === 'warning' ? 'warning' : 'default',
      };
    });
  }, [multiple, value, channelMap, meta.botConnected, requiredPermissions]);

  const singleStatus = useMemo(() => {
    if (multiple || !value) return null;
    const ch = channelMap.get(String(value));
    if (ch?.is_staged) {
      return { status: 'staged', label: 'Staged for Go Live', tone: 'warning' };
    }
    if (!meta.botConnected) {
      return { status: 'offline', label: 'Bot offline', tone: 'warning' };
    }
    return evaluateChannelStatus(ch, requiredPermissions);
  }, [multiple, value, meta.botConnected, channelMap, requiredPermissions]);

  const headerStatus = useMemo(() => {
    if (!singleStatus) return null;
    if (singleStatus.status === 'staged') {
      return (
        <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
          Staged for Go Live
        </span>
      );
    }
    if (singleStatus.status === 'ok') {
      return (
        <span className="inline-flex items-center gap-1 text-xs font-medium text-sage-ink">
          <CheckCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          Bot ready
        </span>
      );
    }
    if (singleStatus.tone === 'danger') {
      return (
        <span className="inline-flex items-center gap-1 text-xs font-medium text-clay-ink">
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          {singleStatus.label}
        </span>
      );
    }
    return (
      <span className="inline-flex items-center gap-1 text-xs font-medium text-ochre-ink">
        <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
        {singleStatus.label}
      </span>
    );
  }, [singleStatus]);

  const canBotCreateChannels =
    meta.botConnected &&
    (meta.botPermissions === null || meta.botPermissions.manage_channels !== false);

  const createDisabledReason = !meta.botConnected
    ? 'Bot is offline. Reconnect Discord to create channels.'
    : meta.botPermissions?.manage_channels === false
      ? 'Needs Manage Channels permission in Discord.'
      : '';

  const createAction = useMemo(() => {
    if (!allowCreate || disabled) return null;
    const defaultCreateName = resolvedPreset.name || 'new-channel';
    const targetKind = allowedKinds[0] || 'text';
    const labelPrefix = targetKind === 'forum' ? '💬' : '#';
    if (isRehearsal) {
      return {
        label: `+ Stage ${labelPrefix}${defaultCreateName} in Rehearsal Plan`,
        queryLabel: (typed) => {
          const clean = normalizeDiscordChannelName(typed, targetKind) || typed;
          return `+ Stage ${labelPrefix}${clean} in Rehearsal Plan`;
        },
        disabled: false,
        disabledReason: '',
        note:
          meta.botPermissions?.manage_channels === false
            ? 'Will need Manage Channels when you Go Live.'
            : '',
        tone: 'rehearsal',
        onTrigger: (typed) => {
          setCreateSeedName(typed || '');
          setCreateOpen(true);
        },
      };
    }
    return {
      label: `Let the bot set up ${labelPrefix}${defaultCreateName}`,
      queryLabel: (typed) => {
        const clean = normalizeDiscordChannelName(typed, targetKind) || typed;
        return `Let the bot create "${labelPrefix}${clean}"`;
      },
      disabled: !canBotCreateChannels,
      disabledReason: createDisabledReason,
      onTrigger: (typed) => {
        setCreateSeedName(typed || '');
        setCreateOpen(true);
      },
    };
  }, [
    allowCreate,
    disabled,
    resolvedPreset.name,
    allowedKinds,
    isRehearsal,
    meta.botPermissions?.manage_channels,
    canBotCreateChannels,
    createDisabledReason,
  ]);

  const handleProvisioned = (channel, res) => {
    if (!channel?.id) return;
    const newId = String(channel.id);
    if (multiple) {
      const current = Array.isArray(value) ? value.map(String) : [];
      if (!current.includes(newId)) {
        onChange([...current, newId]);
      }
    } else {
      onChange(newId);
    }
    onCreated?.(channel, res);
  };

  const noResultsLabel =
    kind === 'forum' && eligibleChannels.length === 0
      ? 'No Forum channels exist in this server yet.'
      : 'No matching channels found.';

  const defaultPlaceholder =
    placeholder ||
    (kind === 'forum' && eligibleChannels.length === 0
      ? 'No Forum channels yet (let the bot create one)'
      : emptyLabel);

  return (
    <>
      <ResourceCombobox
        id={id}
        label={label}
        ariaLabel={ariaLabel}
        helperText={helperText}
        headerStatus={headerStatus}
        value={value}
        onChange={onChange}
        multiple={multiple}
        options={options}
        selectedChips={selectedChips}
        emptyLabel={emptyLabel}
        placeholder={defaultPlaceholder}
        searchPlaceholder={
          kind === 'forum' ? 'Search Forum channels...' : 'Search channels or categories...'
        }
        noResultsLabel={noResultsLabel}
        allowClear={allowClear}
        disabled={disabled}
        compact={compact}
        suggestedOption={suggestedOption}
        suggestedReason={suggestedReason}
        createAction={createAction}
        onFocusField={onFocusField}
        className={className}
        renderValue={(opt, rawVal) => {
          if (!opt && !rawVal) {
            return <span className="text-ink-muted">{defaultPlaceholder}</span>;
          }
          if (!opt) {
            return <span className="text-ink-secondary">Channel {String(rawVal)}</span>;
          }
          return (
            <span className="inline-flex items-center gap-1.5 min-w-0">
              <span className="font-medium text-ink truncate">{opt.label}</span>
              {opt.channel?.is_staged && (
                <span className="shrink-0 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                  Staged
                </span>
              )}
              {opt.channel?.parent_name && (
                <span className="text-[11px] text-ink-muted truncate hidden sm:inline">
                  ({opt.channel.parent_name})
                </span>
              )}
            </span>
          );
        }}
        renderOption={(opt) => (
          <div className="flex items-center justify-between gap-2 min-w-0">
            <span className="truncate">{opt.label}</span>
            {opt.channel?.is_staged ? (
              <span className="shrink-0 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                Staged
              </span>
            ) : (
              opt.status &&
              opt.status.status !== 'ok' && (
                <span
                  className={`shrink-0 px-1.5 py-0.5 rounded font-mono text-[10px] border ${
                    opt.status.tone === 'danger'
                      ? 'bg-clay-bg text-clay-ink border-clay-border'
                      : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                  }`}
                >
                  {opt.status.label}
                </span>
              )
            )}
          </div>
        )}
      />

      {!meta.botConnected && (
        <p className="flex items-center gap-1.5 text-xs text-ochre-ink mt-1">
          <InformationCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          Live channel list will appear once the bot finishes connecting to Discord.
        </p>
      )}

      <InlineProvisionModal
        open={createOpen}
        resourceType="channel"
        preset={preset}
        initialName={createSeedName}
        allowedKinds={allowedKinds}
        bindToSetting={bindToSetting}
        provisionContext={provisionContext}
        forceLive={forceLive}
        onClose={() => setCreateOpen(false)}
        onCreated={handleProvisioned}
      />
    </>
  );
}
