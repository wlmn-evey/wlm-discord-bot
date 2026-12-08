import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowsRightLeftIcon,
  BoltIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  InformationCircleIcon,
  MagnifyingGlassIcon,
  NoSymbolIcon,
  PlusIcon,
  ShieldExclamationIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useToast } from '../../context/ToastContext';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { formatNumber } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';
import TimeDisplay from '../TimeDisplay';

const PAGE_SIZE = 50;

const DURATION_PRESETS = [
  { label: '6h', hours: 6 },
  { label: '12h', hours: 12 },
  { label: '24h', hours: 24 },
  { label: '72h', hours: 72 },
  { label: '7d', hours: 168 },
];

const DEFAULT_SETTINGS = {
  daily_flag_cap: 5,
  velocity_escalation_enabled: true,
  velocity_window_minutes: 10,
  velocity_threshold: 3,
  velocity_distinct_reporters_min: 2,
  velocity_cooldown_minutes: 15,
  repeat_pattern_enabled: true,
  burst_window_minutes: 30,
  burst_threshold: 3,
  cross_channel_window_minutes: 60,
  cross_channel_threshold: 3,
  false_alarm_window_days: 14,
  false_alarm_threshold: 3,
  pattern_alert_cooldown_minutes: 60,
  auto_restrict_enabled: true,
  auto_restrict_false_alarm_threshold: 5,
  auto_restrict_burst_threshold: 5,
  auto_restrict_duration_hours: 24,
  default_manual_restriction_hours: 24,
  dm_on_restriction_change: true,
};

const SOURCE_META = {
  manual: {
    label: 'Manual',
    badgeClass: 'bg-accent-soft text-accent-ink border-accent-border',
  },
  auto_false_alarm: {
    label: 'Auto: False Alarms',
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
  auto_burst: {
    label: 'Auto: Burst',
    badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
  },
};

const EVENT_TYPE_META = {
  channel_velocity_escalation: {
    label: 'Velocity Escalation',
    icon: BoltIcon,
    badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
  },
  member_burst_pattern: {
    label: 'Flagging Burst',
    icon: ExclamationTriangleIcon,
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
  member_cross_channel_pattern: {
    label: 'Cross-Channel',
    icon: ArrowsRightLeftIcon,
    badgeClass: 'bg-sky-bg text-sky-ink border-sky-border',
  },
  member_false_alarm_pattern: {
    label: 'Repeat False Alarms',
    icon: ShieldExclamationIcon,
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
};

function RestrictFlagModal({
  open,
  busy,
  initialMember,
  defaultHours,
  defaultDm,
  onSubmit,
  onCancel,
}) {
  const [search, setSearch] = useState('');
  const [matches, setMatches] = useState([]);
  const [selectedMember, setSelectedMember] = useState(null);
  const [durationHours, setDurationHours] = useState(String(defaultHours || 24));
  const [reason, setReason] = useState('');
  const [dmUser, setDmUser] = useState(Boolean(defaultDm));
  const searchGuard = useAbortableRequest();

  useEffect(() => {
    if (open) {
      setSelectedMember(initialMember || null);
      setSearch('');
      setMatches([]);
      setDurationHours(String(defaultHours || 24));
      setReason('');
      setDmUser(Boolean(defaultDm));
    }
  }, [open, initialMember, defaultHours, defaultDm]);

  useEffect(() => {
    if (!open || !search.trim() || selectedMember) {
      searchGuard.abort();
      setMatches([]);
      return undefined;
    }
    const timer = window.setTimeout(async () => {
      const { signal, isCurrent } = searchGuard.begin();
      try {
        const res = await apiFetch(
          `/api/members?q=${encodeURIComponent(search.trim())}&limit=8`,
          { signal }
        );
        if (isCurrent()) setMatches(res.members || []);
      } catch (err) {
        if (!isAbortError(err) && isCurrent()) setMatches([]);
      }
    }, 200);
    return () => {
      window.clearTimeout(timer);
      searchGuard.abort();
    };
  }, [open, search, selectedMember, searchGuard]);

  const parsedHours = Number.parseInt(durationHours, 10);
  const hoursValid = Number.isFinite(parsedHours) && parsedHours >= 1 && parsedHours <= 720;
  const trimmedSearch = search.trim();
  const manualSnowflake = !selectedMember && /^\d{15,22}$/.test(trimmedSearch) ? trimmedSearch : null;
  const resolvedUserId = selectedMember?.id || manualSnowflake;
  const resolvedDisplayName =
    selectedMember?.display_name || (manualSnowflake ? `User ${manualSnowflake}` : '');
  const canConfirm = Boolean(resolvedUserId) && hoursValid && reason.trim().length >= 3;

  return (
    <ConfirmDialog
      open={open}
      variant="danger"
      title="Restrict Safety Flag Access"
      description="Temporarily pauses /yellow and /red channel flags for this member. They can still contact staff privately with /ask-a-mod open."
      confirmLabel="Apply Restriction"
      busy={busy}
      confirmDisabled={!canConfirm}
      onConfirm={() =>
        onSubmit({
          user_id: resolvedUserId,
          display_name: resolvedDisplayName,
          duration_hours: parsedHours,
          reason: reason.trim(),
          dm_user: dmUser,
        })
      }
      onCancel={onCancel}
    >
      <div className="space-y-3.5">
        <div>
          <label
            htmlFor="restrict-member-search"
            className="block text-xs font-medium text-ink-secondary mb-1"
          >
            Member or Discord User ID
          </label>
          {selectedMember ? (
            <div className="flex items-center justify-between rounded-xl bg-accent-soft/60 border border-accent-border px-3 py-2 text-sm">
              <div className="flex items-center gap-2 min-w-0">
                {selectedMember.avatar_url && (
                  <img
                    src={selectedMember.avatar_url}
                    alt={selectedMember.display_name}
                    className="h-6 w-6 rounded-full border border-line"
                  />
                )}
                <span className="text-ink font-medium truncate">{selectedMember.display_name}</span>
                {selectedMember.username && (
                  <span className="font-mono text-xs text-ink-muted">
                    @{selectedMember.username}
                  </span>
                )}
              </div>
              <button
                type="button"
                onClick={() => setSelectedMember(null)}
                className="text-xs font-semibold text-accent-ink hover:underline ml-2 shrink-0"
              >
                Change
              </button>
            </div>
          ) : (
            <div className="space-y-1.5">
              <input
                id="restrict-member-search"
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="Search by nickname, username, or paste a User ID..."
                className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
              />
              {matches.length > 0 && (
                <div className="max-h-40 overflow-y-auto rounded-xl bg-card border border-line divide-y divide-line">
                  {matches.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => setSelectedMember(m)}
                      className="w-full px-3 py-2 text-left hover:bg-hover flex items-center gap-2 text-xs transition-colors"
                    >
                      {m.avatar_url && (
                        <img
                          src={m.avatar_url}
                          alt={m.display_name}
                          className="h-5 w-5 rounded-full border border-line"
                        />
                      )}
                      <span className="text-ink font-medium truncate">{m.display_name}</span>
                      <span className="font-mono text-ink-muted">@{m.username}</span>
                    </button>
                  ))}
                </div>
              )}
              {manualSnowflake && (
                <p className="text-[11px] font-mono text-accent-ink">
                  Using Discord User ID {manualSnowflake} directly.
                </p>
              )}
            </div>
          )}
        </div>

        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <label
              htmlFor="restrict-duration-hours"
              className="block text-xs font-medium text-ink-secondary"
            >
              Duration (1 to 720 hours)
            </label>
            <span className="font-mono text-[11px] text-ink-muted tabular-nums">
              {hoursValid ? `${parsedHours}h` : 'Invalid hours'}
            </span>
          </div>
          <div className="flex flex-wrap gap-1.5" role="group" aria-label="Duration presets">
            {DURATION_PRESETS.map((preset) => {
              const selected = parsedHours === preset.hours;
              return (
                <button
                  key={preset.hours}
                  type="button"
                  aria-pressed={selected}
                  onClick={() => setDurationHours(String(preset.hours))}
                  className={`wlm-pressable px-2.5 py-1 rounded-lg text-xs font-mono font-semibold border transition-colors ${
                    selected
                      ? 'bg-accent-soft border-accent text-accent-ink'
                      : 'bg-inset border-line text-ink-secondary hover:text-ink hover:bg-hover'
                  }`}
                >
                  {preset.label}
                </button>
              );
            })}
            <input
              id="restrict-duration-hours"
              type="number"
              min={1}
              max={720}
              value={durationHours}
              onChange={(e) => setDurationHours(e.target.value)}
              className="w-24 rounded-lg bg-inset border border-line px-2.5 py-1 text-xs font-mono tabular-nums text-ink"
            />
          </div>
        </div>

        <div>
          <label
            htmlFor="restrict-reason-box"
            className="block text-xs font-medium text-ink-secondary mb-1"
          >
            Member-Facing Reason
          </label>
          <textarea
            id="restrict-reason-box"
            rows={3}
            maxLength={450}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            placeholder="Explain clearly why channel flag access is temporarily paused..."
            className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
        </div>

        <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
          <input
            type="checkbox"
            checked={dmUser}
            onChange={(e) => setDmUser(e.target.checked)}
            className="rounded border-line-strong bg-card accent-accent"
          />
          Send the member a DM explaining the pause and /ask-a-mod open fallback
        </label>
      </div>
    </ConfirmDialog>
  );
}

function NumberSettingField({ id, label, value, min, max, disabled, onChange, helper }) {
  return (
    <div className="space-y-1">
      <label htmlFor={id} className="block text-xs font-semibold text-ink">
        {label}
      </label>
      <input
        id={id}
        type="number"
        required
        min={min}
        max={max}
        disabled={disabled}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="w-full rounded-lg bg-card border border-line focus:border-accent px-3 py-1.5 text-sm font-mono tabular-nums text-ink disabled:opacity-60 disabled:bg-inset"
      />
      {helper && <p className="text-[11px] text-ink-muted leading-relaxed">{helper}</p>}
    </div>
  );
}

export function FlagAbuseTab({ user, onOpenDossier, onRestrictionsChanged, refreshTick = 0 }) {
  const toast = useToast();
  const isAdmin = Boolean(user?.capabilities?.is_admin);

  const [restrictionStatus, setRestrictionStatus] = useState('active');
  const [restrictionSearch, setRestrictionSearch] = useState('');
  const [restrictionsOffset, setRestrictionsOffset] = useState(0);
  const [restrictionsData, setRestrictionsData] = useState(null);

  const [eventTypeFilter, setEventTypeFilter] = useState('');
  const [eventsOffset, setEventsOffset] = useState(0);
  const [eventsData, setEventsData] = useState(null);

  const [savedSettings, setSavedSettings] = useState(null);
  const [settingsForm, setSettingsForm] = useState(DEFAULT_SETTINGS);
  const [savingSettings, setSavingSettings] = useState(false);

  const [restrictModalOpen, setRestrictModalOpen] = useState(false);
  const [restrictInitialMember, setRestrictInitialMember] = useState(null);
  const [liftTarget, setLiftTarget] = useState(null);
  const [liftReason, setLiftReason] = useState('');
  const [liftDmUser, setLiftDmUser] = useState(true);
  const [actionBusy, setActionBusy] = useState(false);

  const settingsGuard = useAbortableRequest();
  const restrictionsGuard = useAbortableRequest();
  const eventsGuard = useAbortableRequest();

  const isSettingsDirty = useMemo(() => {
    if (!savedSettings) return false;
    return Object.keys(DEFAULT_SETTINGS).some(
      (key) => settingsForm[key] !== savedSettings[key]
    );
  }, [settingsForm, savedSettings]);
  const isSettingsDirtyRef = useRef(false);
  isSettingsDirtyRef.current = isSettingsDirty;

  const loadSettings = useCallback(async () => {
    const { signal, isCurrent } = settingsGuard.begin();
    const res = await apiFetch('/api/flags/abuse/settings', { signal });
    if (!isCurrent()) return;
    setSavedSettings(res);
    if (!isSettingsDirtyRef.current) {
      setSettingsForm(res);
    }
  }, [settingsGuard]);

  const loadRestrictions = useCallback(async () => {
    const { signal, isCurrent } = restrictionsGuard.begin();
    const params = new URLSearchParams({
      status: restrictionStatus,
      limit: String(PAGE_SIZE),
      offset: String(restrictionsOffset),
    });
    const res = await apiFetch(`/api/flags/abuse/restrictions?${params.toString()}`, { signal });
    if (!isCurrent()) return;
    setRestrictionsData(res);
    const total = res.total_count ?? res.restrictions?.length ?? 0;
    if (restrictionsOffset > 0 && restrictionsOffset >= total) {
      setRestrictionsOffset(
        Math.max(0, Math.floor(Math.max(total - 1, 0) / PAGE_SIZE) * PAGE_SIZE)
      );
    }
    if (typeof res.active_count === 'number') {
      onRestrictionsChanged?.(res.active_count);
    }
  }, [restrictionStatus, restrictionsOffset, onRestrictionsChanged, restrictionsGuard]);

  const loadEvents = useCallback(async () => {
    const { signal, isCurrent } = eventsGuard.begin();
    const params = new URLSearchParams({
      limit: String(PAGE_SIZE),
      offset: String(eventsOffset),
    });
    if (eventTypeFilter) params.set('event_type', eventTypeFilter);
    const res = await apiFetch(`/api/flags/abuse/events?${params.toString()}`, { signal });
    if (!isCurrent()) return;
    setEventsData(res);
    const total = res.total_count ?? res.events?.length ?? 0;
    if (eventsOffset > 0 && eventsOffset >= total) {
      setEventsOffset(Math.max(0, Math.floor(Math.max(total - 1, 0) / PAGE_SIZE) * PAGE_SIZE));
    }
  }, [eventTypeFilter, eventsOffset, eventsGuard]);

  useEffect(() => {
    loadSettings().catch((err) => {
      if (!isAbortError(err)) {
        toast.error(err.message || 'Could not load flag abuse policy settings.');
      }
    });
  }, [loadSettings, refreshTick, toast]);

  useEffect(() => {
    loadRestrictions().catch((err) => {
      if (!isAbortError(err)) {
        toast.error(err.message || 'Could not load flag restrictions.');
      }
    });
  }, [loadRestrictions, refreshTick, toast]);

  useEffect(() => {
    loadEvents().catch((err) => {
      if (!isAbortError(err)) {
        toast.error(err.message || 'Could not load abuse signal history.');
      }
    });
  }, [loadEvents, refreshTick, toast]);

  const visibleRestrictions = useMemo(() => {
    const rows = restrictionsData?.restrictions || [];
    const q = restrictionSearch.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter(
      (r) =>
        String(r.user_name || '').toLowerCase().includes(q) ||
        String(r.user_id || '').includes(q) ||
        String(r.reason || '').toLowerCase().includes(q)
    );
  }, [restrictionsData, restrictionSearch]);

  const handleOpenRestrictModal = (prefillMember = null) => {
    setRestrictInitialMember(prefillMember);
    setRestrictModalOpen(true);
  };

  const handleImposeRestriction = async (payload) => {
    try {
      setActionBusy(true);
      const res = await apiFetch('/api/flags/abuse/restrictions', {
        method: 'POST',
        body: JSON.stringify({
          user_id: payload.user_id,
          duration_hours: payload.duration_hours,
          reason: payload.reason,
          dm_user: payload.dm_user,
        }),
      });
      toast.success(
        `Restricted safety flags for ${payload.display_name} for ${payload.duration_hours}h.`
      );
      setRestrictModalOpen(false);
      setRestrictInitialMember(null);
      if (typeof res.active_count === 'number') {
        onRestrictionsChanged?.(res.active_count);
      }
      await loadRestrictions();
    } catch (err) {
      toast.error(err.message || 'Could not apply safety flag restriction.');
    } finally {
      setActionBusy(false);
    }
  };

  const handleOpenLiftDialog = (row) => {
    setLiftTarget(row);
    setLiftReason('');
    setLiftDmUser(Boolean(savedSettings?.dm_on_restriction_change ?? true));
  };

  const handleConfirmLift = async () => {
    if (!liftTarget) return;
    try {
      setActionBusy(true);
      const res = await apiFetch(
        `/api/flags/abuse/restrictions/${encodeURIComponent(liftTarget.user_id)}`,
        {
          method: 'DELETE',
          body: JSON.stringify({
            reason: liftReason.trim() || undefined,
            dm_user: liftDmUser,
          }),
        }
      );
      toast.success(`Restored safety flag access for ${liftTarget.user_name}.`);
      setLiftTarget(null);
      setLiftReason('');
      if (typeof res.active_count === 'number') {
        onRestrictionsChanged?.(res.active_count);
      }
      await loadRestrictions();
    } catch (err) {
      toast.error(err.message || 'Could not lift flag restriction.');
    } finally {
      setActionBusy(false);
    }
  };

  const updateNumberField = (key, raw) => {
    setSettingsForm((prev) => ({
      ...prev,
      [key]: raw === '' ? '' : Number.parseInt(raw, 10),
    }));
  };

  const updateBoolField = (key, checked) => {
    setSettingsForm((prev) => ({ ...prev, [key]: checked }));
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    if (!isAdmin || savingSettings) return;
    try {
      setSavingSettings(true);
      const payload = {
        daily_flag_cap: Number(settingsForm.daily_flag_cap),
        velocity_escalation_enabled: Boolean(settingsForm.velocity_escalation_enabled),
        velocity_window_minutes: Number(settingsForm.velocity_window_minutes),
        velocity_threshold: Number(settingsForm.velocity_threshold),
        velocity_distinct_reporters_min: Number(settingsForm.velocity_distinct_reporters_min),
        velocity_cooldown_minutes: Number(settingsForm.velocity_cooldown_minutes),
        repeat_pattern_enabled: Boolean(settingsForm.repeat_pattern_enabled),
        burst_window_minutes: Number(settingsForm.burst_window_minutes),
        burst_threshold: Number(settingsForm.burst_threshold),
        cross_channel_window_minutes: Number(settingsForm.cross_channel_window_minutes),
        cross_channel_threshold: Number(settingsForm.cross_channel_threshold),
        false_alarm_window_days: Number(settingsForm.false_alarm_window_days),
        false_alarm_threshold: Number(settingsForm.false_alarm_threshold),
        pattern_alert_cooldown_minutes: Number(settingsForm.pattern_alert_cooldown_minutes),
        auto_restrict_enabled: Boolean(settingsForm.auto_restrict_enabled),
        auto_restrict_false_alarm_threshold: Number(
          settingsForm.auto_restrict_false_alarm_threshold
        ),
        auto_restrict_burst_threshold: Number(settingsForm.auto_restrict_burst_threshold),
        auto_restrict_duration_hours: Number(settingsForm.auto_restrict_duration_hours),
        default_manual_restriction_hours: Number(settingsForm.default_manual_restriction_hours),
        dm_on_restriction_change: Boolean(settingsForm.dm_on_restriction_change),
      };
      const updated = await apiFetch('/api/flags/abuse/settings', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setSavedSettings(updated);
      setSettingsForm(updated);
      toast.success('Saved safety flag abuse control policy.');
    } catch (err) {
      toast.error(err.message || 'Could not save safety flag abuse settings.');
    } finally {
      setSavingSettings(false);
    }
  };

  const handleResetSettings = () => {
    if (savedSettings) {
      setSettingsForm(savedSettings);
    } else {
      setSettingsForm(DEFAULT_SETTINGS);
    }
  };

  return (
    <div className="divide-y divide-line bg-card">
      {/* Section 1: Active & Historical Flag Restrictions */}
      <section aria-labelledby="flag-restrictions-heading" className="divide-y divide-line">
        <div className="px-4 sm:px-5 py-4 flex flex-wrap items-center justify-between gap-3 bg-card">
          <div>
            <h2
              id="flag-restrictions-heading"
              className="font-display text-lg font-bold text-ink"
            >
              Active &amp; Historical Flag Restrictions
            </h2>
            <p className="text-xs text-ink-secondary mt-0.5">
              Restricted members cannot post /yellow or /red flags until expiry, and can always reach staff via /ask-a-mod open.
            </p>
          </div>
          <button
            type="button"
            onClick={() => handleOpenRestrictModal(null)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
          >
            <PlusIcon className="h-4 w-4" aria-hidden="true" />
            Restrict Member
          </button>
        </div>

        <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-2.5">
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Restriction status filter">
            {[
              { id: 'active', label: 'Active' },
              { id: 'lifted', label: 'Lifted / Expired' },
              { id: 'all', label: 'All' },
            ].map((opt) => (
              <button
                key={opt.id}
                type="button"
                aria-pressed={restrictionStatus === opt.id}
                onClick={() => {
                  setRestrictionStatus(opt.id);
                  setRestrictionsOffset(0);
                }}
                className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                  restrictionStatus === opt.id
                    ? 'bg-accent-soft border-accent text-accent-ink'
                    : 'bg-card border-line text-ink-secondary hover:text-ink hover:bg-hover'
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
          <div className="relative w-full sm:w-64">
            <MagnifyingGlassIcon
              className="h-4 w-4 text-ink-muted absolute left-2.5 top-2.5"
              aria-hidden="true"
            />
            <input
              type="text"
              value={restrictionSearch}
              onChange={(e) => setRestrictionSearch(e.target.value)}
              aria-label="Search flag restrictions"
              placeholder="Filter member or reason..."
              className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-card border border-line text-xs text-ink placeholder:text-ink-muted"
            />
          </div>
        </div>

        <div className="overflow-x-auto bg-card">
          {!restrictionsData ? (
            <p className="p-6 text-sm text-ink-muted">Loading flag restrictions...</p>
          ) : visibleRestrictions.length === 0 ? (
            <p className="p-8 text-center text-sm text-ink-muted">
              No safety flag restrictions match this filter.
            </p>
          ) : (
            <table className="w-full text-left text-sm">
              <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                <tr>
                  <th className="py-3 px-4">Member</th>
                  <th className="py-3 px-4">State &amp; Source</th>
                  <th className="py-3 px-4">Reason</th>
                  <th className="py-3 px-4">Timeline</th>
                  <th className="py-3 px-4 text-right">Actions</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {visibleRestrictions.map((r) => {
                  const sourceMeta = SOURCE_META[r.source] || SOURCE_META.manual;
                  return (
                    <tr key={r.id} className="hover:bg-hover/60 transition-colors">
                      <td className="py-3 px-4 whitespace-nowrap">
                        <button
                          type="button"
                          onClick={() => onOpenDossier?.(r.user_id, r.user_name)}
                          className="font-semibold text-accent-ink hover:underline text-xs block"
                        >
                          {r.user_name}
                        </button>
                        <span className="font-mono text-[11px] text-ink-muted">
                          By {r.moderator_name}
                        </span>
                      </td>
                      <td className="py-3 px-4 whitespace-nowrap">
                        <div className="flex flex-wrap items-center gap-1.5">
                          {r.is_active ? (
                            <span className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-semibold bg-clay-bg text-clay-ink border-clay-border">
                              <NoSymbolIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Active
                            </span>
                          ) : (
                            <span className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-semibold bg-sage-bg text-sage-ink border-sage-border">
                              <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Restored
                            </span>
                          )}
                          <span
                            className={`inline-flex rounded-md border px-2 py-0.5 text-[11px] font-semibold ${sourceMeta.badgeClass}`}
                          >
                            {sourceMeta.label}
                          </span>
                        </div>
                      </td>
                      <td className="py-3 px-4 text-xs text-ink max-w-md">
                        <p className="break-words">{r.reason}</p>
                        {r.trigger_summary && (
                          <p className="text-[11px] text-ink-muted mt-1">
                            Internal trigger: {r.trigger_summary}
                          </p>
                        )}
                        {!r.is_active && r.lifted_reason && (
                          <p className="text-[11px] text-sage-ink mt-1">
                            Restored ({r.lifted_by_name || 'Staff'}): {r.lifted_reason}
                          </p>
                        )}
                      </td>
                      <td className="py-3 px-4 text-xs text-ink-muted whitespace-nowrap">
                        {r.is_active ? (
                          <div>
                            <span className="text-clay-ink font-medium">Expires </span>
                            <TimeDisplay value={r.expires_at} />
                          </div>
                        ) : (
                          <div>
                            <span className="text-sage-ink font-medium">Ended </span>
                            <TimeDisplay value={r.lifted_at || r.expires_at} />
                          </div>
                        )}
                        <div className="text-[11px] mt-0.5">
                          Issued <TimeDisplay value={r.created_at} />
                        </div>
                      </td>
                      <td className="py-3 px-4 text-right whitespace-nowrap">
                        {r.is_active ? (
                          <button
                            type="button"
                            onClick={() => handleOpenLiftDialog(r)}
                            className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent"
                          >
                            Lift Early
                          </button>
                        ) : (
                          <span className="text-xs text-ink-muted">Closed</span>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>

        {restrictionsData &&
          (restrictionsOffset > 0 || (restrictionsData.total_count ?? 0) > PAGE_SIZE) && (
            <nav
              aria-label="Restrictions pagination"
              className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted"
            >
              <span className="font-mono tabular-nums">
                {(restrictionsData.total_count ?? 0) === 0
                  ? 'No matching restrictions'
                  : `Showing ${Math.min(restrictionsOffset + 1, restrictionsData.total_count)} to ${Math.min(
                      restrictionsOffset + PAGE_SIZE,
                      restrictionsData.total_count
                    )} of ${formatNumber(restrictionsData.total_count)}`}
              </span>
              <div className="flex gap-2">
                <button
                  type="button"
                  disabled={restrictionsOffset === 0}
                  onClick={() => setRestrictionsOffset((o) => Math.max(0, o - PAGE_SIZE))}
                  className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                >
                  Previous
                </button>
                <button
                  type="button"
                  disabled={restrictionsOffset + PAGE_SIZE >= (restrictionsData.total_count ?? 0)}
                  onClick={() => setRestrictionsOffset((o) => o + PAGE_SIZE)}
                  className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                >
                  Next
                </button>
              </div>
            </nav>
          )}
      </section>

      {/* Section 2: Recent Abuse Signals & Velocity Escalations */}
      <section aria-labelledby="abuse-signals-heading" className="divide-y divide-line">
        <div className="px-4 sm:px-5 py-4 flex flex-wrap items-center justify-between gap-3 bg-card">
          <div>
            <h2
              id="abuse-signals-heading"
              className="font-display text-lg font-bold text-ink"
            >
              Recent Abuse Signals &amp; Velocity Escalations
            </h2>
            <p className="text-xs text-ink-secondary mt-0.5">
              Tracks channel velocity escalations (anonymous reporters), flagging bursts, cross-channel spreads, and repeat false alarms.
            </p>
          </div>
          <select
            value={eventTypeFilter}
            onChange={(e) => {
              setEventTypeFilter(e.target.value);
              setEventsOffset(0);
            }}
            aria-label="Filter abuse signal type"
            className="rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink"
          >
            <option value="">All Signals</option>
            <option value="channel_velocity_escalation">Velocity Escalations</option>
            <option value="member_burst_pattern">Flagging Bursts</option>
            <option value="member_cross_channel_pattern">Cross-Channel Patterns</option>
            <option value="member_false_alarm_pattern">Repeat False Alarms</option>
          </select>
        </div>

        <div className="overflow-x-auto bg-card">
          {!eventsData ? (
            <p className="p-6 text-sm text-ink-muted">Loading abuse signals...</p>
          ) : eventsData.events.length === 0 ? (
            <p className="p-8 text-center text-sm text-ink-muted">
              No abuse signals or velocity escalations recorded for this filter.
            </p>
          ) : (
            <table className="w-full text-left text-sm">
              <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                <tr>
                  <th className="py-3 px-4">Signal</th>
                  <th className="py-3 px-4">Source / Member</th>
                  <th className="py-3 px-4">Channel &amp; Count</th>
                  <th className="py-3 px-4">Summary</th>
                  <th className="py-3 px-4 text-right">Action</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {eventsData.events.map((ev) => {
                  const meta = EVENT_TYPE_META[ev.event_type] || {
                    label: ev.event_type,
                    icon: ExclamationTriangleIcon,
                    badgeClass: 'bg-inset text-ink-secondary border-line',
                  };
                  const SignalIcon = meta.icon;
                  const isVelocity = ev.event_type === 'channel_velocity_escalation';
                  const hasTargetUser = !isVelocity && Boolean(ev.user_id);
                  return (
                    <tr key={ev.id} className="hover:bg-hover/60 transition-colors">
                      <td className="py-3 px-4 whitespace-nowrap">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span
                            className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-semibold ${meta.badgeClass}`}
                          >
                            <SignalIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            {meta.label}
                          </span>
                          {ev.auto_restricted && (
                            <span className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-semibold bg-clay-bg text-clay-ink border-clay-border">
                              <NoSymbolIcon className="h-3 w-3" aria-hidden="true" />
                              Auto-Restricted
                            </span>
                          )}
                        </div>
                        <div className="text-[11px] text-ink-muted mt-1">
                          <TimeDisplay value={ev.created_at} />
                        </div>
                      </td>
                      <td className="py-3 px-4 whitespace-nowrap text-xs">
                        {isVelocity ? (
                          <span className="font-medium text-ink-secondary">
                            Anonymous reporters
                          </span>
                        ) : !ev.user_id ? (
                          <span className="font-medium text-ink-secondary">
                            Anonymized member
                          </span>
                        ) : (
                          <button
                            type="button"
                            onClick={() => onOpenDossier?.(ev.user_id, ev.user_name)}
                            className="font-semibold text-accent-ink hover:underline"
                          >
                            {ev.user_name || `User ${ev.user_id}`}
                          </button>
                        )}
                      </td>
                      <td className="py-3 px-4 whitespace-nowrap text-xs">
                        <div className="font-medium text-ink">
                          {ev.channel_name || 'Guild-wide'}
                        </div>
                        <div className="font-mono text-[11px] text-ink-muted tabular-nums">
                          {ev.event_type === 'member_cross_channel_pattern'
                            ? `${formatNumber(ev.distinct_count ?? ev.window_count)} / ${formatNumber(ev.threshold)} ch threshold`
                            : `${formatNumber(ev.window_count)} / ${formatNumber(ev.threshold)} threshold`}
                        </div>
                      </td>
                      <td className="py-3 px-4 text-xs text-ink-secondary max-w-md break-words">
                        {ev.summary}
                      </td>
                      <td className="py-3 px-4 text-right whitespace-nowrap">
                        {hasTargetUser && (
                          <button
                            type="button"
                            onClick={() =>
                              handleOpenRestrictModal({
                                id: ev.user_id,
                                display_name: ev.user_name || `User ${ev.user_id}`,
                                avatar_url: ev.user_avatar_url || null,
                              })
                            }
                            className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-clay-ink border border-clay-border"
                          >
                            Restrict
                          </button>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>

        {eventsData && (eventsOffset > 0 || (eventsData.total_count ?? 0) > PAGE_SIZE) && (
          <nav
            aria-label="Abuse signals pagination"
            className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted"
          >
            <span className="font-mono tabular-nums">
              {(eventsData.total_count ?? 0) === 0
                ? 'No matching abuse signals'
                : `Showing ${Math.min(eventsOffset + 1, eventsData.total_count)} to ${Math.min(
                    eventsOffset + PAGE_SIZE,
                    eventsData.total_count
                  )} of ${formatNumber(eventsData.total_count)}`}
            </span>
            <div className="flex gap-2">
              <button
                type="button"
                disabled={eventsOffset === 0}
                onClick={() => setEventsOffset((o) => Math.max(0, o - PAGE_SIZE))}
                className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
              >
                Previous
              </button>
              <button
                type="button"
                disabled={eventsOffset + PAGE_SIZE >= (eventsData.total_count ?? 0)}
                onClick={() => setEventsOffset((o) => o + PAGE_SIZE)}
                className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
              >
                Next
              </button>
            </div>
          </nav>
        )}
      </section>

      {/* Section 3: Abuse Control Thresholds Policy Form */}
      <section aria-labelledby="abuse-policy-heading" className="divide-y divide-line">
        <div className="px-4 sm:px-5 py-4 bg-card">
          <h2 id="abuse-policy-heading" className="font-display text-lg font-bold text-ink">
            Abuse Control Thresholds
          </h2>
          <p className="text-xs text-ink-secondary mt-0.5">
            Configure daily caps, velocity escalation triggers, repeat-pattern alerts, and temporary auto-restriction windows. Staff moderators are always exempt.
          </p>
        </div>

        {!isAdmin && (
          <div className="px-4 sm:px-5 py-3 bg-sky-bg border-b border-sky-border flex items-start gap-2.5 text-xs text-sky-ink">
            <InformationCircleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
            <span>
              Read-only policy view. Only Server Administrators can modify safety flag abuse thresholds.
            </span>
          </div>
        )}

        <form onSubmit={handleSaveSettings} className="p-4 sm:p-5 space-y-6 bg-inset/25">
          {/* General Caps & Defaults */}
          <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
            <NumberSettingField
              id="cfg-daily-flag-cap"
              label="Daily Member Flag Cap"
              value={settingsForm.daily_flag_cap}
              min={1}
              max={50}
              disabled={!isAdmin}
              onChange={(v) => updateNumberField('daily_flag_cap', v)}
              helper="Rolling 24-hour channel flag limit per non-staff member (1 to 50)."
            />
            <NumberSettingField
              id="cfg-default-manual-hours"
              label="Default Manual Restriction (Hours)"
              value={settingsForm.default_manual_restriction_hours}
              min={1}
              max={720}
              disabled={!isAdmin}
              onChange={(v) => updateNumberField('default_manual_restriction_hours', v)}
              helper="Pre-filled duration in staff restrict modals (1 to 720 hours)."
            />
            <div className="flex items-start pt-5">
              <label className="flex items-start gap-2.5 text-xs text-ink cursor-pointer">
                <input
                  type="checkbox"
                  disabled={!isAdmin}
                  checked={Boolean(settingsForm.dm_on_restriction_change)}
                  onChange={(e) => updateBoolField('dm_on_restriction_change', e.target.checked)}
                  className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent disabled:opacity-60"
                />
                <span>
                  <strong className="block text-ink">DM Members on Restriction Changes</strong>
                  <span className="text-ink-muted">
                    Send a DM with the /ask-a-mod open fallback when access is paused or restored.
                  </span>
                </span>
              </label>
            </div>
          </div>

          {/* Velocity Auto-Escalation */}
          <div className="pt-4 border-t border-line space-y-3">
            <label className="flex items-center gap-2.5 text-sm font-semibold text-ink cursor-pointer">
              <input
                type="checkbox"
                disabled={!isAdmin}
                checked={Boolean(settingsForm.velocity_escalation_enabled)}
                onChange={(e) => updateBoolField('velocity_escalation_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line-strong bg-card accent-accent disabled:opacity-60"
              />
              Enable Channel Velocity Auto-Escalation
            </label>
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4">
              <NumberSettingField
                id="cfg-velocity-window"
                label="Velocity Window (Minutes)"
                value={settingsForm.velocity_window_minutes}
                min={2}
                max={60}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('velocity_window_minutes', v)}
              />
              <NumberSettingField
                id="cfg-velocity-threshold"
                label="Flag Count Threshold"
                value={settingsForm.velocity_threshold}
                min={2}
                max={20}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('velocity_threshold', v)}
              />
              <NumberSettingField
                id="cfg-velocity-reporters"
                label="Distinct Reporters Min"
                value={settingsForm.velocity_distinct_reporters_min}
                min={1}
                max={10}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('velocity_distinct_reporters_min', v)}
              />
              <NumberSettingField
                id="cfg-velocity-cooldown"
                label="Escalation Cooldown (Minutes)"
                value={settingsForm.velocity_cooldown_minutes}
                min={1}
                max={120}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('velocity_cooldown_minutes', v)}
              />
            </div>
          </div>

          {/* Repeat-Pattern Detection */}
          <div className="pt-4 border-t border-line space-y-3">
            <label className="flex items-center gap-2.5 text-sm font-semibold text-ink cursor-pointer">
              <input
                type="checkbox"
                disabled={!isAdmin}
                checked={Boolean(settingsForm.repeat_pattern_enabled)}
                onChange={(e) => updateBoolField('repeat_pattern_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line-strong bg-card accent-accent disabled:opacity-60"
              />
              Enable Repeat-Pattern Staff Alerts
            </label>
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4">
              <NumberSettingField
                id="cfg-burst-window"
                label="Burst Window (Minutes)"
                value={settingsForm.burst_window_minutes}
                min={5}
                max={240}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('burst_window_minutes', v)}
              />
              <NumberSettingField
                id="cfg-burst-threshold"
                label="Burst Flag Threshold"
                value={settingsForm.burst_threshold}
                min={2}
                max={20}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('burst_threshold', v)}
              />
              <NumberSettingField
                id="cfg-cross-window"
                label="Cross-Channel Window (Minutes)"
                value={settingsForm.cross_channel_window_minutes}
                min={5}
                max={360}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('cross_channel_window_minutes', v)}
              />
              <NumberSettingField
                id="cfg-cross-threshold"
                label="Distinct Channels Threshold"
                value={settingsForm.cross_channel_threshold}
                min={2}
                max={15}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('cross_channel_threshold', v)}
              />
              <NumberSettingField
                id="cfg-fa-window"
                label="False-Alarm Window (Days)"
                value={settingsForm.false_alarm_window_days}
                min={1}
                max={90}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('false_alarm_window_days', v)}
              />
              <NumberSettingField
                id="cfg-fa-threshold"
                label="False-Alarm Alert Threshold"
                value={settingsForm.false_alarm_threshold}
                min={2}
                max={20}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('false_alarm_threshold', v)}
              />
              <NumberSettingField
                id="cfg-pattern-cooldown"
                label="Pattern Alert Cooldown (Minutes)"
                value={settingsForm.pattern_alert_cooldown_minutes}
                min={5}
                max={1440}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('pattern_alert_cooldown_minutes', v)}
              />
            </div>
          </div>

          {/* Automatic Temporary Restrictions */}
          <div className="pt-4 border-t border-line space-y-3">
            <label className="flex items-center gap-2.5 text-sm font-semibold text-ink cursor-pointer">
              <input
                type="checkbox"
                disabled={!isAdmin}
                checked={Boolean(settingsForm.auto_restrict_enabled)}
                onChange={(e) => updateBoolField('auto_restrict_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line-strong bg-card accent-accent disabled:opacity-60"
              />
              Enable Automatic Temporary Flag Restrictions
            </label>
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-4">
              <NumberSettingField
                id="cfg-auto-fa-threshold"
                label="Auto-Restrict False Alarms"
                value={settingsForm.auto_restrict_false_alarm_threshold}
                min={2}
                max={30}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('auto_restrict_false_alarm_threshold', v)}
              />
              <NumberSettingField
                id="cfg-auto-burst-threshold"
                label="Auto-Restrict Burst Count"
                value={settingsForm.auto_restrict_burst_threshold}
                min={3}
                max={30}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('auto_restrict_burst_threshold', v)}
              />
              <NumberSettingField
                id="cfg-auto-duration-hours"
                label="Auto-Restrict Duration (Hours)"
                value={settingsForm.auto_restrict_duration_hours}
                min={1}
                max={720}
                disabled={!isAdmin}
                onChange={(v) => updateNumberField('auto_restrict_duration_hours', v)}
              />
            </div>
          </div>

          {isAdmin && (
            <div className="pt-4 border-t border-line flex flex-wrap items-center justify-end gap-2.5">
              <button
                type="button"
                disabled={savingSettings}
                onClick={handleResetSettings}
                className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                Reset
              </button>
              <button
                type="submit"
                disabled={savingSettings}
                className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {savingSettings ? 'Saving Policy...' : 'Save Policy'}
              </button>
            </div>
          )}
        </form>
      </section>

      <RestrictFlagModal
        open={restrictModalOpen}
        busy={actionBusy}
        initialMember={restrictInitialMember}
        defaultHours={savedSettings?.default_manual_restriction_hours ?? 24}
        defaultDm={savedSettings?.dm_on_restriction_change ?? true}
        onSubmit={handleImposeRestriction}
        onCancel={() => {
          setRestrictModalOpen(false);
          setRestrictInitialMember(null);
        }}
      />

      <ConfirmDialog
        open={Boolean(liftTarget)}
        variant="success"
        title={`Lift flag restriction for ${liftTarget?.user_name}?`}
        description="Restores /yellow and /red channel flag access immediately and records the update in the moderation log."
        confirmLabel="Lift Restriction"
        busy={actionBusy}
        onConfirm={handleConfirmLift}
        onCancel={() => setLiftTarget(null)}
      >
        <div className="space-y-3">
          <div>
            <label
              htmlFor="lift-restriction-reason"
              className="block text-xs font-medium text-ink-secondary mb-1"
            >
              Reason (optional)
            </label>
            <input
              id="lift-restriction-reason"
              type="text"
              maxLength={450}
              value={liftReason}
              onChange={(e) => setLiftReason(e.target.value)}
              placeholder="e.g. Resolved after checking in with the member."
              className="w-full rounded-lg bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
            />
          </div>
          <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
            <input
              type="checkbox"
              checked={liftDmUser}
              onChange={(e) => setLiftDmUser(e.target.checked)}
              className="rounded border-line-strong bg-card accent-accent"
            />
            Send the member a DM confirming their flag access is restored
          </label>
        </div>
      </ConfirmDialog>
    </div>
  );
}

export default FlagAbuseTab;
