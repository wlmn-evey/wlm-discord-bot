import React, { useEffect, useId, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  ChevronDownIcon,
  ChevronRightIcon,
  ExclamationTriangleIcon,
  LockClosedIcon,
  MagnifyingGlassIcon,
  ShieldExclamationIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import ConfirmDialog from '../ConfirmDialog';
import StepUpConfirmModal from '../StepUpConfirmModal';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import {
  DISCORD_PERMS,
  ROLE_COLOR_PRESETS,
  ROLE_PERMISSION_GROUPS,
  STANDARD_MEMBER_PERMS_BITFIELD,
  parseBitfield,
  parseRoleColorHex,
  roleColorHex,
  wcagContrastLabel,
  wcagContrastRatio,
} from './permissionDefs';

const DRAWER_SPRING = { type: 'spring', stiffness: 420, damping: 38, mass: 0.85 };
const DISCORD_DARK_BG = '#313338';
const DISCORD_DARK_DEFAULT_INK = '#dbdee1';
const DISCORD_LIGHT_BG = '#f2f3f5';
const DISCORD_LIGHT_DEFAULT_INK = '#313338';

function countEnabledBits(bits, groupPerms) {
  let count = 0;
  for (const perm of groupPerms) {
    if ((bits & perm.bit) !== 0n) count += 1;
  }
  return count;
}

function buildPositionOptions(roles, botTopPosition, actorTopPosition, actorUnrestricted) {
  const ceilingCandidates = [];
  if (typeof botTopPosition === 'number') ceilingCandidates.push(botTopPosition);
  if (!actorUnrestricted && typeof actorTopPosition === 'number') {
    ceilingCandidates.push(actorTopPosition);
  }
  if (ceilingCandidates.length === 0) return [];
  const maxPos = Math.min(...ceilingCandidates) - 1;
  if (maxPos < 1) return [];

  const roleByPos = new Map();
  for (const r of roles) {
    if (!r.is_everyone && !roleByPos.has(r.position)) {
      roleByPos.set(r.position, r.name);
    }
  }

  const options = [];
  for (let pos = maxPos; pos >= 1; pos -= 1) {
    const neighbor = roleByPos.get(pos);
    options.push({
      value: pos,
      label: neighbor ? `Position #${pos} (near @${neighbor})` : `Position #${pos}`,
    });
  }
  return options;
}

export default function RoleEditorDrawer({
  open,
  mode = 'create',
  role = null,
  roles = [],
  grantablePermissions = '0',
  botTopPosition = null,
  actorTopPosition = null,
  actorUnrestricted = false,
  onClose,
  onSubmit,
}) {
  const drawerRef = useRef(null);
  const titleId = useId();
  const isEdit = mode === 'edit' && Boolean(role);
  const isEveryone = Boolean(isEdit && role?.is_everyone);

  const initialValues = useMemo(() => {
    if (isEdit && role) {
      return {
        name: role.name || '',
        color: Number(role.color || 0),
        colorInput: roleColorHex(role.color) || '',
        hoist: Boolean(role.hoist),
        mentionable: Boolean(role.mentionable),
        permissions: parseBitfield(role.permissions),
        position: '',
      };
    }
    return {
      name: '',
      color: 0,
      colorInput: '',
      hoist: false,
      mentionable: false,
      permissions: 0n,
      position: '',
    };
  }, [isEdit, role]);

  const [name, setName] = useState(initialValues.name);
  const [colorInt, setColorInt] = useState(initialValues.color);
  const [colorInput, setColorInput] = useState(initialValues.colorInput);
  const [hoist, setHoist] = useState(initialValues.hoist);
  const [mentionable, setMentionable] = useState(initialValues.mentionable);
  const [permissions, setPermissions] = useState(initialValues.permissions);
  const [position, setPosition] = useState(initialValues.position);
  const [permSearch, setPermSearch] = useState('');
  const [dangerousOnly, setDangerousOnly] = useState(false);
  const [expandedGroups, setExpandedGroups] = useState(() => new Set(['general', 'text']));
  const [saving, setSaving] = useState(false);
  const [formError, setFormError] = useState(null);
  const [confirmAdminOpen, setConfirmAdminOpen] = useState(false);
  const [confirmDiscardOpen, setConfirmDiscardOpen] = useState(false);

  useEffect(() => {
    if (!open) return;
    setName(initialValues.name);
    setColorInt(initialValues.color);
    setColorInput(initialValues.colorInput);
    setHoist(initialValues.hoist);
    setMentionable(initialValues.mentionable);
    setPermissions(initialValues.permissions);
    setPosition(initialValues.position);
    setPermSearch('');
    setDangerousOnly(false);
    setExpandedGroups(new Set(isEveryone ? ['general', 'text', 'voice'] : ['general', 'text']));
    setFormError(null);
    setConfirmAdminOpen(false);
    setConfirmDiscardOpen(false);
  }, [open, initialValues, isEveryone]);

  const grantableBits = useMemo(
    () => parseBitfield(grantablePermissions),
    [grantablePermissions]
  );

  const positionOptions = useMemo(
    () => buildPositionOptions(roles, botTopPosition, actorTopPosition, actorUnrestricted),
    [roles, botTopPosition, actorTopPosition, actorUnrestricted]
  );

  const isDirty = useMemo(() => {
    if (!open) return false;
    return (
      name !== initialValues.name ||
      colorInt !== initialValues.color ||
      colorInput !== initialValues.colorInput ||
      hoist !== initialValues.hoist ||
      mentionable !== initialValues.mentionable ||
      permissions !== initialValues.permissions ||
      position !== initialValues.position
    );
  }, [open, name, colorInt, colorInput, hoist, mentionable, permissions, position, initialValues]);

  const handleRequestClose = () => {
    if (saving) return;
    if (isDirty) {
      setConfirmDiscardOpen(true);
      return;
    }
    onClose?.();
  };

  useFocusTrap(drawerRef, open);
  useModalEscape(open, handleRequestClose, saving);

  const activeHex = colorInt ? roleColorHex(colorInt) : null;
  const darkPreviewHex = activeHex || DISCORD_DARK_DEFAULT_INK;
  const lightPreviewHex = activeHex || DISCORD_LIGHT_DEFAULT_INK;
  const darkRatio = wcagContrastRatio(darkPreviewHex, DISCORD_DARK_BG);
  const lightRatio = wcagContrastRatio(lightPreviewHex, DISCORD_LIGHT_BG);

  const handleColorHexChange = (raw) => {
    setColorInput(raw);
    const parsed = parseRoleColorHex(raw);
    if (parsed !== null) {
      setColorInt(parsed);
      setFormError(null);
    }
  };

  const handlePickColor = (hex) => {
    const parsed = parseRoleColorHex(hex);
    if (parsed !== null) {
      setColorInt(parsed);
      setColorInput(parsed === 0 ? '' : roleColorHex(parsed));
      setFormError(null);
    }
  };

  const handleClearColor = () => {
    setColorInt(0);
    setColorInput('');
    setFormError(null);
  };

  const isBitGrantable = (perm) => {
    if (isEveryone && perm.key === 'ADMINISTRATOR') return false;
    return (grantableBits & perm.bit) !== 0n;
  };

  const handleTogglePerm = (perm) => {
    if (!isBitGrantable(perm)) return;
    setPermissions((prev) => ((prev & perm.bit) !== 0n ? prev & ~perm.bit : prev | perm.bit));
  };

  const handleClearAllGrantable = () => {
    setPermissions((prev) => prev & ~grantableBits);
  };

  const handleApplyStandardMember = () => {
    const allowedPreset = STANDARD_MEMBER_PERMS_BITFIELD & grantableBits;
    setPermissions((prev) => (prev & ~grantableBits) | allowedPreset);
  };

  const toggleGroupExpanded = (groupId) => {
    setExpandedGroups((prev) => {
      const next = new Set(prev);
      if (next.has(groupId)) next.delete(groupId);
      else next.add(groupId);
      return next;
    });
  };

  const filteredGroups = useMemo(() => {
    const q = permSearch.trim().toLowerCase();
    return ROLE_PERMISSION_GROUPS.map((group) => {
      const matching = group.permissions.filter((perm) => {
        if (dangerousOnly && !perm.dangerous) return false;
        if (!q) return true;
        return (
          perm.label.toLowerCase().includes(q) ||
          perm.desc.toLowerCase().includes(q) ||
          perm.key.toLowerCase().includes(q) ||
          group.label.toLowerCase().includes(q)
        );
      });
      return { ...group, visiblePermissions: matching };
    }).filter((g) => g.visiblePermissions.length > 0);
  }, [permSearch, dangerousOnly]);

  const totalEnabledCount = useMemo(() => {
    let total = 0;
    for (const g of ROLE_PERMISSION_GROUPS) {
      total += countEnabledBits(permissions, g.permissions);
    }
    return total;
  }, [permissions]);

  const isNewlyGrantingAdmin = useMemo(() => {
    const hasAdminNow = (permissions & DISCORD_PERMS.ADMINISTRATOR) !== 0n;
    if (!hasAdminNow) return false;
    if (!isEdit) return true;
    const hadAdminBefore = (initialValues.permissions & DISCORD_PERMS.ADMINISTRATOR) !== 0n;
    return !hadAdminBefore;
  }, [permissions, isEdit, initialValues.permissions]);

  const validateAndBuildPayload = () => {
    if (!isEveryone) {
      const trimmedName = name.trim();
      if (!trimmedName) {
        setFormError('Enter a role name before saving.');
        return null;
      }
      if (Array.from(trimmedName).length > 100) {
        setFormError('Role name must be 100 characters or fewer.');
        return null;
      }
      if (trimmedName.toLowerCase() === '@everyone') {
        setFormError('Role name cannot be @everyone.');
        return null;
      }
      if (colorInput.trim() && parseRoleColorHex(colorInput) === null) {
        setFormError('Enter a valid 6-digit hex color like #1f7a82 or click Clear.');
        return null;
      }
    }

    if (isEdit && role) {
      const patch = {};
      if (isEveryone) {
        patch.permissions = permissions.toString();
      } else {
        const trimmedName = name.trim();
        if (trimmedName !== initialValues.name) patch.name = trimmedName;
        if (colorInt !== initialValues.color) patch.color = colorInt;
        if (hoist !== initialValues.hoist) patch.hoist = hoist;
        if (mentionable !== initialValues.mentionable) patch.mentionable = mentionable;
        if (permissions !== initialValues.permissions) {
          patch.permissions = permissions.toString();
        }
      }
      if (Object.keys(patch).length === 0) {
        setFormError('No changes to save yet.');
        return null;
      }
      return patch;
    }

    const body = {
      name: name.trim(),
      color: colorInt,
      hoist,
      mentionable,
      permissions: permissions.toString(),
    };
    if (position !== '') {
      body.position = Number(position);
    }
    return body;
  };

  const executeSubmit = async (confirmAdministrator, stepUpToken = null) => {
    const payload = validateAndBuildPayload();
    if (!payload) return;
    if (confirmAdministrator) {
      payload.confirm_administrator = true;
    }
    try {
      setSaving(true);
      setFormError(null);
      const submitArg = stepUpToken
        ? { mode: isEdit ? 'edit' : 'create', role, payload, stepUpToken }
        : { mode: isEdit ? 'edit' : 'create', role, payload };
      await onSubmit?.(submitArg);
      setConfirmAdminOpen(false);
      onClose?.();
    } catch (err) {
      if (err?.code === 'step_up_invalid' || err?.code === 'step_up_required') {
        throw err;
      }
      setConfirmAdminOpen(false);
      setFormError(err?.message || 'Could not save role changes.');
    } finally {
      setSaving(false);
    }
  };

  const handleFormSubmit = (e) => {
    e.preventDefault();
    const payload = validateAndBuildPayload();
    if (!payload) return;
    if (isNewlyGrantingAdmin) {
      setConfirmAdminOpen(true);
      return;
    }
    executeSubmit(false);
  };

  const previewName = isEveryone ? '@everyone' : name.trim() || 'New Role';

  return (
    <>
      <ModalPortal>
        <AnimatePresence>
          {open && (
          <div
            className="fixed inset-0 z-50 flex justify-end"
            role="dialog"
            aria-modal="true"
            aria-labelledby={titleId}
          >
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              className="fixed inset-0 backdrop-blur-[2px]"
              style={{ backgroundColor: 'var(--scrim)' }}
              onClick={handleRequestClose}
              aria-hidden="true"
            />
            <motion.aside
              ref={drawerRef}
              tabIndex={-1}
              initial={{ x: '100%' }}
              animate={{ x: 0 }}
              exit={{ x: '100%' }}
              transition={DRAWER_SPRING}
              className="relative z-10 w-full max-w-2xl bg-card border-l border-line h-full flex flex-col focus:outline-none"
            >
              {/* Drawer Header */}
              <div className="px-6 py-4 border-b border-line bg-inset/50 flex items-start justify-between gap-4 shrink-0">
                <div className="min-w-0">
                  <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-accent-ink">
                    {isEveryone
                      ? 'BASE SERVER DEFAULTS'
                      : isEdit
                        ? 'EDIT DISCORD ROLE'
                        : 'CREATE DISCORD ROLE'}
                  </p>
                  <h2
                    id={titleId}
                    className="font-display text-lg font-bold text-ink truncate mt-0.5"
                  >
                    {isEveryone
                      ? '@everyone Base Permissions'
                      : isEdit
                        ? `@${role.name}`
                        : 'New Role'}
                  </h2>
                </div>
                <button
                  type="button"
                  disabled={saving}
                  onClick={handleRequestClose}
                  aria-label="Close role editor"
                  className="wlm-pressable p-1.5 rounded-lg text-ink-muted hover:text-ink hover:bg-hover disabled:opacity-50"
                >
                  <XMarkIcon className="h-5 w-5" aria-hidden="true" />
                </button>
              </div>

              {/* Scrollable Form Body */}
              <form
                id="role-editor-form"
                onSubmit={handleFormSubmit}
                className="flex-1 overflow-y-auto px-6 py-5 space-y-6"
              >
                {formError && (
                  <div
                    role="alert"
                    className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-xs text-clay-ink flex items-start gap-2.5"
                  >
                    <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                    <span>{formError}</span>
                  </div>
                )}

                {/* Section 1: Identity & Appearance */}
                <section aria-label="Role identity and appearance" className="space-y-4">
                  <div className="flex items-center justify-between">
                    <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.1em] text-ink-muted">
                      Identity &amp; Appearance
                    </h3>
                    {isEdit && role?.managed && !isEveryone && (
                      <span className="px-2 py-0.5 rounded-md bg-sky-bg text-sky-ink border border-sky-border font-mono text-[11px] font-semibold">
                        Managed Role
                      </span>
                    )}
                  </div>

                  {isEveryone ? (
                    <div className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-xs text-ochre-ink flex items-start gap-2.5">
                      <LockClosedIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                      <div>
                        <p className="font-semibold">Identity settings are locked for @everyone</p>
                        <p className="mt-0.5 opacity-90">
                          Only base server permissions can be edited on @everyone. Name, color,
                          hoist, mentionability, and Administrator access are fixed by Discord.
                        </p>
                      </div>
                    </div>
                  ) : (
                    <div className="wlm-ledger rounded-xl p-4 bg-canvas/55 space-y-4">
                      {/* Role Name */}
                      <div>
                        <div className="flex items-center justify-between mb-1.5">
                          <label
                            htmlFor="role-editor-name"
                            className="text-xs font-semibold text-ink"
                          >
                            Role Name
                          </label>
                          <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                            {Array.from(name.trim()).length}/100
                          </span>
                        </div>
                        <input
                          id="role-editor-name"
                          type="text"
                          value={name}
                          maxLength={200}
                          onChange={(e) => {
                            setName(e.target.value);
                            if (formError) setFormError(null);
                          }}
                          placeholder="e.g. Community Helper"
                          className="w-full px-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                        />
                      </div>

                      {/* Role Color Picker, Hex Input & Presets */}
                      <div className="space-y-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <label
                            htmlFor="role-editor-color-hex"
                            className="text-xs font-semibold text-ink"
                          >
                            Role Color
                          </label>
                          <div className="flex items-center gap-2">
                            <input
                              type="color"
                              aria-label="Pick role color"
                              value={activeHex || '#1f7a82'}
                              onChange={(e) => handlePickColor(e.target.value)}
                              className="h-8 w-9 rounded-md border border-line-strong bg-card cursor-pointer p-0.5"
                            />
                            <input
                              id="role-editor-color-hex"
                              type="text"
                              value={colorInput}
                              onChange={(e) => handleColorHexChange(e.target.value)}
                              placeholder="Default (none)"
                              className="w-32 px-2.5 py-1.5 rounded-lg bg-card border border-line-strong font-mono text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                            />
                            <button
                              type="button"
                              onClick={handleClearColor}
                              disabled={colorInt === 0 && !colorInput}
                              className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-inset hover:bg-hover text-ink-secondary border border-line disabled:opacity-45"
                            >
                              Clear
                            </button>
                          </div>
                        </div>

                        <div
                          className="grid grid-cols-6 sm:grid-cols-12 gap-1.5"
                          role="group"
                          aria-label="Curated role color presets"
                        >
                          {ROLE_COLOR_PRESETS.map((preset) => {
                            const selected = colorInt === preset.int;
                            return (
                              <button
                                key={preset.hex}
                                type="button"
                                onClick={() => handlePickColor(preset.hex)}
                                title={`${preset.name} (${preset.hex})`}
                                aria-label={`Color preset ${preset.name} ${preset.hex}`}
                                aria-pressed={selected}
                                className={`wlm-pressable h-7 rounded-md border transition-transform ${
                                  selected
                                    ? 'ring-2 ring-accent border-card scale-105'
                                    : 'border-line-strong hover:scale-105'
                                }`}
                                style={{ backgroundColor: preset.hex }}
                              />
                            );
                          })}
                        </div>

                        {/* Side-by-side Dark & Light Discord Username Preview */}
                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 pt-1">
                          <div
                            className="rounded-lg px-3.5 py-2.5 border border-line flex items-center justify-between gap-2"
                            style={{ backgroundColor: DISCORD_DARK_BG }}
                          >
                            <div className="min-w-0">
                              <span
                                className="block font-mono text-[11px] uppercase tracking-[0.08em]"
                                style={{ color: '#b5bac1' }}
                              >
                                Discord Dark
                              </span>
                              <span
                                className="block text-sm font-semibold truncate"
                                style={{ color: darkPreviewHex }}
                              >
                                @{previewName}
                              </span>
                            </div>
                            <span
                              data-testid="contrast-dark"
                              className="font-mono text-[11px] font-semibold px-2 py-0.5 rounded bg-card/90 text-ink tabular-nums shrink-0"
                            >
                              {darkRatio ? `${darkRatio.toFixed(1)}:1 ${wcagContrastLabel(darkRatio)}` : 'Default'}
                            </span>
                          </div>

                          <div
                            className="rounded-lg px-3.5 py-2.5 border border-line flex items-center justify-between gap-2"
                            style={{ backgroundColor: DISCORD_LIGHT_BG }}
                          >
                            <div className="min-w-0">
                              <span
                                className="block font-mono text-[11px] uppercase tracking-[0.08em]"
                                style={{ color: '#5c5e66' }}
                              >
                                Discord Light
                              </span>
                              <span
                                className="block text-sm font-semibold truncate"
                                style={{ color: lightPreviewHex }}
                              >
                                @{previewName}
                              </span>
                            </div>
                            <span
                              data-testid="contrast-light"
                              className="font-mono text-[11px] font-semibold px-2 py-0.5 rounded bg-card/90 text-ink tabular-nums shrink-0"
                            >
                              {lightRatio ? `${lightRatio.toFixed(1)}:1 ${wcagContrastLabel(lightRatio)}` : 'Default'}
                            </span>
                          </div>
                        </div>
                      </div>

                      {/* Hoist & Mentionable Toggles */}
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-1">
                        <label className="flex items-start gap-2.5 p-3 rounded-lg bg-card border border-line cursor-pointer hover:bg-hover/40">
                          <input
                            type="checkbox"
                            checked={hoist}
                            onChange={(e) => setHoist(e.target.checked)}
                            className="mt-0.5 rounded border-line-strong accent-accent"
                          />
                          <span>
                            <span className="block text-xs font-semibold text-ink">
                              Hoist in member list
                            </span>
                            <span className="block text-[11px] text-ink-muted mt-0.5">
                              Display members separately from online members.
                            </span>
                          </span>
                        </label>

                        <label className="flex items-start gap-2.5 p-3 rounded-lg bg-card border border-line cursor-pointer hover:bg-hover/40">
                          <input
                            type="checkbox"
                            checked={mentionable}
                            onChange={(e) => setMentionable(e.target.checked)}
                            className="mt-0.5 rounded border-line-strong accent-accent"
                          />
                          <span>
                            <span className="block text-xs font-semibold text-ink">
                              Allow anyone to @mention
                            </span>
                            <span className="block text-[11px] text-ink-muted mt-0.5">
                              Members without Mention Everyone can ping this role.
                            </span>
                          </span>
                        </label>
                      </div>

                      {/* Optional Initial Position in Create Mode */}
                      {!isEdit && positionOptions.length > 0 && (
                        <div>
                          <label
                            htmlFor="role-editor-position"
                            className="block text-xs font-semibold text-ink mb-1.5"
                          >
                            Initial Hierarchy Position (Optional)
                          </label>
                          <select
                            id="role-editor-position"
                            value={position}
                            onChange={(e) => setPosition(e.target.value)}
                            className="w-full px-3 py-2 rounded-lg bg-card border border-line-strong text-xs text-ink focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                          >
                            <option value="">Default (lowest manageable position)</option>
                            {positionOptions.map((opt) => (
                              <option key={opt.value} value={String(opt.value)}>
                                {opt.label}
                              </option>
                            ))}
                          </select>
                        </div>
                      )}
                    </div>
                  )}
                </section>

                {/* Section 2: Grouped Base Permissions */}
                <section aria-label="Role base permissions" className="space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.1em] text-ink-muted">
                        Base Server Permissions
                      </h3>
                      <p className="text-xs text-ink-muted mt-0.5">
                        <span className="font-mono font-semibold text-ink tabular-nums">
                          {totalEnabledCount}
                        </span>{' '}
                        of 52 Discord permissions enabled. Locked toggles sit outside your or the
                        bot&apos;s permission ceiling.
                      </p>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        onClick={handleApplyStandardMember}
                        className="wlm-pressable px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-accent-soft text-accent-ink border border-accent-border hover:bg-accent-soft-hover"
                      >
                        Standard Member
                      </button>
                      <button
                        type="button"
                        onClick={handleClearAllGrantable}
                        className="wlm-pressable px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-inset text-ink-secondary border border-line hover:bg-hover hover:text-ink"
                      >
                        Clear All
                      </button>
                    </div>
                  </div>

                  {/* Permission Search & Danger Filter */}
                  <div className="flex flex-wrap items-center gap-2.5">
                    <div className="relative flex-1 min-w-[200px]">
                      <MagnifyingGlassIcon
                        className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
                        aria-hidden="true"
                      />
                      <input
                        type="text"
                        value={permSearch}
                        onChange={(e) => setPermSearch(e.target.value)}
                        aria-label="Filter permissions"
                        placeholder="Filter 52 permissions by name or description..."
                        className="w-full pl-9 pr-3 py-1.5 rounded-lg bg-canvas border border-line-strong text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                      />
                    </div>
                    <button
                      type="button"
                      onClick={() => setDangerousOnly((prev) => !prev)}
                      aria-pressed={dangerousOnly}
                      className={`wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                        dangerousOnly
                          ? 'bg-clay-bg text-clay-ink border-clay-border'
                          : 'bg-canvas text-ink-secondary border-line hover:bg-hover'
                      }`}
                    >
                      <ShieldExclamationIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Dangerous only
                    </button>
                  </div>

                  {/* 6 Collapsible Permission Groups */}
                  {filteredGroups.length === 0 ? (
                    <div className="wlm-ledger rounded-xl p-6 text-center text-xs text-ink-muted">
                      No permissions match your filter.
                    </div>
                  ) : (
                    <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                      {filteredGroups.map((group) => {
                        const isFiltering = Boolean(permSearch.trim()) || dangerousOnly;
                        const isOpen = isFiltering || expandedGroups.has(group.id);
                        const enabledInGroup = countEnabledBits(permissions, group.permissions);
                        return (
                          <div key={group.id} className="bg-card">
                            <button
                              type="button"
                              aria-expanded={isOpen}
                              onClick={() => toggleGroupExpanded(group.id)}
                              className="w-full px-4 py-3 bg-inset/45 hover:bg-hover/60 flex items-center justify-between gap-3 text-left transition-colors"
                            >
                              <div className="flex items-center gap-2 min-w-0">
                                {isOpen ? (
                                  <ChevronDownIcon
                                    className="h-4 w-4 text-ink-muted shrink-0"
                                    aria-hidden="true"
                                  />
                                ) : (
                                  <ChevronRightIcon
                                    className="h-4 w-4 text-ink-muted shrink-0"
                                    aria-hidden="true"
                                  />
                                )}
                                <div className="min-w-0">
                                  <span className="text-xs font-bold text-ink">{group.label}</span>
                                  <span className="block text-[11px] text-ink-muted truncate">
                                    {group.description}
                                  </span>
                                </div>
                              </div>
                              <span className="font-mono text-[11px] font-semibold px-2 py-0.5 rounded bg-card border border-line text-ink-secondary tabular-nums shrink-0">
                                {enabledInGroup}/{group.permissions.length}
                              </span>
                            </button>

                            {isOpen && (
                              <div className="divide-y divide-line">
                                {group.visiblePermissions.map((perm) => {
                                  const checked = (permissions & perm.bit) !== 0n;
                                  const grantable = isBitGrantable(perm);
                                  const lockReason =
                                    isEveryone && perm.key === 'ADMINISTRATOR'
                                      ? 'Administrator cannot be granted to @everyone.'
                                      : !grantable
                                        ? 'Outside your or the bot’s permission ceiling.'
                                        : null;
                                  return (
                                    <label
                                      key={perm.key}
                                      title={lockReason || undefined}
                                      className={`flex items-start justify-between gap-3 px-4 py-2.5 text-xs ${
                                        grantable
                                          ? 'cursor-pointer hover:bg-hover/35'
                                          : 'opacity-60 cursor-not-allowed bg-inset/25'
                                      }`}
                                    >
                                      <div className="flex items-start gap-2.5 min-w-0">
                                        <input
                                          type="checkbox"
                                          checked={checked}
                                          disabled={!grantable}
                                          onChange={() => handleTogglePerm(perm)}
                                          aria-label={perm.label}
                                          className="mt-0.5 rounded border-line-strong accent-accent disabled:cursor-not-allowed"
                                        />
                                        <div className="min-w-0">
                                          <div className="flex flex-wrap items-center gap-1.5">
                                            <span className="font-semibold text-ink">
                                              {perm.label}
                                            </span>
                                            {perm.dangerous && (
                                              <span className="px-1.5 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border font-mono text-[11px] font-semibold">
                                                High-Privilege
                                              </span>
                                            )}
                                            {!grantable && (
                                              <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-inset text-ink-muted border border-line font-mono text-[11px]">
                                                <LockClosedIcon
                                                  className="h-3 w-3"
                                                  aria-hidden="true"
                                                />
                                                Locked
                                              </span>
                                            )}
                                          </div>
                                          <p className="text-[11px] text-ink-muted mt-0.5">
                                            {lockReason || perm.desc}
                                          </p>
                                        </div>
                                      </div>
                                    </label>
                                  );
                                })}
                              </div>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>
              </form>

              {/* Drawer Footer */}
              <div className="px-6 py-4 border-t border-line bg-inset/45 flex items-center justify-between gap-3 shrink-0">
                <span className="text-xs text-ink-muted">
                  {isDirty ? 'Unsaved changes ready' : 'No pending edits'}
                </span>
                <div className="flex items-center gap-2.5">
                  <button
                    type="button"
                    disabled={saving}
                    onClick={handleRequestClose}
                    className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-card hover:bg-hover text-ink-secondary border border-line disabled:opacity-50"
                  >
                    Cancel
                  </button>
                  <button
                    type="submit"
                    form="role-editor-form"
                    disabled={saving || (isEdit && !isDirty)}
                    className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                  >
                    {saving
                      ? 'Saving...'
                      : isEveryone
                        ? 'Save Base Permissions'
                        : isEdit
                          ? 'Save Role Changes'
                          : 'Create Role'}
                  </button>
                </div>
              </div>
            </motion.aside>
          </div>
        )}
        </AnimatePresence>
      </ModalPortal>

      {/* Newly Granting ADMINISTRATOR Step-Up Confirmation */}
      <StepUpConfirmModal
        open={confirmAdminOpen}
        actionType="role_grant_administrator"
        targetId={isEdit && role ? String(role.id) : `create:${name.trim()}`}
        variant="danger"
        title="Grant full Administrator access?"
        description={`Enabling Administrator on ${isEdit ? `@${role?.name}` : `"${name.trim()}"`} grants every Discord permission and bypasses all channel deny overwrites, including private staff channels.`}
        consequences={[
          'Members with this role gain unrestricted control over every channel and server setting.',
          'All channel-level deny rules are bypassed automatically by Discord.',
        ]}
        confirmLabel="Confirm & Grant Administrator"
        cancelLabel="Review Permissions"
        busy={saving}
        onConfirm={(token) => executeSubmit(true, token)}
        onCancel={() => setConfirmAdminOpen(false)}
      />

      {/* Dirty-State Close Confirmation */}
      <ConfirmDialog
        open={confirmDiscardOpen}
        variant="warning"
        title="Discard unsaved role changes?"
        description="You have unsaved edits in the role editor. Closing now will discard those changes."
        confirmLabel="Discard Changes"
        cancelLabel="Keep Editing"
        onConfirm={() => {
          setConfirmDiscardOpen(false);
          onClose?.();
        }}
        onCancel={() => setConfirmDiscardOpen(false)}
      />
    </>
  );
}
