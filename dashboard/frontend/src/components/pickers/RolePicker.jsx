import React, { useMemo, useState } from 'react';
import {
  ExclamationTriangleIcon,
  InformationCircleIcon,
} from '@heroicons/react/24/outline';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { formatNumber, roleColorHex } from '../../utils/format';
import InlineProvisionModal from './InlineProvisionModal';
import ResourceCombobox from './ResourceCombobox';
import {
  isEveryoneRole,
  isRoleManageableByBot,
  readSafeGuildMetadata,
  resolveRolePreset,
} from './slotPresets';

function isLowerSnowflakeId(aId, bId) {
  try {
    return BigInt(aId) < BigInt(bId);
  } catch {
    return false;
  }
}

function filterRolesByMode(roles, { filterMode, guildId, selectedValues }) {
  const selectedSet = new Set(selectedValues.map(String));
  return roles.filter((r) => {
    if (isEveryoneRole(r, guildId)) return false;
    if (selectedSet.has(String(r.id))) return true;
    if (filterMode === 'all') return true;
    if (r.managed) return false;
    if (filterMode === 'cosmetic') {
      return typeof r.cosmetic_eligible === 'boolean' ? r.cosmetic_eligible : !r.managed;
    }
    return true;
  });
}

/**
 * Unified searchable single- and multi-select Discord role picker with role
 * color dots, member counts, bot hierarchy ceiling warnings, @everyone/managed
 * filtering, and inline bot creation.
 */
export default function RolePicker({
  id,
  label,
  ariaLabel,
  helperText,
  value,
  onChange,
  multiple = false,
  filterMode = 'default', // 'default' | 'cosmetic' | 'staff' | 'all'
  mustBeManageable = false,
  showColorShadowWarning = false,
  extraOptions = [],
  emptyLabel = 'Not assigned',
  placeholder,
  disabled = false,
  allowClear = true,
  allowCreate = true,
  forceLive = false,
  preset = 'custom',
  bindToSetting = false,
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

  const resolvedPreset = useMemo(() => resolveRolePreset(preset), [preset]);

  const selectedValues = useMemo(() => {
    if (multiple) {
      return Array.isArray(value) ? value.map(String) : [];
    }
    return value ? [String(value)] : [];
  }, [multiple, value]);

  const roleMap = useMemo(
    () => new Map(meta.roles.map((r) => [String(r.id), r])),
    [meta.roles]
  );

  const extraOptionMap = useMemo(
    () => new Map(extraOptions.map((o) => [String(o.value), o])),
    [extraOptions]
  );

  const filteredRoles = useMemo(
    () =>
      filterRolesByMode(meta.roles, {
        filterMode,
        guildId: meta.guildId,
        selectedValues,
      }),
    [meta.roles, filterMode, meta.guildId, selectedValues]
  );

  const options = useMemo(() => {
    const list = [];

    for (const extra of extraOptions) {
      list.push({
        value: String(extra.value),
        label: extra.label,
        group: extra.group || 'Presets',
        searchText: `${extra.label} ${extra.value}`,
        isExtra: true,
        role: null,
      });
    }

    for (const role of filteredRoles) {
      const manageable = isRoleManageableByBot(role, meta.botTopPosition);
      const isIneligibleCosmetic =
        filterMode === 'cosmetic' &&
        (role.managed || role.cosmetic_eligible === false);
      list.push({
        value: role.id,
        label: `@${role.name}`,
        group: extraOptions.length > 0 ? 'Server Roles' : '',
        searchText: `${role.name} ${role.id}`,
        role,
        colorHex: roleColorHex(role.color),
        manageable,
        isIneligibleCosmetic,
      });
    }

    // Preserve a currently saved role that is missing in Discord
    if (!multiple && value && !extraOptionMap.has(String(value))) {
      const valStr = String(value);
      if (!list.some((o) => o.value === valStr)) {
        list.unshift({
          value: valStr,
          label: meta.botConnected ? `Missing role (${valStr})` : `Saved role (${valStr})`,
          group: 'Current selection',
          searchText: valStr,
          role: null,
          isMissing: true,
        });
      }
    }

    return list;
  }, [
    extraOptions,
    filteredRoles,
    meta.botTopPosition,
    meta.botConnected,
    filterMode,
    multiple,
    value,
    extraOptionMap,
  ]);

  const suggestedOption = useMemo(() => {
    if (!suggestedId) return null;
    return options.find((o) => o.value === String(suggestedId)) || null;
  }, [suggestedId, options]);

  const selectedChips = useMemo(() => {
    if (!multiple) return [];
    return selectedValues.map((idStr) => {
      const role = roleMap.get(idStr);
      if (!role) {
        return {
          value: idStr,
          label: meta.botConnected ? `Missing role (${idStr})` : `Role ${idStr}`,
          tone: meta.botConnected ? 'danger' : 'default',
        };
      }
      const manageable = isRoleManageableByBot(role, meta.botTopPosition);
      const warnHierarchy = mustBeManageable && !manageable && !role.is_staged;
      return {
        value: idStr,
        label: `@${role.name}`,
        dotColor: roleColorHex(role.color),
        badge: role.is_staged ? 'Staged' : warnHierarchy ? 'Above bot role' : null,
        tone: role.is_staged || warnHierarchy ? 'warning' : 'default',
      };
    });
  }, [multiple, selectedValues, roleMap, meta.botConnected, meta.botTopPosition, mustBeManageable]);

  const unmanageableSelected = useMemo(() => {
    if (!mustBeManageable || !meta.botConnected) return [];
    return selectedValues
      .filter((idStr) => !extraOptionMap.has(idStr))
      .map((idStr) => roleMap.get(idStr))
      .filter((role) => role && !role.is_staged && !isRoleManageableByBot(role, meta.botTopPosition));
  }, [mustBeManageable, meta.botConnected, selectedValues, extraOptionMap, roleMap, meta.botTopPosition]);

  const colorShadowInfo = useMemo(() => {
    if (!showColorShadowWarning || multiple || !value || extraOptionMap.has(String(value))) {
      return null;
    }
    const role = roleMap.get(String(value));
    if (!role || role.is_staged || !meta.botConnected) return null;
    if (!role.color || role.color === 0) {
      return {
        kind: 'no_color',
        message: `@${role.name} has no role color set in Discord, so it will not change username color.`,
      };
    }
    const higherColored = filteredRoles.filter(
      (r) =>
        !r.is_staged &&
        r.id !== role.id &&
        r.color !== 0 &&
        (r.position > role.position ||
          (r.position === role.position && isLowerSnowflakeId(r.id, role.id)))
    );
    if (higherColored.length > 0) {
      return {
        kind: 'shadowed',
        message: `@${role.name} sits below ${higherColored.length} higher colored cosmetic ${
          higherColored.length === 1 ? 'role' : 'roles'
        } (e.g. @${higherColored[0].name}). Move it higher below the bot role if you want its color to override theirs.`,
      };
    }
    return null;
  }, [showColorShadowWarning, multiple, value, extraOptionMap, roleMap, meta.botConnected, filteredRoles]);

  const singleStagedRole = useMemo(() => {
    if (multiple || !value) return null;
    const role = roleMap.get(String(value));
    return role?.is_staged ? role : null;
  }, [multiple, value, roleMap]);

  const headerStatus = useMemo(() => {
    if (unmanageableSelected.length > 0) {
      return (
        <span className="inline-flex items-center gap-1 text-xs font-medium text-ochre-ink">
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          Above bot role
        </span>
      );
    }
    if (singleStagedRole) {
      return (
        <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
          Staged for Go Live
        </span>
      );
    }
    return null;
  }, [unmanageableSelected, singleStagedRole]);

  const canBotCreateRoles =
    meta.botConnected &&
    (meta.botPermissions === null || meta.botPermissions.manage_roles !== false);

  const createDisabledReason = !meta.botConnected
    ? 'Bot is offline. Reconnect Discord to create roles.'
    : meta.botPermissions?.manage_roles === false
      ? 'Needs Manage Roles permission in Discord.'
      : '';

  const createAction = useMemo(() => {
    if (!allowCreate || disabled) return null;
    const defaultCreateName = resolvedPreset.name || 'New Role';
    if (isRehearsal) {
      return {
        label: `+ Stage @${defaultCreateName} in Rehearsal Plan`,
        queryLabel: (typed) => `+ Stage @${typed.replace(/^@+/, '')} in Rehearsal Plan`,
        disabled: false,
        disabledReason: '',
        note:
          meta.botPermissions?.manage_roles === false
            ? 'Will need Manage Roles when you Go Live.'
            : '',
        tone: 'rehearsal',
        onTrigger: (typed) => {
          setCreateSeedName((typed || '').replace(/^@+/, ''));
          setCreateOpen(true);
        },
      };
    }
    return {
      label: `Let the bot create & set up @${defaultCreateName}`,
      queryLabel: (typed) => `Let the bot create "@${typed.replace(/^@+/, '')}"`,
      disabled: !canBotCreateRoles,
      disabledReason: createDisabledReason,
      onTrigger: (typed) => {
        setCreateSeedName((typed || '').replace(/^@+/, ''));
        setCreateOpen(true);
      },
    };
  }, [
    allowCreate,
    disabled,
    resolvedPreset.name,
    isRehearsal,
    meta.botPermissions?.manage_roles,
    canBotCreateRoles,
    createDisabledReason,
  ]);

  const handleProvisioned = (role, res) => {
    if (!role?.id) return;
    const newId = String(role.id);
    if (multiple) {
      const current = Array.isArray(value) ? value.map(String) : [];
      if (!current.includes(newId)) {
        onChange([...current, newId]);
      }
    } else {
      onChange(newId);
    }
    onCreated?.(role, res);
  };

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
        placeholder={placeholder || emptyLabel}
        searchPlaceholder="Search roles..."
        noResultsLabel="No matching roles found."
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
            return <span className="text-ink-secondary">Role {String(rawVal)}</span>;
          }
          return (
            <span className="inline-flex items-center gap-2 min-w-0">
              {opt.colorHex && (
                <span
                  aria-hidden="true"
                  className="h-2.5 w-2.5 rounded-full shrink-0"
                  style={{ backgroundColor: opt.colorHex }}
                />
              )}
              <span className="font-medium text-ink truncate">{opt.label}</span>
              {opt.role?.is_staged && (
                <span className="shrink-0 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                  Staged
                </span>
              )}
            </span>
          );
        }}
        renderOption={(opt) => (
          <div className="flex items-center justify-between gap-2 min-w-0">
            <span className="inline-flex items-center gap-2 min-w-0">
              {opt.colorHex && (
                <span
                  aria-hidden="true"
                  className="h-2.5 w-2.5 rounded-full shrink-0"
                  style={{ backgroundColor: opt.colorHex }}
                />
              )}
              <span className="truncate">{opt.label}</span>
            </span>
            <span className="inline-flex items-center gap-1.5 shrink-0">
              {opt.role?.is_staged && (
                <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                  Staged
                </span>
              )}
              {opt.role && typeof opt.role.member_count === 'number' && opt.role.member_count > 0 && (
                <span className="font-mono text-[10px] text-ink-muted tabular-nums">
                  {formatNumber(opt.role.member_count)}
                </span>
              )}
              {mustBeManageable && opt.role && !opt.role.is_staged && !opt.manageable && (
                <span
                  title="This role sits at or above the bot's highest role in Discord."
                  className="px-1.5 py-0.5 rounded font-mono text-[10px] bg-ochre-bg text-ochre-ink border border-ochre-border"
                >
                  Above bot role
                </span>
              )}
              {opt.isIneligibleCosmetic && (
                <span className="px-1.5 py-0.5 rounded font-mono text-[10px] bg-clay-bg text-clay-ink border border-clay-border">
                  Not assignable
                </span>
              )}
            </span>
          </div>
        )}
      />

      {unmanageableSelected.length > 0 && (
        <p
          role="alert"
          className="flex items-start gap-1.5 text-xs text-ochre-ink mt-1 leading-relaxed"
        >
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <span>
            {unmanageableSelected.map((r) => `@${r.name}`).join(', ')}{' '}
            {unmanageableSelected.length === 1 ? 'sits' : 'sit'} at or above the bot&apos;s highest
            role in Discord. Drag the bot role above{' '}
            {unmanageableSelected.length === 1 ? 'it' : 'them'} in Discord Server Settings &gt;
            Roles so the bot can assign {unmanageableSelected.length === 1 ? 'this role' : 'these roles'}.
          </span>
        </p>
      )}

      {colorShadowInfo && (
        <p className="text-xs text-ochre-ink mt-1 leading-relaxed">{colorShadowInfo.message}</p>
      )}

      {!meta.botConnected && (
        <p className="flex items-center gap-1.5 text-xs text-ochre-ink mt-1">
          <InformationCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          Live role list will appear once the bot finishes connecting to Discord.
        </p>
      )}

      <InlineProvisionModal
        open={createOpen}
        resourceType="role"
        preset={preset}
        initialName={createSeedName}
        bindToSetting={bindToSetting}
        forceLive={forceLive}
        onClose={() => setCreateOpen(false)}
        onCreated={handleProvisioned}
      />
    </>
  );
}
