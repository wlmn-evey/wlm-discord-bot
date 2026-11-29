import React, { useMemo } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  InformationCircleIcon,
} from '@heroicons/react/24/outline';
import { useGuildMetadata } from '../../context/GuildMetadataContext';

function ChannelPicker({
  id,
  label,
  helperText,
  value,
  onChange,
  emptyLabel = 'Not assigned (disabled)',
  onFocusField,
}) {
  const { textChannels, botConnected, channelPermissionStatus } = useGuildMetadata();

  const grouped = useMemo(() => {
    const groups = new Map();
    for (const ch of textChannels) {
      const cat = ch.parent_name || 'Uncategorized';
      if (!groups.has(cat)) groups.set(cat, []);
      groups.get(cat).push(ch);
    }
    return Array.from(groups.entries());
  }, [textChannels]);

  const status = channelPermissionStatus(value);
  const valueExistsInList = !value || textChannels.some((c) => c.id === value);

  return (
    <div className="space-y-1.5">
      <div className="flex items-center justify-between gap-2">
        <label htmlFor={id} className="block text-sm font-medium text-gray-200">
          {label}
        </label>
        {value && status === 'ok' && (
          <span className="inline-flex items-center gap-1 text-xs font-medium text-emerald-300">
            <CheckCircleIcon className="h-4 w-4" aria-hidden="true" />
            Bot can view &amp; post
          </span>
        )}
        {value && status === 'missing_send' && (
          <span className="inline-flex items-center gap-1 text-xs font-medium text-amber-300">
            <ExclamationTriangleIcon className="h-4 w-4" aria-hidden="true" />
            Needs Send Messages permission
          </span>
        )}
        {value && status === 'missing_view' && (
          <span className="inline-flex items-center gap-1 text-xs font-medium text-red-300">
            <ExclamationTriangleIcon className="h-4 w-4" aria-hidden="true" />
            Bot cannot view this channel
          </span>
        )}
        {value && status === 'missing' && (
          <span className="inline-flex items-center gap-1 text-xs font-medium text-red-300">
            <ExclamationTriangleIcon className="h-4 w-4" aria-hidden="true" />
            Channel not found in server
          </span>
        )}
      </div>

      <select
        id={id}
        value={value || ''}
        onFocus={onFocusField}
        onChange={(e) => onChange(e.target.value)}
        className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white focus:border-indigo-500"
      >
        <option value="">{emptyLabel}</option>
        {!valueExistsInList && value && (
          <option value={value}>Saved channel (unavailable right now)</option>
        )}
        {grouped.map(([category, list]) => (
          <optgroup key={category} label={category}>
            {list.map((ch) => {
              const suffix = !ch.bot_can_view
                ? ' (bot cannot view)'
                : !ch.bot_can_send
                  ? ' (bot cannot post)'
                  : '';
              return (
                <option key={ch.id} value={ch.id}>
                  #{ch.name}
                  {suffix}
                </option>
              );
            })}
          </optgroup>
        ))}
      </select>

      {!botConnected && (
        <p className="flex items-center gap-1.5 text-xs text-amber-300/90">
          <InformationCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          Live channel list will appear once the bot finishes connecting to Discord.
        </p>
      )}
      {helperText && <p className="text-xs text-gray-400 leading-relaxed">{helperText}</p>}
    </div>
  );
}

export default ChannelPicker;
