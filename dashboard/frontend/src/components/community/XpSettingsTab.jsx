import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  BoltIcon,
  ChatBubbleLeftIcon,
  ExclamationTriangleIcon,
  FolderIcon,
  MicrophoneIcon,
  NoSymbolIcon,
  PlusIcon,
  ShieldCheckIcon,
  ShieldExclamationIcon,
  SparklesIcon,
  SpeakerXMarkIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import {
  apiFetch,
  deleteXpLevelReward,
  getXpLevelRewards,
  isAbortError,
  saveXpLevelReward,
} from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';
import {
  CategoryPicker,
  ChannelPicker,
  RolePicker,
  isRoleManageableByBot,
} from '../pickers';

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

function serializeEditableXpState(settings, excludedRoleIds, excludedChannelIds, excludedCategoryIds) {
  if (!settings) return '';
  return JSON.stringify({
    message_xp_enabled: Boolean(settings.message_xp_enabled),
    message_xp_min: String(settings.message_xp_min ?? ''),
    message_xp_max: String(settings.message_xp_max ?? ''),
    message_cooldown_seconds: String(settings.message_cooldown_seconds ?? ''),
    message_min_length: String(settings.message_min_length ?? ''),
    message_daily_cap: String(settings.message_daily_cap ?? ''),
    voice_xp_enabled: Boolean(settings.voice_xp_enabled),
    voice_xp_per_interval: String(settings.voice_xp_per_interval ?? ''),
    voice_interval_minutes: String(settings.voice_interval_minutes ?? ''),
    voice_daily_cap: String(settings.voice_daily_cap ?? ''),
    voice_min_channel_members: String(settings.voice_min_channel_members ?? ''),
    reaction_xp_enabled: Boolean(settings.reaction_xp_enabled),
    reaction_xp_min: String(settings.reaction_xp_min ?? ''),
    reaction_xp_max: String(settings.reaction_xp_max ?? ''),
    reaction_cooldown_seconds: String(settings.reaction_cooldown_seconds ?? ''),
    reaction_daily_cap: String(settings.reaction_daily_cap ?? ''),
    admin_daily_award_cap: String(settings.admin_daily_award_cap ?? ''),
    excluded_role_ids: excludedRoleIds || [],
    xp_excluded_channel_ids: excludedChannelIds || [],
    xp_excluded_category_ids: excludedCategoryIds || [],
  });
}

const INPUT_CLASS =
  'w-full rounded-lg bg-canvas border border-line px-2.5 py-1.5 text-sm font-mono tabular-nums text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent';

export default function XpSettingsTab({ refreshKey, onGuildResetDone, onDirtyChange }) {
  const toast = useToast();
  const { guildId, roles, botTopPosition } = useGuildMetadata();

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [saving, setSaving] = useState(false);

  // Settings form state
  const [form, setForm] = useState(null);
  const [excludedRoles, setExcludedRoles] = useState([]);
  const [multipliers, setMultipliers] = useState([]);

  // Channel & category XP exclusions (backed by GET/PUT /api/config)
  const [xpExcludedChannels, setXpExcludedChannels] = useState([]);
  const [xpExcludedCategories, setXpExcludedCategories] = useState([]);

  // Multiplier form state
  const [multRoleId, setMultRoleId] = useState('');
  const [multValue, setMultValue] = useState('1.5');
  const [multBusy, setMultBusy] = useState(false);

  // Level Role Rewards state
  const [levelRewards, setLevelRewards] = useState([]);
  const [rewardsUnavailable, setRewardsUnavailable] = useState(false);
  const [maxRewardLevel, setMaxRewardLevel] = useState(386);
  const [rewardLevel, setRewardLevel] = useState('5');
  const [rewardRoleId, setRewardRoleId] = useState('');
  const [rewardBonusCoins, setRewardBonusCoins] = useState('0');
  const [rewardBusy, setRewardBusy] = useState(false);

  // Two-step Guild XP Reset state
  const [resetPreview, setResetPreview] = useState(null);
  const [resetPreviewBusy, setResetPreviewBusy] = useState(false);
  const [resetReason, setResetReason] = useState('');
  const [confirmGuildReset, setConfirmGuildReset] = useState(false);
  const [resetExecBusy, setResetExecBusy] = useState(false);

  // Abortable loader & dirty-form protection across background refreshTick (FE-08)
  const loadGuard = useAbortableRequest();
  const hasHydratedRef = useRef(false);
  const savedBaselineRef = useRef('');
  const savedExcludedChannelsRef = useRef([]);
  const savedExcludedCategoriesRef = useRef([]);
  const isDirtyRef = useRef(false);
  const savingRef = useRef(false);

  const currentEditableJson = useMemo(
    () =>
      serializeEditableXpState(form, excludedRoles, xpExcludedChannels, xpExcludedCategories),
    [form, excludedRoles, xpExcludedChannels, xpExcludedCategories]
  );

  useEffect(() => {
    isDirtyRef.current = Boolean(
      hasHydratedRef.current &&
        savedBaselineRef.current &&
        currentEditableJson &&
        currentEditableJson !== savedBaselineRef.current
    );
    onDirtyChange?.(isDirtyRef.current);
  }, [currentEditableJson, onDirtyChange]);

  const loadSettings = useCallback(
    async ({ forceHydrate = false } = {}) => {
      if (savingRef.current) return;
      const { signal, isCurrent } = loadGuard.begin();
      const isInitial = !hasHydratedRef.current;
      if (isInitial || forceHydrate) {
        setLoading(true);
      }
      setError(null);
      try {
        const [res, cfg, rewardsRes] = await Promise.all([
          apiFetch('/api/xp/settings', { signal }),
          apiFetch('/api/config', { signal }),
          getXpLevelRewards({ signal }).catch(() => null),
        ]);
        if (!isCurrent()) return;
        if (!res?.settings || !cfg) throw new Error('XP settings were incomplete. Please retry.');
        setMultipliers(res.multipliers || []);
        const rewards = Array.isArray(rewardsRes) ? rewardsRes : rewardsRes?.rewards ?? rewardsRes?.level_rewards;
        setRewardsUnavailable(!Array.isArray(rewards));
        if (Array.isArray(rewards)) {
          if (typeof rewardsRes.max_level === 'number' && rewardsRes.max_level >= 2) {
            setMaxRewardLevel(rewardsRes.max_level);
          }
          setLevelRewards([...rewards].sort((a, b) => Number(a.level) - Number(b.level)));
        }

        const preserveDirty = !forceHydrate && hasHydratedRef.current && isDirtyRef.current;
        if (!preserveDirty) {
          const nextRoles = res.excluded_role_ids || [];
          const nextChannels = cfg.xp_excluded_channel_ids || [];
          const nextCategories = cfg.xp_excluded_category_ids || [];
          setForm(res.settings);
          setExcludedRoles(nextRoles);
          setXpExcludedChannels(nextChannels);
          setXpExcludedCategories(nextCategories);
          savedExcludedChannelsRef.current = nextChannels;
          savedExcludedCategoriesRef.current = nextCategories;
          savedBaselineRef.current = serializeEditableXpState(
            res.settings,
            nextRoles,
            nextChannels,
            nextCategories
          );
          hasHydratedRef.current = true;
          isDirtyRef.current = false;
        }
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (isInitial || forceHydrate) {
          setError(err.message);
        } else {
          toast.error(err.message);
        }
      } finally {
        if (isCurrent()) {
          setLoading(false);
        }
      }
    },
    [loadGuard, toast]
  );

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

  const updateField = (key, val) => {
    setForm((prev) => ({ ...prev, [key]: val }));
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    if (!form || saving) return;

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

    let engineSaved = false;
    try {
      loadGuard.abort();
      savingRef.current = true;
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
      const channelsChanged = !arraysEqual(xpExcludedChannels, savedExcludedChannelsRef.current);
      const categoriesChanged = !arraysEqual(xpExcludedCategories, savedExcludedCategoriesRef.current);
      const engineChanged = serializeEditableXpState(
        form, excludedRoles, savedExcludedChannelsRef.current, savedExcludedCategoriesRef.current
      ) !== savedBaselineRef.current;
      let savedSettings = form;
      let savedRoles = excludedRoles;
      if (engineChanged) {
        const res = await apiFetch('/api/xp/settings', {
          guildId,
          method: 'PUT',
          body: JSON.stringify(payload),
        });
        if (!res?.settings || !Array.isArray(res.excluded_role_ids)) {
          throw new Error('Could not confirm the saved XP settings. Refresh to check them.');
        }
        engineSaved = true;
        savedSettings = res.settings;
        savedRoles = res.excluded_role_ids;
        setForm(savedSettings);
        setExcludedRoles(savedRoles);
        // Retrying a partial save must not resend the already saved settings.
        savedBaselineRef.current = serializeEditableXpState(
          savedSettings, savedRoles, savedExcludedChannelsRef.current, savedExcludedCategoriesRef.current
        );
      }

      let nextCh = xpExcludedChannels;
      let nextCat = xpExcludedCategories;

      if (channelsChanged || categoriesChanged) {
        // The config API patches only supplied fields. Leave unrelated settings and
        // the other exclusion list alone if another admin changed them meanwhile.
        const updatedCfg = await apiFetch('/api/config', {
          guildId,
          method: 'PUT',
          body: JSON.stringify({
            ...(channelsChanged && { xp_excluded_channel_ids: xpExcludedChannels }),
            ...(categoriesChanged && { xp_excluded_category_ids: xpExcludedCategories }),
          }),
        });
        if (!Array.isArray(updatedCfg?.xp_excluded_channel_ids) || !Array.isArray(updatedCfg?.xp_excluded_category_ids)) {
          throw new Error('The server returned incomplete XP exclusions.');
        }
        nextCh = updatedCfg.xp_excluded_channel_ids;
        nextCat = updatedCfg.xp_excluded_category_ids;
        setXpExcludedChannels(nextCh);
        setXpExcludedCategories(nextCat);
      }

      savedExcludedChannelsRef.current = nextCh;
      savedExcludedCategoriesRef.current = nextCat;
      savedBaselineRef.current = serializeEditableXpState(
        savedSettings,
        savedRoles,
        nextCh,
        nextCat
      );
      isDirtyRef.current = false;
      onDirtyChange?.(false);

      toast.success('XP engine settings saved.');
    } catch (err) {
      toast.error(engineSaved
        ? `XP settings saved, but channel and category exclusions could not be confirmed. ${err.message}`
        : err.message);
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  const handleSaveLevelReward = async (e) => {
    e.preventDefault();
    const levelNum = Number(rewardLevel);
    const coinsNum = Number(rewardBonusCoins || 0);
    if (!Number.isInteger(levelNum) || levelNum < 2 || levelNum > maxRewardLevel) {
      toast.error(
        `Milestone level must be a whole number between 2 and ${formatNumber(maxRewardLevel)}.`
      );
      return;
    }
    if (!Number.isInteger(coinsNum) || coinsNum < 0 || coinsNum > 100000) {
      toast.error('Bonus coins must be a whole number between 0 and 100,000.');
      return;
    }
    if (!rewardRoleId) {
      toast.error('Select a reward role before saving a level milestone.');
      return;
    }
    try {
      setRewardBusy(true);
      const saved = await saveXpLevelReward({
        level: levelNum,
        role_id: rewardRoleId,
        bonus_coins: coinsNum,
      });
      const row = saved?.reward || saved || {
        level: levelNum,
        role_id: rewardRoleId,
        bonus_coins: coinsNum,
      };
      setLevelRewards((prev) => {
        const filtered = prev.filter((item) => Number(item.level) !== Number(row.level));
        return [...filtered, row].sort((a, b) => Number(a.level) - Number(b.level));
      });
      toast.success(`Saved Level ${levelNum} milestone reward.`);
      setRewardLevel(String(Math.min(maxRewardLevel, Math.max(2, levelNum + 5))));
      setRewardRoleId('');
      setRewardBonusCoins('0');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRewardBusy(false);
    }
  };

  const handleDeleteLevelReward = async (level) => {
    try {
      setRewardBusy(true);
      await deleteXpLevelReward(level);
      setLevelRewards((prev) => prev.filter((item) => Number(item.level) !== Number(level)));
      toast.success(`Removed Level ${level} milestone reward.`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRewardBusy(false);
    }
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
    return <div className="text-sm text-ink-muted py-8">Loading XP engine configuration...</div>;
  }

  if (error && !form) {
    return (
      <div
        role="alert"
        className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
      >
        <span>Couldn&apos;t load XP settings: {error}</span>
        <button
          type="button"
          onClick={() => loadSettings({ forceHydrate: true })}
          className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
        >
          Retry
        </button>
      </div>
    );
  }

  if (!form) return null;

  return (
    <div className="space-y-6">
      <form onSubmit={handleSaveSettings}>
        <fieldset disabled={saving} className="min-w-0 space-y-6">
        {/* Passive XP Channels: Message / Voice / Reaction in a unified hairline grid */}
        <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <div className="grid grid-cols-1 lg:grid-cols-3 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card">
            {/* Message XP */}
            <div className="p-5 space-y-3.5">
              <div className="flex items-center justify-between gap-2">
                <h2 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                  <ChatBubbleLeftIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                  Message XP
                </h2>
                <label className="inline-flex items-center gap-2 text-xs font-semibold text-ink-secondary cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={Boolean(form.message_xp_enabled)}
                    onChange={(e) => updateField('message_xp_enabled', e.target.checked)}
                    className="h-4 w-4 rounded border-line bg-card accent-accent"
                  />
                  Enabled
                </label>
              </div>
              <div className="grid grid-cols-2 gap-2.5 text-xs">
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Min XP</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={1000}
                    value={form.message_xp_min}
                    onChange={(e) => updateField('message_xp_min', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Max XP</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={1000}
                    value={form.message_xp_max}
                    onChange={(e) => updateField('message_xp_max', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Cooldown (sec)</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={5}
                    max={3600}
                    value={form.message_cooldown_seconds}
                    onChange={(e) => updateField('message_cooldown_seconds', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Min Chars</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={500}
                    value={form.message_min_length}
                    onChange={(e) => updateField('message_min_length', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="col-span-2 space-y-1">
                  <span className="text-ink-muted font-medium">UTC Daily Cap (0 = unlimited)</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={100000}
                    value={form.message_daily_cap}
                    onChange={(e) => updateField('message_daily_cap', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
              </div>
            </div>

            {/* Voice XP */}
            <div className="p-5 space-y-3.5">
              <div className="flex items-center justify-between gap-2">
                <h2 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                  <MicrophoneIcon className="h-4 w-4 text-sage-ink shrink-0" aria-hidden="true" />
                  Voice XP
                </h2>
                <label className="inline-flex items-center gap-2 text-xs font-semibold text-ink-secondary cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={Boolean(form.voice_xp_enabled)}
                    onChange={(e) => updateField('voice_xp_enabled', e.target.checked)}
                    className="h-4 w-4 rounded border-line bg-card accent-accent"
                  />
                  Enabled
                </label>
              </div>
              <div className="grid grid-cols-2 gap-2.5 text-xs">
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">XP / Interval</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={1000}
                    value={form.voice_xp_per_interval}
                    onChange={(e) => updateField('voice_xp_per_interval', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Interval (min)</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={1}
                    max={60}
                    value={form.voice_interval_minutes}
                    onChange={(e) => updateField('voice_interval_minutes', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="col-span-2 space-y-1">
                  <span className="text-ink-muted font-medium">Min Non-Bot Members in Channel</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={1}
                    max={50}
                    value={form.voice_min_channel_members}
                    onChange={(e) => updateField('voice_min_channel_members', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="col-span-2 space-y-1">
                  <span className="text-ink-muted font-medium">UTC Daily Cap (0 = unlimited)</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={100000}
                    value={form.voice_daily_cap}
                    onChange={(e) => updateField('voice_daily_cap', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
              </div>
              <p className="text-xs text-ink-muted">
                Automatically skips AFK channels, excluded channels/categories, and solo farming.
              </p>
            </div>

            {/* Reaction XP */}
            <div className="p-5 space-y-3.5">
              <div className="flex items-center justify-between gap-2">
                <h2 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                  <SparklesIcon className="h-4 w-4 text-ochre-ink shrink-0" aria-hidden="true" />
                  Reaction XP
                </h2>
                <label className="inline-flex items-center gap-2 text-xs font-semibold text-ink-secondary cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={Boolean(form.reaction_xp_enabled)}
                    onChange={(e) => updateField('reaction_xp_enabled', e.target.checked)}
                    className="h-4 w-4 rounded border-line bg-card accent-accent"
                  />
                  Enabled
                </label>
              </div>
              <div className="grid grid-cols-2 gap-2.5 text-xs">
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Min XP</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={500}
                    value={form.reaction_xp_min}
                    onChange={(e) => updateField('reaction_xp_min', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-ink-muted font-medium">Max XP</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={500}
                    value={form.reaction_xp_max}
                    onChange={(e) => updateField('reaction_xp_max', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="col-span-2 space-y-1">
                  <span className="text-ink-muted font-medium">Cooldown (sec)</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={5}
                    max={3600}
                    value={form.reaction_cooldown_seconds}
                    onChange={(e) => updateField('reaction_cooldown_seconds', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
                <label className="col-span-2 space-y-1">
                  <span className="text-ink-muted font-medium">UTC Daily Cap (0 = unlimited)</span>
                  <input
                    type="number"
                    required
                    step="1"
                    min={0}
                    max={100000}
                    value={form.reaction_daily_cap}
                    onChange={(e) => updateField('reaction_daily_cap', e.target.value)}
                    className={INPUT_CLASS}
                  />
                </label>
              </div>
              <p className="text-xs text-ink-muted">
                Self-reactions and reactions on bot messages are automatically ignored.
              </p>
            </div>
          </div>

          {/* Admin Safety Cap & Role Exclusions */}
          <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line bg-card">
            <div className="p-5 space-y-2.5">
              <h3 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                <ShieldCheckIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                Admin Daily Award Guardrail
              </h3>
              <p className="text-xs text-ink-muted">
                Caps total positive admin XP granted to any single member per UTC day (negative deductions and resets are always allowed).
              </p>
              <label className="block space-y-1 text-xs">
                <span className="text-ink-secondary font-medium">Max Admin Award XP / Member / UTC Day</span>
                <input
                  type="number"
                  required
                  step="1"
                  min={100}
                  max={1000000}
                  value={form.admin_daily_award_cap}
                  onChange={(e) => updateField('admin_daily_award_cap', e.target.value)}
                  className="w-56 rounded-lg bg-canvas border border-line px-3 py-1.5 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
                />
              </label>
            </div>

            <div className="p-5 space-y-2.5">
              <h3 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                <NoSymbolIcon className="h-4 w-4 text-ink-secondary shrink-0" aria-hidden="true" />
                Excluded Roles (No Passive XP)
              </h3>
              <p className="text-xs text-ink-muted">
                Members holding any role below will not earn Message, Voice, or Reaction XP.
              </p>
              <RolePicker
                ariaLabel="Select roles to exclude from passive XP"
                multiple
                allowCreate={false}
                filterMode="default"
                value={excludedRoles}
                onChange={setExcludedRoles}
                emptyLabel="Search and choose roles to exclude..."
                compact
              />
            </div>
          </div>

          {/* Channel & Category Exclusions */}
          <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line bg-card">
            <div className="p-5 space-y-2.5">
              <h3 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                <SpeakerXMarkIcon className="h-4 w-4 text-ink-secondary shrink-0" aria-hidden="true" />
                Excluded Channels (No Passive XP)
              </h3>
              <p className="text-xs text-ink-muted">
                Messages, voice sessions, and reactions in these channels will not grant XP.
              </p>
              <ChannelPicker
                ariaLabel="Select channels to exclude from passive XP"
                multiple
                kind="all"
                requiredPermissions={[]}
                allowCreate={false}
                value={xpExcludedChannels}
                onChange={setXpExcludedChannels}
                emptyLabel="Search and choose channels to exclude..."
                compact
              />
            </div>

            <div className="p-5 space-y-2.5">
              <h3 className="font-display text-sm font-bold text-ink inline-flex items-center gap-2">
                <FolderIcon className="h-4 w-4 text-ink-secondary shrink-0" aria-hidden="true" />
                Excluded Categories (No Passive XP)
              </h3>
              <p className="text-xs text-ink-muted">
                Every text, forum, and voice channel inside these categories will be excluded from passive XP.
              </p>
              <CategoryPicker
                ariaLabel="Select categories to exclude from passive XP"
                multiple
                allowCreate={false}
                value={xpExcludedCategories}
                onChange={setXpExcludedCategories}
                emptyLabel="Search and choose categories to exclude..."
                compact
              />
            </div>
          </div>

          <div className="bg-inset/35 px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
            <span className="text-xs text-ink-muted">
              Channel and category exclusions save with XP settings and stay synced with{' '}
              <code className="font-mono text-accent-ink">/xp exclude</code>.
            </span>
            <button
              type="submit"
              disabled={saving}
              className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
            >
              {saving ? 'Saving Settings...' : 'Save XP Engine Settings'}
            </button>
          </div>
        </section>
        </fieldset>
      </form>

      {/* Level Role & Coin Milestone Rewards */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4 space-y-4">
          <div className="flex items-center gap-2.5">
            <SparklesIcon className="h-5 w-5 text-accent-ink shrink-0" aria-hidden="true" />
            <div>
              <h2 className="font-display text-base font-bold text-ink">
                Level Milestone Role &amp; Coin Rewards
              </h2>
              <p className="text-xs text-ink-muted">
                Automatically grant a cosmetic Discord role (and optional bonus Tomato Coins) when
                members cross a level milestone. Need a new milestone role? Create it right inside
                the picker.
              </p>
            </div>
          </div>

          <form onSubmit={handleSaveLevelReward} className="grid grid-cols-1 sm:grid-cols-12 gap-2.5 items-end">
            <label className="sm:col-span-2 space-y-1 text-xs">
              <span className="text-ink-muted font-medium">
                Level (2-{formatNumber(maxRewardLevel)})
              </span>
              <input
                type="number"
                required
                min={2}
                max={maxRewardLevel}
                value={rewardLevel}
                onChange={(e) => setRewardLevel(e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </label>
            <div className="sm:col-span-5">
              <RolePicker
                id="xp-level-reward-role"
                label="Reward Role"
                value={rewardRoleId}
                onChange={setRewardRoleId}
                filterMode="cosmetic"
                mustBeManageable
                preset="level_reward"
                emptyLabel="Choose a reward role..."
                compact
              />
            </div>
            <label className="sm:col-span-3 space-y-1 text-xs">
              <span className="text-ink-muted font-medium">Bonus Coins (Optional)</span>
              <input
                type="number"
                min={0}
                max={100000}
                value={rewardBonusCoins}
                onChange={(e) => setRewardBonusCoins(e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </label>
            <div className="sm:col-span-2">
              <button
                type="submit"
                disabled={rewardsUnavailable || rewardBusy || !rewardRoleId}
                className="wlm-pressable w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                <PlusIcon className="h-4 w-4" aria-hidden="true" />
                Save Reward
              </button>
            </div>
          </form>
        </div>

        <div className="bg-card overflow-x-auto">
          {rewardsUnavailable ? (
            <div role="alert" className="flex flex-wrap items-center justify-between gap-2 bg-clay-bg px-5 py-4 text-sm text-clay-ink">
              <span>Couldn&apos;t check existing level rewards.</span>
              <button type="button" className="wlm-pressable font-semibold underline" onClick={() => loadSettings()}>Retry rewards</button>
            </div>
          ) : levelRewards.length === 0 ? (
            <p className="px-5 py-6 text-xs text-ink-muted">
              No level milestone rewards configured yet. Add one above to award roles and optional
              bonus coins as members level up.
            </p>
          ) : (
            <table className="w-full text-left text-xs">
              <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                <tr>
                  <th className="py-2.5 px-4">Milestone</th>
                  <th className="py-2.5 px-4">Discord Role</th>
                  <th className="py-2.5 px-4">Bonus Coins</th>
                  <th className="py-2.5 px-4 text-right">Action</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {levelRewards.map((item) => {
                  const roleMeta = item.role_id ? roleLookup.get(String(item.role_id)) : null;
                  const roleColor =
                    item.role_color || roleHexColor(roleMeta?.color) || 'var(--accent)';
                  const unmanageable =
                    roleMeta && !isRoleManageableByBot(roleMeta, botTopPosition);
                  return (
                    <tr key={item.level} className="hover:bg-hover/60 transition-colors">
                      <td className="py-2.5 px-4 font-mono font-bold text-ink tabular-nums">
                        Level {item.level}
                      </td>
                      <td className="py-2.5 px-4 text-ink">
                        {item.role_id ? (
                          <span className="inline-flex items-center gap-2 flex-wrap">
                            <span
                              className="h-2.5 w-2.5 rounded-full shrink-0"
                              style={{ backgroundColor: roleColor }}
                              aria-hidden="true"
                            />
                            <span className="font-semibold">
                              @{item.role_name || roleMeta?.name || item.role_id}
                            </span>
                            {unmanageable && (
                              <span className="px-1.5 py-0.5 rounded font-mono text-[10px] bg-ochre-bg text-ochre-ink border border-ochre-border">
                                Above bot role
                              </span>
                            )}
                          </span>
                        ) : (
                          <span className="text-ink-muted">None</span>
                        )}
                      </td>
                      <td className="py-2.5 px-4 font-mono tabular-nums text-ink-secondary">
                        {Number(item.bonus_coins || 0) > 0
                          ? `+${formatNumber(item.bonus_coins)} coins`
                          : '0'}
                      </td>
                      <td className="py-2.5 px-4 text-right">
                        <button
                          type="button"
                          disabled={rewardBusy}
                          onClick={() => handleDeleteLevelReward(item.level)}
                          className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-clay-bg hover:opacity-90 border border-clay-border text-clay-ink font-semibold disabled:opacity-40"
                        >
                          <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Remove
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </section>

      {/* Role XP Multipliers */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4 space-y-4">
          <div className="flex items-center gap-2.5">
            <BoltIcon className="h-5 w-5 text-ochre-ink shrink-0" aria-hidden="true" />
            <div>
              <h2 className="font-display text-base font-bold text-ink">Per-Role XP Multipliers</h2>
              <p className="text-xs text-ink-muted">
                Boost or dampen passive XP for specific roles (0.1x to 10.0x). When a member holds multiple roles, the highest multiplier wins.
              </p>
            </div>
          </div>

          <form onSubmit={handleUpsertMultiplier} className="flex flex-wrap items-end gap-2.5">
            <div className="flex-1 min-w-[220px]">
              <RolePicker
                id="xp-mult-role"
                label="Server Role"
                value={multRoleId}
                onChange={setMultRoleId}
                filterMode="default"
                preset="custom"
                emptyLabel="Choose a role..."
                compact
              />
            </div>
            <label className="w-40 space-y-1 text-xs">
              <span className="text-ink-muted font-medium">Multiplier (0.1-10.0)</span>
              <input
                type="number"
                required
                step="0.05"
                min={0.1}
                max={10.0}
                value={multValue}
                onChange={(e) => setMultValue(e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </label>
            <button
              type="submit"
              disabled={multBusy || !multRoleId}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent disabled:opacity-40"
            >
              <PlusIcon className="h-4 w-4" aria-hidden="true" />
              Save Multiplier
            </button>
          </form>
        </div>

        <div className="bg-card overflow-x-auto">
          {multipliers.length === 0 ? (
            <p className="px-5 py-6 text-xs text-ink-muted">
              No custom role multipliers configured. Everyone earns 1.0x base XP.
            </p>
          ) : (
            <table className="w-full text-left text-xs">
              <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                <tr>
                  <th className="py-2.5 px-4">Role</th>
                  <th className="py-2.5 px-4">Multiplier</th>
                  <th className="py-2.5 px-4">Updated</th>
                  <th className="py-2.5 px-4 text-right">Action</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {multipliers.map((m) => {
                  const meta = roleLookup.get(m.role_id);
                  const dotColor = m.role_color || roleHexColor(meta?.color) || 'var(--accent)';
                  return (
                    <tr key={m.role_id} className="hover:bg-hover/60 transition-colors">
                      <td className="py-2.5 px-4 font-semibold text-ink">
                        <span className="inline-flex items-center gap-2">
                          <span
                            className="h-2.5 w-2.5 rounded-full shrink-0"
                            style={{ backgroundColor: dotColor }}
                            aria-hidden="true"
                          />
                          @{m.role_name}
                        </span>
                      </td>
                      <td className="py-2.5 px-4 font-mono font-bold text-ochre-ink tabular-nums">
                        {Number(m.multiplier).toFixed(2)}x
                      </td>
                      <td className="py-2.5 px-4 text-ink-muted">
                        <TimeDisplay value={m.updated_at} />
                      </td>
                      <td className="py-2.5 px-4 text-right">
                        <button
                          type="button"
                          disabled={multBusy}
                          onClick={() => handleDeleteMultiplier(m.role_id, m.role_name)}
                          className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-clay-bg hover:opacity-90 border border-clay-border text-clay-ink font-semibold disabled:opacity-40"
                        >
                          <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Remove
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </section>

      {/* Danger Zone: Two-Step Guild-Wide XP Reset */}
      <section className="rounded-xl bg-clay-bg/45 border border-clay-border overflow-hidden divide-y divide-clay-border">
        <div className="p-5 flex items-start gap-2.5">
          <ShieldExclamationIcon className="h-5 w-5 text-clay-ink shrink-0 mt-0.5" aria-hidden="true" />
          <div>
            <h2 className="font-display text-base font-bold text-clay-ink">
              Danger Zone: Reset All Server XP
            </h2>
            <p className="text-xs text-ink-secondary mt-0.5">
              Resets every member back to 0 XP (Level 1) for a new season. The reset is recorded in the XP history and moderation log.
            </p>
          </div>
        </div>

        {!resetPreview ? (
          <div className="bg-card px-5 py-4">
            <button
              type="button"
              disabled={resetPreviewBusy}
              onClick={handlePreviewGuildReset}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
            >
              <ExclamationTriangleIcon className="h-4 w-4" aria-hidden="true" />
              {resetPreviewBusy ? 'Calculating Impact...' : 'Step 1: Preview Server-Wide XP Reset'}
            </button>
          </div>
        ) : (
          <div className="bg-card divide-y divide-line">
            <div className="grid grid-cols-1 sm:grid-cols-3 divide-y sm:divide-y-0 sm:divide-x divide-line bg-inset/25">
              <div className="px-5 py-3.5">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Affected Members
                </p>
                <p className="font-mono text-xl font-bold text-ink mt-1 tabular-nums">
                  {formatNumber(resetPreview.affected_users)}
                </p>
              </div>
              <div className="px-5 py-3.5">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Total XP to Clear
                </p>
                <p className="font-mono text-xl font-bold text-clay-ink mt-1 tabular-nums">
                  {formatNumber(resetPreview.total_xp)} XP
                </p>
              </div>
              <div className="px-5 py-3.5">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Confirmation Token Expires
                </p>
                <p className="text-sm font-semibold text-ochre-ink mt-1.5">
                  <TimeDisplay value={resetPreview.expires_at} />
                </p>
              </div>
            </div>
            <div className="p-5 space-y-3">
              <input
                type="text"
                maxLength={200}
                value={resetReason}
                onChange={(e) => setResetReason(e.target.value)}
                placeholder="Reason for audit log (e.g. Season 2 reset)"
                aria-label="Guild XP reset reason"
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
              />
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  disabled={resetPreview.affected_users === 0}
                  onClick={() => setConfirmGuildReset(true)}
                  className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                >
                  Step 2: Execute Guild XP Reset...
                </button>
                <button
                  type="button"
                  onClick={() => setResetPreview(null)}
                  className="wlm-pressable px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                >
                  Cancel
                </button>
              </div>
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
