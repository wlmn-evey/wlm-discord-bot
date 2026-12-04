import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  BoltIcon,
  ExclamationTriangleIcon,
  PlusIcon,
  ShieldExclamationIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';

function roleHexColor(intColor) {
  if (!intColor) return null;
  return `#${Number(intColor).toString(16).padStart(6, '0')}`;
}

const XP_INTEGER_FIELDS = [
  { key: 'message_xp_min', label: 'Message Min XP', min: 0, max: 1000 },
  { key: 'message_xp_max', label: 'Message Max XP', min: 0, max: 1000 },
  { key: 'message_cooldown_seconds', label: 'Message Cooldown (sec)', min: 5, max: 3600 },
  { key: 'message_min_length', label: 'Message Min Chars', min: 0, max: 500 },
  { key: 'message_daily_cap', label: 'Message Daily Cap', min: 0, max: 100000 },
  { key: 'voice_xp_per_interval', label: 'Voice XP / Interval', min: 0, max: 1000 },
  { key: 'voice_interval_minutes', label: 'Voice Interval (min)', min: 1, max: 60 },
  { key: 'voice_daily_cap', label: 'Voice Daily Cap', min: 0, max: 100000 },
  { key: 'voice_min_channel_members', label: 'Min Non-Bot Members in Voice', min: 1, max: 50 },
  { key: 'reaction_xp_min', label: 'Reaction Min XP', min: 0, max: 500 },
  { key: 'reaction_xp_max', label: 'Reaction Max XP', min: 0, max: 500 },
  { key: 'reaction_cooldown_seconds', label: 'Reaction Cooldown (sec)', min: 5, max: 3600 },
  { key: 'reaction_daily_cap', label: 'Reaction Daily Cap', min: 0, max: 100000 },
  { key: 'admin_daily_award_cap', label: 'Admin Daily Award Cap', min: 100, max: 1000000 },
];

function arraysEqual(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

export default function XpSettingsTab({ refreshKey, onGuildResetDone }) {
  const toast = useToast();
  const { roles, channels, categories, getChannel, botConnected } = useGuildMetadata();

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [saving, setSaving] = useState(false);

  // Settings form state
  const [form, setForm] = useState(null);
  const [excludedRoles, setExcludedRoles] = useState([]);
  const [roleToExclude, setRoleToExclude] = useState('');
  const [multipliers, setMultipliers] = useState([]);

  // Channel & category XP exclusions (backed by GET/PUT /api/config)
  const [configSnapshot, setConfigSnapshot] = useState(null);
  const [xpExcludedChannels, setXpExcludedChannels] = useState([]);
  const [xpExcludedCategories, setXpExcludedCategories] = useState([]);
  const [channelToExclude, setChannelToExclude] = useState('');
  const [categoryToExclude, setCategoryToExclude] = useState('');

  // Multiplier form state
  const [multRoleId, setMultRoleId] = useState('');
  const [multValue, setMultValue] = useState('1.5');
  const [multBusy, setMultBusy] = useState(false);

  // Two-step Guild XP Reset state
  const [resetPreview, setResetPreview] = useState(null);
  const [resetPreviewBusy, setResetPreviewBusy] = useState(false);
  const [resetReason, setResetReason] = useState('');
  const [confirmGuildReset, setConfirmGuildReset] = useState(false);
  const [resetExecBusy, setResetExecBusy] = useState(false);

  const loadSettings = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [res, cfg] = await Promise.all([
        apiFetch('/api/xp/settings'),
        apiFetch('/api/config'),
      ]);
      setForm(res.settings);
      setExcludedRoles(res.excluded_role_ids || []);
      setMultipliers(res.multipliers || []);
      setConfigSnapshot(cfg);
      setXpExcludedChannels(cfg.xp_excluded_channel_ids || []);
      setXpExcludedCategories(cfg.xp_excluded_category_ids || []);
    } catch (err) {
      setError(err.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadSettings();
  }, [loadSettings, refreshKey]);

  const roleLookup = useMemo(() => {
    const map = new Map();
    for (const r of roles || []) {
      map.set(r.id, r);
    }
    return map;
  }, [roles]);

  const selectableRoles = useMemo(
    () => (roles || []).filter((r) => !r.managed),
    [roles]
  );

  const selectableChannels = useMemo(
    () => (channels || []).filter((c) => c.kind !== 'category'),
    [channels]
  );

  const updateField = (key, val) => {
    setForm((prev) => ({ ...prev, [key]: val }));
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    if (!form) return;

    const parsed = {};
    for (const field of XP_INTEGER_FIELDS) {
      const raw = form[field.key];
      if (raw === '' || raw === null || raw === undefined || String(raw).trim() === '') {
        toast.error(`${field.label} cannot be blank.`);
        return;
      }
      const num = Number(raw);
      if (!Number.isInteger(num) || num < field.min || num > field.max) {
        toast.error(
          `${field.label} must be a whole number between ${formatNumber(field.min)} and ${formatNumber(field.max)}.`
        );
        return;
      }
      parsed[field.key] = num;
    }

    if (parsed.message_xp_min > parsed.message_xp_max) {
      toast.error('Message Min XP cannot be greater than Message Max XP.');
      return;
    }
    if (parsed.reaction_xp_min > parsed.reaction_xp_max) {
      toast.error('Reaction Min XP cannot be greater than Reaction Max XP.');
      return;
    }

    try {
      setSaving(true);
      const payload = {
        message_xp_enabled: Boolean(form.message_xp_enabled),
        message_xp_min: parsed.message_xp_min,
        message_xp_max: parsed.message_xp_max,
        message_cooldown_seconds: parsed.message_cooldown_seconds,
        message_min_length: parsed.message_min_length,
        message_daily_cap: parsed.message_daily_cap,
        voice_xp_enabled: Boolean(form.voice_xp_enabled),
        voice_xp_per_interval: parsed.voice_xp_per_interval,
        voice_interval_minutes: parsed.voice_interval_minutes,
        voice_daily_cap: parsed.voice_daily_cap,
        voice_min_channel_members: parsed.voice_min_channel_members,
        reaction_xp_enabled: Boolean(form.reaction_xp_enabled),
        reaction_xp_min: parsed.reaction_xp_min,
        reaction_xp_max: parsed.reaction_xp_max,
        reaction_cooldown_seconds: parsed.reaction_cooldown_seconds,
        reaction_daily_cap: parsed.reaction_daily_cap,
        admin_daily_award_cap: parsed.admin_daily_award_cap,
        excluded_role_ids: excludedRoles,
      };
      const res = await apiFetch('/api/xp/settings', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setForm(res.settings);
      setExcludedRoles(res.excluded_role_ids || []);
      setMultipliers(res.multipliers || []);

      const prevCh = configSnapshot?.xp_excluded_channel_ids || [];
      const prevCat = configSnapshot?.xp_excluded_category_ids || [];
      const exclusionsChanged =
        !arraysEqual(xpExcludedChannels, prevCh) ||
        !arraysEqual(xpExcludedCategories, prevCat);

      if (exclusionsChanged && configSnapshot) {
        const updatedCfg = await apiFetch('/api/config', {
          method: 'PUT',
          body: JSON.stringify({
            welcome_graduation_threshold: Number(configSnapshot.welcome_graduation_threshold ?? 50),
            pronoun_regex: configSnapshot.pronoun_regex ?? '',
            level_up_announcements: Boolean(configSnapshot.level_up_announcements),
            xp_excluded_channel_ids: xpExcludedChannels,
            xp_excluded_category_ids: xpExcludedCategories,
          }),
        });
        setConfigSnapshot(updatedCfg);
        setXpExcludedChannels(updatedCfg.xp_excluded_channel_ids || []);
        setXpExcludedCategories(updatedCfg.xp_excluded_category_ids || []);
      }

      toast.success('XP engine settings saved.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSaving(false);
    }
  };

  const handleAddExcludedRole = () => {
    if (!roleToExclude || excludedRoles.includes(roleToExclude)) return;
    setExcludedRoles((prev) => [...prev, roleToExclude]);
    setRoleToExclude('');
  };

  const handleRemoveExcludedRole = (rid) => {
    setExcludedRoles((prev) => prev.filter((id) => id !== rid));
  };

  const handleAddExcludedChannel = () => {
    if (!channelToExclude || xpExcludedChannels.includes(channelToExclude)) return;
    setXpExcludedChannels((prev) => [...prev, channelToExclude]);
    setChannelToExclude('');
  };

  const handleRemoveExcludedChannel = (cid) => {
    setXpExcludedChannels((prev) => prev.filter((id) => id !== cid));
  };

  const handleAddExcludedCategory = () => {
    if (!categoryToExclude || xpExcludedCategories.includes(categoryToExclude)) return;
    setXpExcludedCategories((prev) => [...prev, categoryToExclude]);
    setCategoryToExclude('');
  };

  const handleRemoveExcludedCategory = (cid) => {
    setXpExcludedCategories((prev) => prev.filter((id) => id !== cid));
  };

  const handleUpsertMultiplier = async (e) => {
    e.preventDefault();
    if (!multRoleId) return;
    const multNum = Number(multValue);
    if (multValue === '' || !Number.isFinite(multNum) || multNum < 0.1 || multNum > 10.0) {
      toast.error('Multiplier must be a number between 0.1 and 10.0.');
      return;
    }
    try {
      setMultBusy(true);
      const saved = await apiFetch(`/api/xp/multipliers/${encodeURIComponent(multRoleId)}`, {
        method: 'PUT',
        body: JSON.stringify({ multiplier: multNum }),
      });
      setMultipliers((prev) => {
        const idx = prev.findIndex((m) => m.role_id === saved.role_id);
        const next = idx >= 0 ? prev.map((m, i) => (i === idx ? saved : m)) : [...prev, saved];
        return next.sort(
          (a, b) =>
            Number(b.multiplier) - Number(a.multiplier) ||
            String(a.role_name || '').localeCompare(String(b.role_name || ''))
        );
      });
      toast.success('Role XP multiplier saved.');
      setMultRoleId('');
      setMultValue('1.5');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setMultBusy(false);
    }
  };

  const handleDeleteMultiplier = async (rid, roleName) => {
    try {
      setMultBusy(true);
      await apiFetch(`/api/xp/multipliers/${encodeURIComponent(rid)}`, {
        method: 'DELETE',
      });
      setMultipliers((prev) => prev.filter((m) => m.role_id !== rid));
      toast.success(`Removed XP multiplier for ${roleName}.`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setMultBusy(false);
    }
  };

  const handlePreviewGuildReset = async () => {
    try {
      setResetPreviewBusy(true);
      const preview = await apiFetch('/api/xp/reset/guild/preview', { method: 'POST' });
      setResetPreview(preview);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setResetPreviewBusy(false);
    }
  };

  const handleExecuteGuildReset = async () => {
    if (!resetPreview?.confirmation_token) return;
    try {
      setResetExecBusy(true);
      const res = await apiFetch('/api/xp/reset/guild', {
        method: 'POST',
        body: JSON.stringify({
          confirmation_token: resetPreview.confirmation_token,
          reason: resetReason.trim() || undefined,
        }),
      });
      toast.success(
        `Reset server XP for ${formatNumber(res.users_reset)} members (${formatNumber(
          res.total_xp_cleared
        )} total XP cleared).`
      );
      setConfirmGuildReset(false);
      setResetPreview(null);
      setResetReason('');
      onGuildResetDone?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setResetExecBusy(false);
    }
  };

  if (loading && !form) {
    return <div className="text-sm text-gray-400 py-8">Loading XP engine configuration...</div>;
  }

  if (error && !form) {
    return (
      <div
        role="alert"
        className="rounded-xl bg-red-950/60 border border-red-700 p-5 text-sm text-red-200 flex items-center justify-between gap-3"
      >
        <span>Couldn&apos;t load XP settings: {error}</span>
        <button
          type="button"
          onClick={loadSettings}
          className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
        >
          Retry
        </button>
      </div>
    );
  }

  if (!form) return null;

  return (
    <div className="space-y-6">
      <form onSubmit={handleSaveSettings} className="space-y-6">
        <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
          {/* Message XP Card */}
          <section className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-white">💬 Message XP</h3>
              <label className="inline-flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={Boolean(form.message_xp_enabled)}
                  onChange={(e) => updateField('message_xp_enabled', e.target.checked)}
                  className="rounded border-gray-600 bg-gray-900 accent-indigo-500"
                />
                Enabled
              </label>
            </div>
            <div className="grid grid-cols-2 gap-2.5 text-xs">
              <label className="space-y-1">
                <span className="text-gray-400">Min XP</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={1000}
                  value={form.message_xp_min}
                  onChange={(e) => updateField('message_xp_min', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-gray-400">Max XP</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={1000}
                  value={form.message_xp_max}
                  onChange={(e) => updateField('message_xp_max', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-gray-400">Cooldown (sec)</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={5}
                  max={3600}
                  value={form.message_cooldown_seconds}
                  onChange={(e) => updateField('message_cooldown_seconds', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-gray-400">Min Chars</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={500}
                  value={form.message_min_length}
                  onChange={(e) => updateField('message_min_length', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-gray-400">UTC Daily Cap (0 = unlimited)</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={100000}
                  value={form.message_daily_cap}
                  onChange={(e) => updateField('message_daily_cap', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
            </div>
          </section>

          {/* Voice XP Card */}
          <section className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-white">🎙️ Voice XP</h3>
              <label className="inline-flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={Boolean(form.voice_xp_enabled)}
                  onChange={(e) => updateField('voice_xp_enabled', e.target.checked)}
                  className="rounded border-gray-600 bg-gray-900 accent-emerald-500"
                />
                Enabled
              </label>
            </div>
            <div className="grid grid-cols-2 gap-2.5 text-xs">
              <label className="space-y-1">
                <span className="text-gray-400">XP / Interval</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={1000}
                  value={form.voice_xp_per_interval}
                  onChange={(e) => updateField('voice_xp_per_interval', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-gray-400">Interval (min)</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={1}
                  max={60}
                  value={form.voice_interval_minutes}
                  onChange={(e) => updateField('voice_interval_minutes', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-gray-400">Min Non-Bot Members in Channel</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={1}
                  max={50}
                  value={form.voice_min_channel_members}
                  onChange={(e) => updateField('voice_min_channel_members', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-gray-400">UTC Daily Cap (0 = unlimited)</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={100000}
                  value={form.voice_daily_cap}
                  onChange={(e) => updateField('voice_daily_cap', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
            </div>
            <p className="text-[11px] text-gray-400">
              Automatically skips AFK channels, excluded channels/categories, and solo farming.
            </p>
          </section>

          {/* Reaction XP Card */}
          <section className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-white">✨ Reaction XP</h3>
              <label className="inline-flex items-center gap-2 text-xs text-gray-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={Boolean(form.reaction_xp_enabled)}
                  onChange={(e) => updateField('reaction_xp_enabled', e.target.checked)}
                  className="rounded border-gray-600 bg-gray-900 accent-amber-500"
                />
                Enabled
              </label>
            </div>
            <div className="grid grid-cols-2 gap-2.5 text-xs">
              <label className="space-y-1">
                <span className="text-gray-400">Min XP</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={500}
                  value={form.reaction_xp_min}
                  onChange={(e) => updateField('reaction_xp_min', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="space-y-1">
                <span className="text-gray-400">Max XP</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={500}
                  value={form.reaction_xp_max}
                  onChange={(e) => updateField('reaction_xp_max', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-gray-400">Cooldown (sec)</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={5}
                  max={3600}
                  value={form.reaction_cooldown_seconds}
                  onChange={(e) => updateField('reaction_cooldown_seconds', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
              <label className="col-span-2 space-y-1">
                <span className="text-gray-400">UTC Daily Cap (0 = unlimited)</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={0}
                  max={100000}
                  value={form.reaction_daily_cap}
                  onChange={(e) => updateField('reaction_daily_cap', e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-2.5 py-1.5 text-white"
                />
              </label>
            </div>
            <p className="text-[11px] text-gray-400">
              Self-reactions and reactions on bot messages are automatically ignored.
            </p>
          </section>
        </div>

        {/* Admin Safety Cap & Passive XP Exclusions */}
        <section className="rounded-xl bg-gray-800 border border-gray-700 p-5 space-y-5">
          <div className="grid grid-cols-1 md:grid-cols-2 gap-5">
            <div className="space-y-2">
              <h3 className="text-sm font-semibold text-white">🛡️ Admin Daily Award Guardrail</h3>
              <p className="text-xs text-gray-400">
                Caps total positive admin XP granted to any single member per UTC day (negative deductions &amp; resets are always allowed).
              </p>
              <label className="block space-y-1 text-xs">
                <span className="text-gray-300">Max Admin Award XP / Member / UTC Day</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={100}
                  max={1000000}
                  value={form.admin_daily_award_cap}
                  onChange={(e) => updateField('admin_daily_award_cap', e.target.value)}
                  className="w-56 rounded-lg bg-gray-900 border border-gray-700 px-3 py-1.5 text-white"
                />
              </label>
            </div>

            <div className="space-y-2">
              <h3 className="text-sm font-semibold text-white">🚫 Excluded Roles (No Passive XP)</h3>
              <p className="text-xs text-gray-400">
                Members holding any role below will not earn Message, Voice, or Reaction XP.
              </p>
              <div className="flex gap-2">
                <select
                  value={roleToExclude}
                  onChange={(e) => setRoleToExclude(e.target.value)}
                  aria-label="Select role to exclude from passive XP"
                  className="flex-1 rounded-lg bg-gray-900 border border-gray-700 px-3 py-1.5 text-xs text-white"
                >
                  <option value="">Choose a role to exclude...</option>
                  {selectableRoles
                    .filter((r) => !excludedRoles.includes(r.id))
                    .map((r) => (
                      <option key={r.id} value={r.id}>
                        @{r.name}
                      </option>
                    ))}
                </select>
                <button
                  type="button"
                  disabled={!roleToExclude}
                  onClick={handleAddExcludedRole}
                  className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-40"
                >
                  Add
                </button>
              </div>
              {excludedRoles.length > 0 && (
                <div className="flex flex-wrap gap-1.5 pt-1">
                  {excludedRoles.map((rid) => {
                    const meta = roleLookup.get(rid);
                    return (
                      <span
                        key={rid}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200"
                      >
                        @{meta?.name || rid}
                        <button
                          type="button"
                          onClick={() => handleRemoveExcludedRole(rid)}
                          aria-label={`Remove excluded role ${meta?.name || rid}`}
                          className="text-gray-400 hover:text-red-300"
                        >
                          ×
                        </button>
                      </span>
                    );
                  })}
                </div>
              )}
            </div>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-2 gap-5 pt-4 border-t border-gray-700/80">
            <div className="space-y-2">
              <h3 className="text-sm font-semibold text-white">🔇 Excluded Channels (No Passive XP)</h3>
              <p className="text-xs text-gray-400">
                Messages, voice sessions, and reactions in these channels will not grant XP.
              </p>
              <div className="flex gap-2">
                <select
                  value={channelToExclude}
                  onChange={(e) => setChannelToExclude(e.target.value)}
                  aria-label="Select channel to exclude from passive XP"
                  className="flex-1 rounded-lg bg-gray-900 border border-gray-700 px-3 py-1.5 text-xs text-white"
                >
                  <option value="">Choose a channel to exclude...</option>
                  {selectableChannels
                    .filter((c) => !xpExcludedChannels.includes(c.id))
                    .map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.kind === 'voice' || c.kind === 'stage' ? `🔊 ${c.name}` : `#${c.name}`}
                        {c.parent_name ? ` (${c.parent_name})` : ''}
                      </option>
                    ))}
                </select>
                <button
                  type="button"
                  disabled={!channelToExclude}
                  onClick={handleAddExcludedChannel}
                  className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-40"
                >
                  Add
                </button>
              </div>
              {xpExcludedChannels.length > 0 ? (
                <div className="flex flex-wrap gap-1.5 pt-1">
                  {xpExcludedChannels.map((cid) => {
                    const ch = getChannel(cid);
                    const label = ch
                      ? ch.kind === 'voice' || ch.kind === 'stage'
                        ? `🔊 ${ch.name}`
                        : `#${ch.name}`
                      : botConnected
                        ? `Removed channel (${cid})`
                        : `Channel ${cid}`;
                    return (
                      <span
                        key={cid}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200"
                      >
                        {label}
                        <button
                          type="button"
                          onClick={() => handleRemoveExcludedChannel(cid)}
                          aria-label={`Remove excluded channel ${label}`}
                          className="text-gray-400 hover:text-red-300"
                        >
                          ×
                        </button>
                      </span>
                    );
                  })}
                </div>
              ) : (
                <p className="text-[11px] text-gray-500">No individual channels excluded.</p>
              )}
            </div>

            <div className="space-y-2">
              <h3 className="text-sm font-semibold text-white">📁 Excluded Categories (No Passive XP)</h3>
              <p className="text-xs text-gray-400">
                Every text, forum, and voice channel inside these categories will be excluded from passive XP.
              </p>
              <div className="flex gap-2">
                <select
                  value={categoryToExclude}
                  onChange={(e) => setCategoryToExclude(e.target.value)}
                  aria-label="Select category to exclude from passive XP"
                  className="flex-1 rounded-lg bg-gray-900 border border-gray-700 px-3 py-1.5 text-xs text-white"
                >
                  <option value="">Choose a category to exclude...</option>
                  {(categories || [])
                    .filter((cat) => !xpExcludedCategories.includes(cat.id))
                    .map((cat) => (
                      <option key={cat.id} value={cat.id}>
                        {cat.name}
                      </option>
                    ))}
                </select>
                <button
                  type="button"
                  disabled={!categoryToExclude}
                  onClick={handleAddExcludedCategory}
                  className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-40"
                >
                  Add
                </button>
              </div>
              {xpExcludedCategories.length > 0 ? (
                <div className="flex flex-wrap gap-1.5 pt-1">
                  {xpExcludedCategories.map((cid) => {
                    const cat = getChannel(cid);
                    const label = cat
                      ? cat.name
                      : botConnected
                        ? `Removed category (${cid})`
                        : `Category ${cid}`;
                    return (
                      <span
                        key={cid}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200"
                      >
                        {label}
                        <button
                          type="button"
                          onClick={() => handleRemoveExcludedCategory(cid)}
                          aria-label={`Remove excluded category ${label}`}
                          className="text-gray-400 hover:text-red-300"
                        >
                          ×
                        </button>
                      </span>
                    );
                  })}
                </div>
              ) : (
                <p className="text-[11px] text-gray-500">No categories excluded.</p>
              )}
            </div>
          </div>

          <div className="pt-2 border-t border-gray-700 flex flex-wrap items-center justify-between gap-3">
            <span className="text-xs text-gray-400">
              Channel &amp; category exclusions save with XP settings and stay synced with <code>/xp exclude</code>.
            </span>
            <button
              type="submit"
              disabled={saving}
              className="px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
            >
              {saving ? 'Saving Settings...' : 'Save XP Engine Settings'}
            </button>
          </div>
        </section>
      </form>

      {/* Role XP Multipliers */}
      <section className="rounded-xl bg-gray-800 border border-gray-700 p-5 space-y-4">
        <div className="flex items-center gap-2">
          <BoltIcon className="h-5 w-5 text-amber-400" />
          <div>
            <h3 className="text-base font-semibold text-white">Per-Role XP Multipliers</h3>
            <p className="text-xs text-gray-400">
              Boost or dampen passive XP for specific roles (0.1×–10.0×). When a member holds multiple roles, the highest multiplier wins.
            </p>
          </div>
        </div>

        <form onSubmit={handleUpsertMultiplier} className="flex flex-wrap items-end gap-2.5">
          <label className="flex-1 min-w-[200px] space-y-1 text-xs">
            <span className="text-gray-400">Server Role</span>
            <select
              value={multRoleId}
              onChange={(e) => setMultRoleId(e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
            >
              <option value="">Choose a role...</option>
              {selectableRoles.map((r) => (
                <option key={r.id} value={r.id}>
                  @{r.name}
                </option>
              ))}
            </select>
          </label>
          <label className="w-36 space-y-1 text-xs">
            <span className="text-gray-400">Multiplier (0.1–10.0)</span>
            <input
              type="number"
              required
              step="0.05"
              min={0.1}
              max={10.0}
              value={multValue}
              onChange={(e) => setMultValue(e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
            />
          </label>
          <button
            type="submit"
            disabled={multBusy || !multRoleId}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-amber-600 hover:bg-amber-500 text-white disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" />
            Save Multiplier
          </button>
        </form>

        {multipliers.length === 0 ? (
          <p className="text-xs text-gray-400 py-2">
            No custom role multipliers configured — everyone earns 1.0× base XP.
          </p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead className="bg-gray-900/70 uppercase tracking-wider text-gray-400 border-b border-gray-700">
                <tr>
                  <th className="py-2.5 px-3">Role</th>
                  <th className="py-2.5 px-3">Multiplier</th>
                  <th className="py-2.5 px-3">Updated</th>
                  <th className="py-2.5 px-3 text-right">Action</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-gray-700/70">
                {multipliers.map((m) => {
                  const meta = roleLookup.get(m.role_id);
                  const dotColor = m.role_color || roleHexColor(meta?.color) || '#6366f1';
                  return (
                    <tr key={m.role_id} className="hover:bg-gray-700/35">
                      <td className="py-2.5 px-3 font-medium text-white flex items-center gap-2">
                        <span
                          className="h-2.5 w-2.5 rounded-full shrink-0"
                          style={{ backgroundColor: dotColor }}
                        />
                        @{m.role_name}
                      </td>
                      <td className="py-2.5 px-3 font-bold text-amber-300">
                        {Number(m.multiplier).toFixed(2)}×
                      </td>
                      <td className="py-2.5 px-3 text-gray-400">
                        <TimeDisplay value={m.updated_at} />
                      </td>
                      <td className="py-2.5 px-3 text-right">
                        <button
                          type="button"
                          disabled={multBusy}
                          onClick={() => handleDeleteMultiplier(m.role_id, m.role_name)}
                          className="inline-flex items-center gap-1 px-2 py-1 rounded bg-red-950/60 hover:bg-red-900/80 border border-red-800/70 text-red-200 disabled:opacity-40"
                        >
                          <TrashIcon className="h-3.5 w-3.5" />
                          Remove
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {/* Danger Zone: Two-Step Guild-Wide XP Reset */}
      <section className="rounded-xl bg-red-950/25 border border-red-800/60 p-5 space-y-4">
        <div className="flex items-start gap-2.5">
          <ShieldExclamationIcon className="h-5 w-5 text-red-400 shrink-0 mt-0.5" />
          <div>
            <h3 className="text-base font-semibold text-red-200">Danger Zone — Reset All Server XP</h3>
            <p className="text-xs text-red-200/80 mt-0.5">
              Resets every member back to 0 XP (Level 1) for a new season. Compensating negative entries are recorded in the immutable XP ledger and moderation log.
            </p>
          </div>
        </div>

        {!resetPreview ? (
          <button
            type="button"
            disabled={resetPreviewBusy}
            onClick={handlePreviewGuildReset}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            <ExclamationTriangleIcon className="h-4 w-4" />
            {resetPreviewBusy ? 'Calculating Impact...' : 'Step 1: Preview Server-Wide XP Reset'}
          </button>
        ) : (
          <div className="rounded-lg bg-gray-900/80 border border-red-700/70 p-4 space-y-3">
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 text-xs">
              <div>
                <p className="text-gray-400">Affected Members</p>
                <p className="text-lg font-bold text-white mt-0.5">
                  {formatNumber(resetPreview.affected_users)}
                </p>
              </div>
              <div>
                <p className="text-gray-400">Total XP to Clear</p>
                <p className="text-lg font-bold text-red-300 mt-0.5">
                  {formatNumber(resetPreview.total_xp)} XP
                </p>
              </div>
              <div>
                <p className="text-gray-400">Confirmation Token Expires</p>
                <p className="text-sm font-semibold text-amber-200 mt-1">
                  <TimeDisplay value={resetPreview.expires_at} />
                </p>
              </div>
            </div>
            <input
              type="text"
              maxLength={200}
              value={resetReason}
              onChange={(e) => setResetReason(e.target.value)}
              placeholder="Reason for audit log (e.g. Season 2 reset)"
              aria-label="Guild XP reset reason"
              className="w-full rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-xs text-white placeholder-gray-500"
            />
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={resetPreview.affected_users === 0}
                onClick={() => setConfirmGuildReset(true)}
                className="px-3.5 py-2 rounded-lg text-xs font-semibold bg-red-600 hover:bg-red-500 text-white disabled:opacity-40"
              >
                Step 2: Execute Guild XP Reset...
              </button>
              <button
                type="button"
                onClick={() => setResetPreview(null)}
                className="px-3 py-2 rounded-lg text-xs font-medium bg-gray-800 hover:bg-gray-700 text-gray-300 border border-gray-700"
              >
                Cancel
              </button>
            </div>
          </div>
        )}
      </section>

      <ConfirmDialog
        open={confirmGuildReset}
        variant="danger"
        title="Confirm Server-Wide XP Reset"
        description={`You are about to reset ${formatNumber(
          resetPreview?.affected_users || 0
        )} members (${formatNumber(
          resetPreview?.total_xp || 0
        )} total XP) back to Level 1 (0 XP). This action consumes your single-use confirmation token and cannot be undone automatically.`}
        confirmLabel="Reset All Server XP"
        busy={resetExecBusy}
        onConfirm={handleExecuteGuildReset}
        onCancel={() => setConfirmGuildReset(false)}
      />
    </div>
  );
}
