import React, { useMemo, useState } from 'react';
import { InformationCircleIcon } from '@heroicons/react/24/outline';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import InlineProvisionModal from './InlineProvisionModal';
import ResourceCombobox from './ResourceCombobox';
import { readSafeGuildMetadata } from './slotPresets';

/**
 * Unified searchable single- and multi-select Discord category picker with
 * channel counts and inline bot creation.
 */
export default function CategoryPicker({
  id,
  label,
  ariaLabel,
  helperText,
  value,
  onChange,
  multiple = false,
  emptyLabel = 'No category selected',
  placeholder,
  disabled = false,
  allowClear = true,
  allowCreate = true,
  forceLive = false,
  preset = 'category',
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

  const channelCountByCat = useMemo(() => {
    const counts = new Map();
    for (const ch of meta.channels) {
      if (ch.parent_id && ch.kind !== 'category') {
        const key = String(ch.parent_id);
        counts.set(key, (counts.get(key) || 0) + 1);
      }
    }
    return counts;
  }, [meta.channels]);

  const catMap = useMemo(
    () => new Map(meta.categories.map((c) => [String(c.id), c])),
    [meta.categories]
  );

  const options = useMemo(() => {
    const list = meta.categories.map((cat) => ({
      value: cat.id,
      label: cat.name,
      searchText: `${cat.name} ${cat.id}`,
      category: cat,
      childCount: channelCountByCat.get(cat.id) || 0,
    }));

    if (!multiple && value && !list.some((o) => o.value === String(value))) {
      const valStr = String(value);
      list.unshift({
        value: valStr,
        label: meta.botConnected ? `Missing category (${valStr})` : `Saved category (${valStr})`,
        searchText: valStr,
        category: null,
        childCount: 0,
      });
    }

    return list;
  }, [meta.categories, channelCountByCat, multiple, value, meta.botConnected]);

  const suggestedOption = useMemo(() => {
    if (!suggestedId) return null;
    return options.find((o) => o.value === String(suggestedId)) || null;
  }, [suggestedId, options]);

  const selectedChips = useMemo(() => {
    if (!multiple || !Array.isArray(value)) return [];
    return value.map((rawId) => {
      const idStr = String(rawId);
      const cat = catMap.get(idStr);
      if (cat?.is_staged) {
        return {
          value: idStr,
          label: cat.name,
          badge: 'Staged',
          tone: 'warning',
        };
      }
      return {
        value: idStr,
        label: cat ? cat.name : meta.botConnected ? `Missing (${idStr})` : `Category ${idStr}`,
        tone: !cat && meta.botConnected ? 'danger' : 'default',
      };
    });
  }, [multiple, value, catMap, meta.botConnected]);

  const canBotCreateCategories =
    meta.botConnected &&
    (meta.botPermissions === null || meta.botPermissions.manage_channels !== false);

  const createDisabledReason = !meta.botConnected
    ? 'Bot is offline. Reconnect Discord to create categories.'
    : meta.botPermissions?.manage_channels === false
      ? 'Needs Manage Channels permission in Discord.'
      : '';

  const createAction = useMemo(() => {
    if (!allowCreate || disabled) return null;
    if (isRehearsal) {
      return {
        label: '+ Stage category in Rehearsal Plan',
        queryLabel: (typed) => `+ Stage "${typed}" in Rehearsal Plan`,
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
      label: 'Let the bot create a category',
      queryLabel: (typed) => `Let the bot create category "${typed}"`,
      disabled: !canBotCreateCategories,
      disabledReason: createDisabledReason,
      onTrigger: (typed) => {
        setCreateSeedName(typed || '');
        setCreateOpen(true);
      },
    };
  }, [
    allowCreate,
    disabled,
    isRehearsal,
    meta.botPermissions?.manage_channels,
    canBotCreateCategories,
    createDisabledReason,
  ]);

  const handleProvisioned = (category, res) => {
    if (!category?.id) return;
    const newId = String(category.id);
    if (multiple) {
      const current = Array.isArray(value) ? value.map(String) : [];
      if (!current.includes(newId)) {
        onChange([...current, newId]);
      }
    } else {
      onChange(newId);
    }
    onCreated?.(category, res);
  };

  return (
    <>
      <ResourceCombobox
        id={id}
        label={label}
        ariaLabel={ariaLabel}
        helperText={helperText}
        value={value}
        onChange={onChange}
        multiple={multiple}
        options={options}
        selectedChips={selectedChips}
        emptyLabel={emptyLabel}
        placeholder={placeholder || emptyLabel}
        searchPlaceholder="Search categories..."
        noResultsLabel="No categories found."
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
            return <span className="text-ink-muted">{placeholder || emptyLabel}</span>;
          }
          if (!opt) {
            return <span className="text-ink-secondary">Category {String(rawVal)}</span>;
          }
          return (
            <span className="inline-flex items-center gap-1.5 min-w-0">
              <span className="font-medium text-ink truncate">{opt.label}</span>
              {opt.category?.is_staged && (
                <span className="shrink-0 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                  Staged
                </span>
              )}
            </span>
          );
        }}
        renderOption={(opt) => (
          <div className="flex items-center justify-between gap-2 min-w-0">
            <span className="truncate">{opt.label}</span>
            <span className="inline-flex items-center gap-1.5 shrink-0">
              {opt.category?.is_staged && (
                <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                  Staged
                </span>
              )}
              {opt.category && (
                <span className="font-mono text-[10px] text-ink-muted shrink-0 tabular-nums">
                  {opt.childCount} {opt.childCount === 1 ? 'ch' : 'chs'}
                </span>
              )}
            </span>
          </div>
        )}
      />

      {!meta.botConnected && (
        <p className="flex items-center gap-1.5 text-xs text-ochre-ink mt-1">
          <InformationCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          Live category list will appear once the bot finishes connecting to Discord.
        </p>
      )}

      <InlineProvisionModal
        open={createOpen}
        resourceType="category"
        preset={preset}
        initialName={createSeedName}
        forceLive={forceLive}
        onClose={() => setCreateOpen(false)}
        onCreated={handleProvisioned}
      />
    </>
  );
}
