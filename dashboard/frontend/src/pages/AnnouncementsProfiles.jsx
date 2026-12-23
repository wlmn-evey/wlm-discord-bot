import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  CakeIcon,
  CalendarDaysIcon,
  ExclamationTriangleIcon,
  IdentificationIcon,
  MagnifyingGlassIcon,
  PencilSquareIcon,
  PlusIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { Link, useSearchParams } from 'react-router-dom';
import { apiFetch, guildPath, isAbortError } from '../api';
import StaffProfileDialog, { ProfileAvatar } from '../components/members/StaffProfileDialog';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { useLinkedFilter } from '../hooks/useLinkedFilter';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { isSandboxGuildId } from '../sandbox/constants';
import { useDossier } from '../context/DossierContext';
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import ModalPortal from '../components/ModalPortal';
import TimeDisplay from '../components/TimeDisplay';
import { useModalEscape } from '../components/modalStack';
import { ChannelPicker } from '../components/pickers';

const PAGE_SIZE = 20;
const MEMBER_SEARCH_MAX_LENGTH = 100;

const COMMON_TIMEZONES = [
  'UTC',
  'America/New_York',
  'America/Chicago',
  'America/Denver',
  'America/Los_Angeles',
  'America/Phoenix',
  'America/Anchorage',
  'Pacific/Honolulu',
  'America/Toronto',
  'America/Vancouver',
  'America/Sao_Paulo',
  'Europe/London',
  'Europe/Dublin',
  'Europe/Paris',
  'Europe/Berlin',
  'Europe/Madrid',
  'Europe/Rome',
  'Asia/Dubai',
  'Asia/Kolkata',
  'Asia/Singapore',
  'Asia/Tokyo',
  'Asia/Seoul',
  'Australia/Sydney',
  'Pacific/Auckland',
];

function toLocalDatetimeInputValue(isoString) {
  const date = isoString ? new Date(isoString) : new Date(Date.now() + 15 * 60 * 1000);
  if (Number.isNaN(date.getTime())) return '';
  const pad = (n) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(
    date.getHours()
  )}:${pad(date.getMinutes())}`;
}

function statusBadge(status) {
  switch (status) {
    case 'posted':
      return 'bg-sage-bg text-sage-ink border-sage-border';
    case 'failed':
      return 'bg-clay-bg text-clay-ink border-clay-border';
    default:
      return 'bg-accent-soft text-accent-ink border-accent-border';
  }
}

function statusLabel(status) {
  switch (status) {
    case 'posted':
      return 'Posted';
    case 'sending':
      return 'Sending';
    case 'failed':
      return 'Failed';
    default:
      return 'Pending';
  }
}

function settingsFields(saved = {}) {
  return {
    scheduled_announcements_enabled: Boolean(saved.scheduled_announcements_enabled),
    birthday_announcements_enabled: Boolean(saved.birthday_announcements_enabled),
    birthday_channel_id: saved.birthday_channel_id || '',
    guild_timezone: saved.guild_timezone || 'UTC',
    birthday_announce_hour: Number(saved.birthday_announce_hour ?? 9),
    birthday_message_template: saved.birthday_message_template ||
      '🎂 Happy Birthday to {mentions}! Wishing you a wonderful day!',
  };
}

export default function AnnouncementsProfiles({ user, onDirtyChange }) {
  const toast = useToast();
  const { channels, botConnected, guildId } = useGuildMetadata();
  const { openDossier } = useDossier();
  const isAdmin = Boolean(user?.capabilities?.is_admin);

  const [params, setParams] = useSearchParams();
  const requestedTab = params.get('tab');
  const activeTab = !isAdmin || requestedTab === 'profiles'
    ? 'profiles'
    : requestedTab === 'birthdays' ? 'birthdays' : 'scheduled';
  const setActiveTab = (id) => {
    const next = new URLSearchParams(params);
    if (id === 'scheduled') next.delete('tab');
    else next.set('tab', id);
    setParams(next, { replace: true });
  };
  const tabPrefix = useId();
  const tabRefs = useRef([]);

  // Scheduled Announcements state
  const [statusFilter, setStatusFilter] = useState(useLinkedFilter('show', ['failed'], 'all'));
  const [schedOffset, setSchedOffset] = useState(0);
  const [schedData, setSchedData] = useState(null);
  const [schedLoading, setSchedLoading] = useState(false);
  const [schedError, setSchedError] = useState(null);

  // Compose / Edit modal state
  const [composerOpen, setComposerOpen] = useState(false);
  const [editingMsg, setEditingMsg] = useState(null);
  const [compChannelId, setCompChannelId] = useState('');
  const [compContent, setCompContent] = useState('');
  const [compWhenLocal, setCompWhenLocal] = useState(() => toLocalDatetimeInputValue(null));
  const [compMentionMode, setCompMentionMode] = useState('none');
  const [compSaving, setCompSaving] = useState(false);
  const [initialComposer, setInitialComposer] = useState(null);
  const [discardDraft, setDiscardDraft] = useState(false);
  const [cancelTarget, setCancelTarget] = useState(null);
  const [cancelBusy, setCancelBusy] = useState(false);

  // Settings & Birthdays state
  const [settingsMeta, setSettingsMeta] = useState(null);
  const [settingsLoading, setSettingsLoading] = useState(false);
  const [settingsSaving, setSettingsSaving] = useState(false);
  const [settingsError, setSettingsError] = useState(false);
  const [confirmBirthday, setConfirmBirthday] = useState(false);
  const [bdayRunBusy, setBdayRunBusy] = useState(false);
  const [form, setForm] = useState(() => settingsFields());
  const savedFields = settingsFields(settingsMeta?.settings);
  const settingsDirty = Boolean(settingsMeta && Object.keys(form).some((key) => form[key] !== savedFields[key]));
  const composerDirty = Boolean(composerOpen && initialComposer && (
    compChannelId !== initialComposer.channelId ||
    compContent !== initialComposer.content ||
    compWhenLocal !== initialComposer.when ||
    compMentionMode !== initialComposer.mentionMode
  ));
  const dirty = settingsDirty || composerDirty;

  useEffect(() => {
    onDirtyChange?.(dirty);
    return () => onDirtyChange?.(false);
  }, [dirty, onDirtyChange]);

  const updateSetting = (key, value) => setForm((current) => ({ ...current, [key]: value }));

  // Admin Member Profiles state
  const [profileSearchInput, setProfileSearchInput] = useState('');
  const [profileSearch, setProfileSearch] = useState('');
  const [profileOffset, setProfileOffset] = useState(0);
  const [profilesData, setProfilesData] = useState(null);
  const [profilesLoading, setProfilesLoading] = useState(false);
  const [profilesError, setProfilesError] = useState(null);
  const [selectedProfile, setSelectedProfile] = useState(null);

  const composerPanelRef = useRef(null);
  useFocusTrap(composerPanelRef, composerOpen);

  const postableChannels = useMemo(
    () => (channels || []).filter((c) => c.kind === 'text' || c.kind === 'news'),
    [channels]
  );

  const postableChannelIds = useMemo(
    () => new Set(postableChannels.map((c) => c.id)),
    [postableChannels]
  );

  const bdayChannelMissing = Boolean(
    form.birthday_channel_id && !postableChannelIds.has(form.birthday_channel_id)
  );
  const compChannelMissing = Boolean(
    compChannelId && !postableChannelIds.has(compChannelId)
  );
  const compChannelInvalid = Boolean(compChannelMissing && botConnected);
  const savedBdayReady = Boolean(
    settingsMeta?.settings?.birthday_announcements_enabled &&
      settingsMeta?.settings?.birthday_channel_id
  );

  const sandbox = isSandboxGuildId(guildId);
  const birthdayChannel = postableChannels.find((c) => c.id === savedFields.birthday_channel_id);
  const canRunBirthdays = Boolean(
    isAdmin && guildId && savedBdayReady && !settingsDirty && !settingsSaving &&
    !settingsLoading && !settingsError && !bdayRunBusy &&
    (sandbox || (botConnected && birthdayChannel))
  );

  const schedGuard = useAbortableRequest();
  const settingsGuard = useAbortableRequest();
  const profilesGuard = useAbortableRequest();

  const loadScheduled = useCallback(async () => {
    if (!isAdmin) return;
    const { signal, isCurrent } = schedGuard.begin();
    setSchedLoading(true);
    setSchedError(null);
    try {
      const params = new URLSearchParams({
        status: statusFilter,
        limit: String(PAGE_SIZE),
        offset: String(schedOffset),
      });
      const res = await apiFetch(`/api/announcements/scheduled?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const count = res.pagination?.total ?? 0;
      if (schedOffset > 0 && schedOffset >= count) {
        setSchedOffset(count ? Math.floor((count - 1) / PAGE_SIZE) * PAGE_SIZE : 0);
        return;
      }
      setSchedData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setSchedError(err.message || 'Could not load scheduled announcements.');
    } finally {
      if (isCurrent()) setSchedLoading(false);
    }
  }, [isAdmin, statusFilter, schedOffset, schedGuard]);

  const loadSettings = useCallback(async () => {
    if (!isAdmin) return;
    const { signal, isCurrent } = settingsGuard.begin();
    setSettingsLoading(true);
    setSettingsError(false);
    try {
      const res = await apiFetch('/api/announcements/settings', { signal });
      if (!isCurrent()) return;
      const s = res.settings;
      if (!s) throw new Error('Announcement settings are unavailable.');
      setSettingsMeta(res);
      setForm(settingsFields(s));
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setSettingsError(true);
      toast.error(err.message || 'Could not load announcement settings.');
    } finally {
      if (isCurrent()) setSettingsLoading(false);
    }
  }, [isAdmin, toast, settingsGuard]);

  const loadProfiles = useCallback(async () => {
    const { signal, isCurrent } = profilesGuard.begin();
    setProfilesLoading(true);
    setProfilesError(null);
    try {
      const params = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(profileOffset),
      });
      if (profileSearch.trim()) {
        params.set('search', profileSearch.trim());
      }
      const res = await apiFetch(`/api/admin/member-profiles?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const count = res.pagination?.total ?? 0;
      if (profileOffset > 0 && profileOffset >= count) {
        setProfileOffset(count ? Math.floor((count - 1) / PAGE_SIZE) * PAGE_SIZE : 0);
        return;
      }
      setProfilesData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setProfilesError(err.message || 'Could not load member profiles right now.');
    } finally {
      if (isCurrent()) setProfilesLoading(false);
    }
  }, [profileOffset, profileSearch, profilesGuard]);

  useEffect(() => {
    if (isAdmin) {
      loadSettings();
    }
  }, [isAdmin, loadSettings]);

  useEffect(() => {
    if (activeTab === 'scheduled' && isAdmin) {
      loadScheduled();
    } else if (activeTab === 'profiles') {
      loadProfiles();
    }
  }, [activeTab, isAdmin, loadScheduled, loadProfiles]);

  const closeComposer = () => {
    if (compSaving) return;
    if (composerDirty) setDiscardDraft(true);
    else setComposerOpen(false);
  };
  useModalEscape(composerOpen, closeComposer, compSaving);

  const openComposer = (msg = null) => {
    const initial = {
      channelId: msg?.channel_id || postableChannels.find((c) => c.bot_can_send)?.id || postableChannels[0]?.id || '',
      content: msg?.content || '',
      when: toLocalDatetimeInputValue(msg?.status === 'failed' ? null : msg?.scheduled_at),
      mentionMode: msg?.mention_mode || 'none',
    };
    setEditingMsg(msg);
    setInitialComposer(initial);
    setCompChannelId(initial.channelId);
    setCompContent(initial.content);
    setCompWhenLocal(initial.when);
    setCompMentionMode(initial.mentionMode);
    setComposerOpen(true);
  };

  const handleSaveScheduled = async (e) => {
    e.preventDefault();
    if (compChannelInvalid) {
      toast.error('Please pick an active Discord channel before saving.');
      return;
    }
    const parsedDate = new Date(compWhenLocal);
    const leadMs = parsedDate.getTime() - Date.now();
    if (!Number.isFinite(leadMs) || leadMs < 60_000 || leadMs > 365 * 86_400_000) {
      toast.error('Schedule the post between one minute and 365 days from now.');
      return;
    }
    try {
      setCompSaving(true);
      const payload = {
        channel_id: compChannelId,
        content: compContent,
        scheduled_at: parsedDate.toISOString(),
        mention_mode: compMentionMode,
      };
      if (editingMsg) {
        await apiFetch(`/api/announcements/scheduled/${editingMsg.id}`, {
          method: 'PUT',
          body: JSON.stringify(payload),
        });
        toast.success(`Updated scheduled announcement #${editingMsg.id}.`);
      } else {
        await apiFetch('/api/announcements/scheduled', {
          method: 'POST',
          body: JSON.stringify(payload),
        });
        toast.success('Scheduled new Discord announcement.');
      }
      setComposerOpen(false);
      await loadScheduled();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setCompSaving(false);
    }
  };

  const handleCancelScheduled = async () => {
    if (!cancelTarget) return;
    try {
      setCancelBusy(true);
      await apiFetch(`/api/announcements/scheduled/${cancelTarget.id}`, {
        method: 'DELETE',
      });
      toast.success(`Removed scheduled announcement #${cancelTarget.id}.`);
      setCancelTarget(null);
      await loadScheduled();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setCancelBusy(false);
    }
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    if (settingsLoading || settingsSaving || settingsError || !settingsMeta) return;
    if (form.birthday_announcements_enabled && (!form.birthday_channel_id || (bdayChannelMissing && botConnected))) {
      toast.error('Choose an available birthday channel before enabling birthday posts.');
      return;
    }
    try {
      setSettingsSaving(true);
      const res = await apiFetch('/api/announcements/settings', {
        method: 'PUT',
        body: JSON.stringify({
          ...form,
          birthday_channel_id: form.birthday_channel_id || null,
          guild_timezone: form.guild_timezone.trim() || 'UTC',
        }),
      });
      setSettingsMeta(res);
      setForm(settingsFields(res.settings));
      toast.success('Saved scheduled announcement & birthday settings.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSettingsSaving(false);
    }
  };

  const handleRunBirthdaysNow = async () => {
    setConfirmBirthday(false);
    if (!canRunBirthdays) return;
    try {
      setBdayRunBusy(true);
      const res = await apiFetch('/api/announcements/birthdays/run', { method: 'POST', guildId });
      if (res.skipped_reason) {
        toast.info(res.skipped_reason);
      } else if (res.announced_count > 0) {
        toast.success(
          `Posted birthday wishes for ${res.announced_count} member(s) on ${res.local_date} (${res.timezone}).`
        );
      } else {
        toast.info(`No unannounced birthdays found for ${res.local_date} (${res.timezone}).`);
      }
      try {
        const refreshed = await apiFetch('/api/announcements/settings');
        setSettingsMeta((prev) =>
          prev
            ? {
                ...prev,
                last_birthday_sweep: refreshed.last_birthday_sweep,
                last_scheduled_sweep: refreshed.last_scheduled_sweep,
                total_profiles: refreshed.total_profiles,
                profiles_with_birthday: refreshed.profiles_with_birthday,
              }
            : refreshed
        );
      } catch {
        // Non-fatal: toast already reported the run result
      }
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBdayRunBusy(false);
    }
  };

  useEffect(() => {
    setSelectedProfile(null);
    setConfirmBirthday(false);
  }, [activeTab, guildId]);

  const handleSearchSubmit = (e) => {
    e.preventDefault();
    setProfileOffset(0);
    const term = profileSearchInput.trim();
    if (term === profileSearch && profileOffset === 0) loadProfiles();
    else setProfileSearch(term);
  };

  const handleRefreshActive = () => {
    if (activeTab === 'scheduled' && isAdmin) loadScheduled();
    if (activeTab === 'profiles') loadProfiles();
    if (isAdmin && !settingsDirty && !settingsSaving) loadSettings();
  };

  const counts = schedData?.counts ?? settingsMeta?.scheduled_counts ?? { pending: null, posted: null, failed: null };
  const profileMatches = profilesData?.pagination?.total;
  const totalProfilesCount = settingsMeta?.total_profiles ?? profileMatches ?? 0;
  const profileCountLabel = !isAdmin && profileSearch ? 'Matching Profiles' : 'Available Profiles';
  const birthdaysCount = settingsMeta?.profiles_with_birthday ?? 0;
  const isRefreshing =
    (activeTab === 'scheduled' && schedLoading) ||
    (activeTab === 'birthdays' && (settingsLoading || settingsSaving || settingsDirty)) ||
    (activeTab === 'profiles' && profilesLoading);

  const navTabs = useMemo(
    () => [
      ...(isAdmin
        ? [
            {
              id: 'scheduled',
              label: 'Scheduled Announcements',
              icon: CalendarDaysIcon,
              count: counts.pending,
              urgent: counts.failed > 0,
            },
            {
              id: 'birthdays',
              label: 'Birthdays & Settings',
              icon: CakeIcon,
              count: settingsMeta ? birthdaysCount : null,
              urgent: false,
            },
          ]
        : []),
      {
        id: 'profiles',
        label: 'Member Profiles',
        icon: IdentificationIcon,
        count: settingsMeta || profilesData?.pagination ? totalProfilesCount : null,
        urgent: false,
      },
    ],
    [isAdmin, counts.pending, counts.failed, settingsMeta, birthdaysCount, profilesData?.pagination, totalProfilesCount]
  );

  const ribbonMetrics = useMemo(() => {
    if (!isAdmin) {
      return [
        {
          id: 'profiles',
          label: profileCountLabel,
          value: profilesData?.pagination ? formatNumber(totalProfilesCount) : '--',
          tone: 'accent',
        },
        {
          id: 'privacy',
          label: 'List Mode',
          value: 'Read-only',
          tone: 'success',
        },
      ];
    }
    return [
      {
        id: 'pending',
        label: 'Pending',
        value: counts.pending == null ? '--' : formatNumber(counts.pending),
        tone: counts.pending > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'posted',
        label: 'Posted',
        value: counts.posted == null ? '--' : formatNumber(counts.posted),
        tone: 'success',
      },
      {
        id: 'failed',
        label: 'Failed',
        value: counts.failed == null ? '--' : formatNumber(counts.failed),
        tone: counts.failed > 0 ? 'danger' : 'neutral',
      },
      {
        id: 'profiles',
        label: 'Profiles',
        value: settingsMeta || profilesData?.pagination ? formatNumber(totalProfilesCount) : '--',
        tone: 'neutral',
      },
    ];
  }, [
    isAdmin,
    counts.pending,
    counts.posted,
    counts.failed,
    settingsMeta,
    profilesData?.pagination,
    totalProfilesCount,
    profileCountLabel,
  ]);

  return (
    <PageGuideLayout
      pageKey="announcements"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title={isAdmin ? 'Announcements & Profiles' : 'Member Profiles'}
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {isAdmin && (
                <button
                  type="button"
                  onClick={() => openComposer()}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                >
                  <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Schedule Announcement
                </button>
              )}
              <button
                type="button"
                disabled={isRefreshing}
                title={activeTab === 'birthdays' && settingsDirty ? 'Save or discard changes before refreshing.' : undefined}
                onClick={handleRefreshActive}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${isRefreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <div className="space-y-5">
        {/* Asymmetric Synthesis Dispatch Header */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section
            aria-label="Announcements and profiles summary"
            className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card"
          >
            <div className="xl:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
              <div>
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                  {isAdmin ? 'Announcements & Profiles' : 'Member Profiles'}
                </h1>
                <p className="text-sm text-ink-secondary mt-1 max-w-md leading-relaxed">
                  {isAdmin
                    ? 'Schedule Discord posts, manage daily birthday wishes and inspect community profiles.'
                    : 'Look up the details members have saved for this server. Members manage their own profiles.'}
                </p>
              </div>
            </div>

            {isAdmin ? (
              <div className="xl:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                {[
                  {
                    key: 'pending',
                    label: 'Pending Queue',
                    value: counts.pending == null ? '--' : formatNumber(counts.pending),
                    hint: counts.posted == null ? 'Open queue' : `${formatNumber(counts.posted)} delivered`,
                    toneClass: counts.pending > 0 ? 'text-accent-ink' : 'text-sage-ink',
                    active: activeTab === 'scheduled' && statusFilter === 'pending',
                    onClick: () => {
                      setActiveTab('scheduled');
                      setStatusFilter('pending');
                      setSchedOffset(0);
                    },
                  },
                  {
                    key: 'failed',
                    label: 'Failed Delivery',
                    value: counts.failed == null ? '--' : formatNumber(counts.failed),
                    hint: counts.failed == null ? 'View delivery issues' : counts.failed > 0 ? 'Needs reschedule' : 'No failed posts',
                    toneClass: counts.failed > 0 ? 'text-clay-ink' : 'text-sage-ink',
                    active: activeTab === 'scheduled' && statusFilter === 'failed',
                    onClick: () => {
                      setActiveTab('scheduled');
                      setStatusFilter('failed');
                      setSchedOffset(0);
                    },
                  },
                  {
                    key: 'birthdays',
                    label: 'Birthday Profiles',
                    value: settingsMeta ? formatNumber(birthdaysCount) : '--',
                    hint: settingsMeta
                      ? savedBdayReady
                        ? 'Daily posts active'
                        : 'Paused or unset'
                      : 'Open settings',
                    toneClass: savedBdayReady ? 'text-ochre-ink' : 'text-ink-muted',
                    active: activeTab === 'birthdays',
                    onClick: () => setActiveTab('birthdays'),
                  },
                  {
                    key: 'profiles',
                    label: 'Member Profiles',
                    value:
                      settingsMeta || profilesData?.pagination
                        ? formatNumber(totalProfilesCount)
                        : '--',
                    hint: 'Details hidden in list',
                    toneClass: 'text-ink-muted',
                    active: activeTab === 'profiles',
                    onClick: () => setActiveTab('profiles'),
                  },
                ].map((cell) => (
                  <button
                    key={cell.key}
                    type="button"
                    onClick={cell.onClick}
                    className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                      cell.active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                    }`}
                  >
                    <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      {cell.label}
                    </span>
                    <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                      {cell.value}
                    </span>
                    <span className={`text-xs font-medium ${cell.toneClass}`}>{cell.hint}</span>
                  </button>
                ))}
              </div>
            ) : (
              <div className="xl:col-span-7 grid grid-cols-2 divide-x divide-line bg-inset/25">
                <button
                  type="button"
                  onClick={() => setActiveTab('profiles')}
                  className="text-left px-4 py-4 bg-accent-soft/75 transition-colors flex flex-col justify-between gap-1.5"
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    {profileCountLabel}
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {profilesData?.pagination ? formatNumber(totalProfilesCount) : '--'}
                  </span>
                  <span className="text-xs font-medium text-accent-ink">Directory active</span>
                </button>
                <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Staff access
                  </span>
                  <span className="font-mono text-xl font-bold text-ink">Read-only</span>
                  <span className="text-xs font-medium text-sage-ink">
                    Details open on request
                  </span>
                </div>
              </div>
            )}
          </section>
        </div>

        {/* Architectural Hairline Tab Strip */}
        <div
          className="flex flex-wrap items-center gap-1 border-b border-line"
          role="tablist"
          aria-label="Announcements and profiles sections"
        >
          {navTabs.map((t, idx) => {
            const Icon = t.icon;
            const selected = activeTab === t.id;
            return (
              <button
                key={t.id}
                id={`${tabPrefix}-tab-${t.id}`}
                ref={(el) => {
                  tabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`${tabPrefix}-panel-${t.id}`}
                tabIndex={selected ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(
                    e,
                    navTabs,
                    idx,
                    (next) => setActiveTab(next.id),
                    tabRefs
                  )
                }
                onClick={() => setActiveTab(t.id)}
                className={`inline-flex min-h-11 max-w-full items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] sm:whitespace-nowrap border-b-2 transition-colors ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <Icon className="h-4 w-4" aria-hidden="true" />
                <span>{t.label}</span>
                {t.count !== null && (
                  <span
                    className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                      t.urgent
                        ? 'bg-clay-bg text-clay-ink border border-clay-border'
                        : selected
                          ? 'bg-accent-soft text-accent-ink'
                          : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {formatNumber(t.count)}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        <div
          id={`${tabPrefix}-panel-${activeTab}`}
          role="tabpanel"
          aria-labelledby={`${tabPrefix}-tab-${activeTab}`}
          className="space-y-4"
        >
          {/* Tab 1: Scheduled Announcements */}
          {activeTab === 'scheduled' && isAdmin && (
            <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-inset/40 px-4 sm:px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
                <div className="flex flex-wrap gap-1.5">
                  {[
                    { id: 'all', label: `All (${formatNumber(counts.pending + counts.posted + counts.failed)})` },
                    { id: 'pending', label: `Pending (${formatNumber(counts.pending)})` },
                    { id: 'posted', label: `Posted (${formatNumber(counts.posted)})` },
                    { id: 'failed', label: `Failed (${formatNumber(counts.failed)})` },
                  ].map((f) => (
                    <button
                      key={f.id}
                      type="button"
                      aria-pressed={statusFilter === f.id}
                      onClick={() => {
                        setStatusFilter(f.id);
                        setSchedOffset(0);
                      }}
                      className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors font-mono tabular-nums ${
                        statusFilter === f.id
                          ? 'bg-accent-soft border-accent text-accent-ink'
                          : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      {f.label}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  disabled={schedLoading}
                  onClick={loadScheduled}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
                >
                  <ArrowPathIcon
                    className={`h-3.5 w-3.5 ${schedLoading ? 'animate-spin' : ''}`}
                    aria-hidden="true"
                  />
                  Refresh
                </button>
              </div>

              {schedError && (
                <div
                  role="alert"
                  className="bg-clay-bg px-5 py-4 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
                >
                  <span>{schedError}</span>
                  <button
                    type="button"
                    onClick={loadScheduled}
                    className="wlm-pressable px-3 py-1 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                  >
                    Retry
                  </button>
                </div>
              )}

              <div className="bg-card">
                {schedError ? null : schedLoading || !schedData ? (
                  <div role="status" className="py-10 text-center text-sm text-ink-muted">
                    Loading scheduled announcements...
                  </div>
                ) : (schedData?.data || []).length === 0 ? (
                  <div className="p-10 text-center space-y-3">
                    <p className="text-sm text-ink font-medium">
                      No {statusFilter === 'all' ? '' : `${statusFilter} `}scheduled announcements yet.
                    </p>
                    <p className="text-xs text-ink-muted">
                      Scheduled announcements are saved safely across bot restarts and checked every minute.
                    </p>
                    <button
                      type="button"
                      onClick={() => openComposer()}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                    >
                      <PlusIcon className="h-4 w-4" aria-hidden="true" />
                      Schedule an announcement
                    </button>
                  </div>
                ) : (
                  <div className="divide-y divide-line">
                    {schedData.data.map((item) => (
                      <div
                        key={item.id}
                        className="px-4 sm:px-5 py-4 space-y-3 hover:bg-hover/40 transition-colors [overflow-wrap:anywhere]"
                      >
                        <div className="flex flex-wrap items-start justify-between gap-3">
                          <div className="flex flex-wrap items-center gap-2 text-xs">
                            <span
                              className={`px-2 py-0.5 rounded-md font-mono font-bold text-[11px] uppercase tracking-wide border ${statusBadge(
                                item.status
                              )}`}
                            >
                              {statusLabel(item.status)}
                            </span>
                            <span className="font-mono font-semibold text-ink">
                              #{item.channel_name}
                            </span>
                            <span className="text-ink-secondary">
                              Scheduled for <TimeDisplay value={item.scheduled_at} />
                            </span>
                            <span className="text-ink-muted">· By {item.created_by_name}</span>
                            {item.mention_mode !== 'none' && (
                              <span className="px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                                Mentions: {item.mention_mode}
                              </span>
                            )}
                          </div>
                          {['pending', 'failed'].includes(item.status) && (
                            <div className="flex flex-wrap items-center gap-2">
                              <button
                                type="button"
                                onClick={() => openComposer(item)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-accent hover:text-on-accent text-ink border border-line transition-colors"
                              >
                                <PencilSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                {item.status === 'failed' ? 'Reschedule' : 'Edit'}
                              </button>
                              <button
                                type="button"
                                onClick={() => setCancelTarget(item)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold bg-clay-bg hover:bg-clay-fill text-clay-ink hover:text-on-accent border border-clay-border transition-colors"
                              >
                                <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                {item.status === 'failed' ? 'Dismiss' : 'Cancel'}
                              </button>
                            </div>
                          )}
                        </div>
                        <p className="text-sm text-ink whitespace-pre-wrap break-words wlm-inset px-3.5 py-2.5">
                          {item.content}
                        </p>
                        {item.posted_at && (
                          <p className="text-xs font-medium text-sage-ink font-mono">
                            Delivered <TimeDisplay value={item.posted_at} />
                            {item.posted_message_id ? ` · Message ID ${item.posted_message_id}` : ''}
                          </p>
                        )}
                        {item.failed_at && (
                          <div
                            role="alert"
                            className="rounded-lg bg-clay-bg border border-clay-border px-3 py-2 text-xs text-clay-ink flex items-start gap-2"
                          >
                            <ExclamationTriangleIcon
                              className="h-4 w-4 text-clay-ink shrink-0 mt-0.5"
                              aria-hidden="true"
                            />
                            <div>
                              <span className="font-semibold">Permanent delivery failure:</span>{' '}
                              {item.failure_reason || 'Unknown error'} (recorded{' '}
                              <TimeDisplay value={item.failed_at} />
                              ). Use <strong>Reschedule</strong> to pick a working channel and retry.
                            </div>
                          </div>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>

              {!schedLoading && !schedError && schedData?.pagination?.total > PAGE_SIZE && (
                <div className="bg-inset/35 px-4 sm:px-5 py-3 flex flex-wrap gap-3 items-center justify-between text-xs text-ink-muted">
                  <span className="font-mono tabular-nums">
                    Showing {formatNumber(schedOffset + 1)} to{' '}
                    {formatNumber(Math.min(schedOffset + PAGE_SIZE, schedData.pagination.total))} of{' '}
                    {formatNumber(schedData.pagination.total)}
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={schedOffset === 0}
                      onClick={() => setSchedOffset((o) => Math.max(0, o - PAGE_SIZE))}
                      className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={!schedData.pagination.has_more}
                      onClick={() => setSchedOffset((o) => o + PAGE_SIZE)}
                      className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                    >
                      Next
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}

          {/* Tab 2: Birthdays & Settings */}
          {activeTab === 'birthdays' && isAdmin && (
            <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              {settingsMeta && (
                <div className="grid grid-cols-2 md:grid-cols-4 divide-y md:divide-y-0 divide-x divide-line bg-inset/25">
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Saved Member Profiles
                    </p>
                    <p className="font-mono text-2xl font-bold text-ink tabular-nums">
                      {formatNumber(settingsMeta.total_profiles)}
                    </p>
                  </div>
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Profiles With Birthday
                    </p>
                    <p className="font-mono text-2xl font-bold text-ochre-ink tabular-nums">
                      {formatNumber(settingsMeta.profiles_with_birthday)}
                    </p>
                  </div>
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Last Announcement Sweep
                    </p>
                    <p className="text-sm font-semibold text-ink">
                      {settingsMeta.last_scheduled_sweep ? (
                        <TimeDisplay value={settingsMeta.last_scheduled_sweep} />
                      ) : (
                        <span className="text-ink-muted">Not run yet</span>
                      )}
                    </p>
                  </div>
                  <div className="px-4 py-4 flex flex-col justify-between gap-1">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Last Birthday Check
                    </p>
                    <p className="text-sm font-semibold text-ink">
                      {settingsMeta.last_birthday_sweep ? (
                        <TimeDisplay value={settingsMeta.last_birthday_sweep} />
                      ) : (
                        <span className="text-ink-muted">Not run yet</span>
                      )}
                    </p>
                  </div>
                </div>
              )}

              <form onSubmit={handleSaveSettings} className="bg-card divide-y divide-line">
                <div className="px-5 py-4 flex flex-wrap items-center justify-between gap-3">
                  <div>
                    <h2 className="font-display text-base font-bold text-ink">
                      Announcements &amp; Daily Birthday Delivery
                    </h2>
                    <p className="text-xs text-ink-muted mt-0.5">
                      Daily birthday posts honor each member&apos;s birthday opt-out and celebrate Feb 29 birthdays on
                      Feb 28 in non-leap years.
                    </p>
                    {!sandbox && savedBdayReady && !botConnected && (
                      <p className="text-xs text-ochre-ink mt-1">Reconnect the bot before posting birthday wishes.</p>
                    )}
                  </div>
                  <button
                    type="button"
                    disabled={!canRunBirthdays}
                    title={
                      !savedBdayReady
                        ? 'Enable daily birthday announcements, choose a channel, and save settings first.'
                        : undefined
                    }
                    onClick={sandbox ? handleRunBirthdaysNow : () => setConfirmBirthday(true)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border disabled:opacity-40"
                  >
                    <CakeIcon className="h-4 w-4" aria-hidden="true" />
                    {bdayRunBusy ? 'Checking...' : sandbox ? 'Practice birthday check' : 'Post birthday wishes now'}
                  </button>
                </div>

                {settingsError ? (
                  <div role="alert" className="p-5 text-sm text-ochre-ink">
                    <p>Couldn&apos;t load the saved settings. Try again before making changes.</p>
                    <button type="button" className="min-h-11 font-semibold underline" onClick={loadSettings}>Retry settings</button>
                  </div>
                ) : settingsLoading || !settingsMeta ? (
                  <p role="status" className="p-6 text-sm text-ink-muted">Loading settings...</p>
                ) : (
                  <fieldset disabled={settingsSaving} className="min-w-0 divide-y divide-line">
                    <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line bg-inset/20">
                      <label className="flex items-start gap-3 p-5 cursor-pointer hover:bg-hover/40 transition-colors">
                        <input
                          type="checkbox"
                          checked={form.scheduled_announcements_enabled}
                          onChange={(e) => updateSetting('scheduled_announcements_enabled', e.target.checked)}
                          className="mt-1 h-4 w-4 rounded border-line bg-card accent-accent"
                        />
                        <div>
                          <p className="text-sm font-semibold text-ink">
                            Enable Scheduled Announcements Worker
                          </p>
                          <p className="text-xs text-ink-muted mt-0.5">
                            Automatically post scheduled announcements every minute.
                          </p>
                        </div>
                      </label>

                      <label className="flex items-start gap-3 p-5 cursor-pointer hover:bg-hover/40 transition-colors">
                        <input
                          type="checkbox"
                          checked={form.birthday_announcements_enabled}
                          onChange={(e) => updateSetting('birthday_announcements_enabled', e.target.checked)}
                          className="mt-1 h-4 w-4 rounded border-line bg-card accent-accent"
                        />
                        <div>
                          <p className="text-sm font-semibold text-ink">
                            Enable Daily Birthday Announcements
                          </p>
                          <p className="text-xs text-ink-muted mt-0.5">
                            Post a daily community birthday card once your guild&apos;s local hour is
                            reached.
                          </p>
                        </div>
                      </label>
                    </div>

                    <div className="p-5 sm:p-6 space-y-5">
                      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
                        <div>
                          <ChannelPicker
                            id="bday-channel"
                            label="Birthday Announcement Channel"
                            value={form.birthday_channel_id}
                            onChange={(id) => updateSetting('birthday_channel_id', id)}
                            kind="text"
                            preset="birthday_channel"
                            emptyLabel="Not configured"
                          />
                          {bdayChannelMissing && botConnected && (
                            <p className="text-[11px] font-medium text-ochre-ink mt-1">
                              Saved channel is no longer available in Discord. Pick an active channel before saving.
                            </p>
                          )}
                        </div>

                        <div>
                          <label
                            htmlFor="guild-tz"
                            className="block text-xs font-semibold text-ink-secondary mb-1.5"
                          >
                            Server Timezone
                          </label>
                          <input
                            id="guild-tz"
                            type="text"
                            list="iana-tz-presets"
                            maxLength={50}
                            value={form.guild_timezone}
                            onChange={(e) => updateSetting('guild_timezone', e.target.value)}
                            placeholder="America/New_York"
                            className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
                          />
                          <datalist id="iana-tz-presets">
                            {COMMON_TIMEZONES.map((tz) => (
                              <option key={tz} value={tz} />
                            ))}
                          </datalist>
                        </div>

                        <div>
                          <label
                            htmlFor="bday-hour"
                            className="block text-xs font-semibold text-ink-secondary mb-1.5"
                          >
                            Daily Post Hour (Local Time)
                          </label>
                          <select
                            id="bday-hour"
                            value={form.birthday_announce_hour}
                            onChange={(e) => updateSetting('birthday_announce_hour', Number(e.target.value))}
                            className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums"
                          >
                            {Array.from({ length: 24 }, (_, h) => (
                              <option key={h} value={h}>
                                {String(h).padStart(2, '0')}:00
                              </option>
                            ))}
                          </select>
                        </div>
                      </div>

                      <div>
                        <div className="flex items-center justify-between mb-1.5">
                          <label
                            htmlFor="bday-template"
                            className="block text-xs font-semibold text-ink-secondary"
                          >
                            Birthday Message Template
                          </label>
                          <span className="font-mono text-[11px] text-ink-muted tabular-nums">
                            {form.birthday_message_template.length} / 500
                          </span>
                        </div>
                        <textarea
                          id="bday-template"
                          rows={3}
                          maxLength={500}
                          value={form.birthday_message_template}
                          onChange={(e) => updateSetting('birthday_message_template', e.target.value)}
                          className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
                        />
                        <p className="text-[11px] text-ink-muted mt-1">
                          Use <code className="font-mono text-accent-ink">{'{mentions}'}</code> where celebrants should be tagged.
                        </p>
                      </div>
                    </div>

                    <div className="bg-inset/35 px-5 py-3.5 flex flex-wrap items-center justify-end gap-3">
                      {settingsDirty && (
                        <>
                          <span role="status" className="mr-auto text-xs text-ink-secondary">Save changes before running a birthday check.</span>
                          <button type="button" className="min-h-11 text-sm font-semibold text-ink-secondary hover:underline"
                            onClick={() => setForm(savedFields)}>
                            Discard changes
                          </button>
                        </>
                      )}
                      <button
                        type="submit"
                        disabled={settingsSaving || !settingsDirty}
                        className="wlm-pressable px-5 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                      >
                        {settingsSaving ? 'Saving...' : 'Save Settings'}
                      </button>
                    </div>
                  </fieldset>
                )}
              </form>
            </div>
          )}

          {/* Tab 3: Admin Member Profiles (PII-Hidden List + Full Detail Modal) */}
          {activeTab === 'profiles' && (
            <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-inset/40 px-4 sm:px-5 py-3.5 flex flex-wrap items-center justify-between gap-3">
                <div>
                  <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
                    <h2 className="font-display text-base font-bold text-ink">Community Member Profiles</h2>
                    <Link className="text-sm font-semibold text-accent-ink hover:underline" to={guildPath(guildId, '/members')}>
                      Member Directory
                    </Link>
                  </div>
                  <p className="text-sm text-ink-secondary max-w-2xl mt-1">
                    Search by saved profile name or exact Discord ID. Inspect a profile to see personal details.
                    Use the dossier for staff notes and moderation.
                  </p>
                </div>
                <form
                  onSubmit={handleSearchSubmit}
                  className="flex flex-wrap items-center gap-2 w-full sm:w-auto"
                >
                  <div className="relative min-w-0 flex-1 sm:flex-initial">
                    <MagnifyingGlassIcon
                      className="h-4 w-4 text-ink-muted absolute left-3 top-3.5"
                      aria-hidden="true"
                    />
                    <input
                      type="text"
                      maxLength={MEMBER_SEARCH_MAX_LENGTH}
                      aria-label="Search profiles by display name or Discord ID"
                      value={profileSearchInput}
                      onChange={(e) => setProfileSearchInput(e.target.value)}
                      placeholder="Search by name or ID..."
                      className="min-h-11 rounded-lg bg-card border border-line pl-9 pr-3 py-1.5 text-sm text-ink placeholder:text-ink-muted w-full sm:w-60"
                    />
                  </div>
                  <button
                    type="submit"
                    className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                  >
                    Search
                  </button>
                  {(profileSearch || profileSearchInput) && (
                    <button
                      type="button"
                      onClick={() => {
                        setProfileSearchInput('');
                        setProfileSearch('');
                        setProfileOffset(0);
                      }}
                      className="wlm-pressable min-h-11 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                    >
                      Clear
                    </button>
                  )}
                </form>
              </div>

              {profilesError ? (
                <div
                  role="alert"
                  className="bg-clay-bg p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
                >
                  <span>Couldn&apos;t load member profiles: {profilesError}</span>
                  <button
                    type="button"
                    onClick={loadProfiles}
                    className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                  >
                    Retry
                  </button>
                </div>
              ) : profilesLoading || !profilesData ? (
                <div role="status" className="bg-card py-10 text-center text-sm text-ink-muted">
                  Loading community profiles...
                </div>
              ) : (profilesData?.data || []).length === 0 ? (
                <div role="status" className="bg-card p-10 text-center text-sm text-ink-secondary">
                  {profileSearch
                    ? `No profiles matched "${profileSearch}".`
                    : 'No profiles are available. Members can create one in My Profile or with /profile edit. Paused profiles stay hidden.'}
                </div>
              ) : (
                <>
                  {profileSearch && (
                    <p role="status" className="bg-card px-4 py-2 text-sm text-ink-secondary [overflow-wrap:anywhere]">
                      {formatNumber(profileMatches)} {profileMatches === 1 ? 'profile' : 'profiles'} matching “{profileSearch}”
                    </p>
                  )}
                  <div className="bg-card">
                    <table className="w-full text-left text-sm max-md:block">
                      <thead className="max-md:sr-only bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                        <tr>
                          <th className="py-3 px-4">Member</th>
                          <th className="py-3 px-4">Created</th>
                          <th className="py-3 px-4">Updated</th>
                          <th className="py-3 px-4 text-right">Actions</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-line max-md:block">
                        {profilesData.data.map((row) => (
                          <tr key={row.user_id} className="hover:bg-hover/60 transition-colors max-md:grid max-md:grid-cols-2 max-md:py-3">
                            <td className="max-md:col-span-2 max-md:py-1 py-3 px-4">
                              <div className="flex items-center gap-2.5">
                                <ProfileAvatar
                                  src={row.avatar_url}
                                  name={row.display_name}
                                  size="sm"
                                />
                                <div className="min-w-0 [overflow-wrap:anywhere]">
                                  <p className="font-semibold text-ink">{row.display_name}</p>
                                  <p className="text-[11px] text-ink-muted font-mono">
                                    {row.user_id}
                                  </p>
                                </div>
                              </div>
                            </td>
                            <td className="py-3 max-md:py-1 px-4 text-xs text-ink-muted">
                              <span className="md:hidden">Created </span><TimeDisplay value={row.created_at} />
                            </td>
                            <td className="py-3 max-md:py-1 px-4 text-xs text-ink-muted">
                              <span className="md:hidden">Updated </span><TimeDisplay value={row.updated_at} />
                            </td>
                            <td className="py-3 px-4 text-right max-md:col-span-2 max-md:py-1">
                              <div className="flex flex-wrap gap-2 md:justify-end">
                                <button
                                  type="button"
                                  aria-label={`Inspect profile for ${row.display_name}`}
                                  onClick={() => setSelectedProfile(row.user_id)}
                                  className="wlm-pressable min-h-11 px-2.5 py-1 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent text-accent-ink hover:text-on-accent border border-accent-border transition-colors disabled:opacity-50"
                                >
                                  Inspect Profile
                                </button>
                                <button
                                  type="button"
                                  aria-label={`Open dossier for ${row.display_name}`}
                                  onClick={() => openDossier(row.user_id, row.display_name)}
                                  className="wlm-pressable min-h-11 px-2.5 py-1 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line transition-colors"
                                >
                                  Dossier
                                </button>
                              </div>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>

                  {profilesData.pagination && profilesData.pagination.total > PAGE_SIZE && (
                    <div className="bg-inset/35 px-4 sm:px-5 py-3 flex flex-wrap gap-2 items-center justify-between text-xs text-ink-muted">
                      <span className="font-mono tabular-nums">
                        Showing {formatNumber(profileOffset + 1)} to{' '}
                        {formatNumber(
                          Math.min(profileOffset + PAGE_SIZE, profilesData.pagination.total)
                        )}{' '}
                        of {formatNumber(profilesData.pagination.total)}
                      </span>
                      <div className="flex gap-2">
                        <button
                          type="button"
                          disabled={profileOffset === 0}
                          onClick={() => setProfileOffset((o) => Math.max(0, o - PAGE_SIZE))}
                          className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                        >
                          Previous
                        </button>
                        <button
                          type="button"
                          disabled={!profilesData.pagination.has_more}
                          onClick={() => setProfileOffset((o) => o + PAGE_SIZE)}
                          className="wlm-pressable min-h-11 px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                        >
                          Next
                        </button>
                      </div>
                    </div>
                  )}
                </>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Compose / Edit Scheduled Announcement Modal */}
      {composerOpen && (
        <ModalPortal>
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-4"
            role="dialog"
            aria-modal="true"
            aria-label={editingMsg ? 'Edit scheduled announcement' : 'Schedule announcement'}
          >
          <div
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={closeComposer}
            aria-hidden="true"
          />
          <form
            ref={composerPanelRef}
            tabIndex={-1}
            onSubmit={handleSaveScheduled}
            className="wlm-popover relative z-10 w-full min-w-0 max-w-xl max-h-[calc(100dvh-2rem)] overflow-y-auto overscroll-contain rounded-2xl p-4 sm:p-6 space-y-4 focus:outline-none"
          >
            <div className="flex items-center justify-between">
              <h3 className="font-display text-lg font-bold text-ink">
                {editingMsg
                  ? `Edit Scheduled Announcement #${editingMsg.id}`
                  : 'Schedule Discord Announcement'}
              </h3>
              <button
                type="button"
                onClick={closeComposer}
                className="wlm-pressable min-w-11 min-h-11 shrink-0 inline-flex items-center justify-center text-ink-muted hover:text-ink hover:bg-hover p-1 rounded-lg"
                aria-label="Close composer"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <ChannelPicker
                  id="sched-channel"
                  label="Target Channel"
                  value={compChannelId}
                  onChange={setCompChannelId}
                  kind="text"
                  preset="announcement_channel"
                  emptyLabel="Choose a channel..."
                />
                {compChannelInvalid && (
                  <p className="text-[11px] font-medium text-ochre-ink mt-1">
                    Original channel is missing or inaccessible. Select a valid channel before rescheduling.
                  </p>
                )}
              </div>
              <div>
                <label
                  htmlFor="sched-when"
                  className="block text-xs font-semibold text-ink-secondary mb-1"
                >
                  Publish Date &amp; Time (Your Local Time)
                </label>
                <input
                  id="sched-when"
                  type="datetime-local"
                  required
                  value={compWhenLocal}
                  onChange={(e) => setCompWhenLocal(e.target.value)}
                  className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono"
                />
              </div>
            </div>

            <div>
              <label
                htmlFor="sched-mentions"
                className="block text-xs font-semibold text-ink-secondary mb-1"
              >
                Mention Policy
              </label>
              <select
                id="sched-mentions"
                value={compMentionMode}
                onChange={(e) => setCompMentionMode(e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink"
              >
                <option value="none">No Mentions (safest, displays tags without pinging)</option>
                <option value="users_roles">Allow User &amp; Role Mentions</option>
                <option value="everyone">Allow @everyone / @here + Users &amp; Roles</option>
              </select>
            </div>

            <div>
              <div className="flex items-center justify-between mb-1">
                <label htmlFor="sched-content" className="text-xs font-semibold text-ink-secondary">
                  Message Content
                </label>
                <span
                  className={`font-mono text-[11px] tabular-nums ${
                    compContent.length > 1900 ? 'text-ochre-ink font-semibold' : 'text-ink-muted'
                  }`}
                >
                  {compContent.length} / 2000
                </span>
              </div>
              <textarea
                id="sched-content"
                required
                rows={6}
                maxLength={2000}
                value={compContent}
                onChange={(e) => setCompContent(e.target.value)}
                placeholder="Write your Discord announcement here..."
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
              />
            </div>

            <div className="flex flex-wrap justify-end gap-2 pt-2">
              <button
                type="button"
                disabled={compSaving}
                onClick={closeComposer}
                className="wlm-pressable px-4 py-2 rounded-lg text-sm font-medium bg-inset hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={compSaving || !compChannelId || compChannelInvalid || !compContent.trim()}
                className="wlm-pressable px-4 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {compSaving
                  ? 'Saving...'
                  : editingMsg
                    ? 'Save & Reschedule'
                    : 'Schedule Message'}
              </button>
            </div>
          </form>
          </div>
        </ModalPortal>
      )}

      <ConfirmDialog
        open={confirmBirthday && canRunBirthdays}
        variant="warning"
        title="Post today’s birthday wishes?"
        description={'This can mention eligible members in #' + birthdayChannel?.name +
          ' immediately, even in Rehearsal Mode. It uses today’s date in ' +
          savedFields.guild_timezone + ' and skips members already celebrated today.'}
        confirmLabel="Post to Discord"
        cancelLabel="Cancel"
        onConfirm={handleRunBirthdaysNow}
        onCancel={() => setConfirmBirthday(false)}
      />

      <ConfirmDialog
        open={discardDraft}
        title="Discard announcement draft?"
        description="Your unsaved edits will be lost."
        confirmLabel="Discard draft"
        cancelLabel="Keep editing"
        variant="warning"
        onConfirm={() => {
          setDiscardDraft(false);
          setComposerOpen(false);
        }}
        onCancel={() => setDiscardDraft(false)}
      />

      {selectedProfile && activeTab === 'profiles' && (
        <StaffProfileDialog
          key={selectedProfile}
          userId={selectedProfile}
          onClose={() => setSelectedProfile(null)}
          onOpenDossier={openDossier}
        />
      )}

      <ConfirmDialog
        open={Boolean(cancelTarget)}
        variant="danger"
        title={`Remove scheduled announcement #${cancelTarget?.id}?`}
        description="This cancels the scheduled announcement so it will not be posted to Discord."
        confirmLabel="Remove Announcement"
        busy={cancelBusy}
        onConfirm={handleCancelScheduled}
        onCancel={() => setCancelTarget(null)}
      />
    </PageGuideLayout>
  );
}
