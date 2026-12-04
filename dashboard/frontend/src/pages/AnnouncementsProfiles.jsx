import React, { useCallback, useEffect, useMemo, useState } from 'react';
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
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useDossier } from '../context/DossierContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';
import { useModalEscape } from '../components/modalStack';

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

const MONTHS = [
  '',
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
];

function formatBirthday(month, day) {
  if (!month || !day) return 'Not set';
  return `${MONTHS[month] || `Month ${month}`} ${day}`;
}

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
      return 'bg-emerald-900/50 text-emerald-200 border-emerald-700/70';
    case 'failed':
      return 'bg-red-900/60 text-red-200 border-red-700/70';
    default:
      return 'bg-indigo-900/50 text-indigo-200 border-indigo-700/70';
  }
}

function statusLabel(status) {
  switch (status) {
    case 'posted':
      return '✓ Posted';
    case 'failed':
      return '✕ Failed';
    default:
      return '⏳ Pending';
  }
}

function ProfileAvatar({ src, name, size = 'sm' }) {
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
  }, [src]);

  const dim = size === 'lg' ? 'h-12 w-12 text-base' : 'h-8 w-8 text-xs';
  if (src && !failed) {
    return (
      <img
        src={src}
        alt={name}
        onError={() => setFailed(true)}
        className={`${dim} rounded-full border border-gray-600 object-cover shrink-0`}
      />
    );
  }
  const initial = (name || '?').trim().charAt(0).toUpperCase() || '?';
  return (
    <span
      aria-hidden="true"
      className={`${dim} rounded-full bg-indigo-600/25 border border-indigo-500/40 text-indigo-200 font-semibold inline-flex items-center justify-center shrink-0`}
    >
      {initial}
    </span>
  );
}

export default function AnnouncementsProfiles({ user }) {
  const toast = useToast();
  const { channels, botConnected } = useGuildMetadata();
  const { openDossier } = useDossier();
  const isAdmin = Boolean(user?.capabilities?.is_admin);

  const [activeTab, setActiveTab] = useState(isAdmin ? 'scheduled' : 'profiles');

  // Scheduled Announcements state
  const [statusFilter, setStatusFilter] = useState('all');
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
  const [cancelTarget, setCancelTarget] = useState(null);
  const [cancelBusy, setCancelBusy] = useState(false);

  // Settings & Birthdays state
  const [settingsMeta, setSettingsMeta] = useState(null);
  const [settingsLoading, setSettingsLoading] = useState(false);
  const [settingsSaving, setSettingsSaving] = useState(false);
  const [bdayRunBusy, setBdayRunBusy] = useState(false);
  const [formScheduledEnabled, setFormScheduledEnabled] = useState(true);
  const [formBdayEnabled, setFormBdayEnabled] = useState(false);
  const [formBdayChannelId, setFormBdayChannelId] = useState('');
  const [formTimezone, setFormTimezone] = useState('UTC');
  const [formBdayHour, setFormBdayHour] = useState(9);
  const [formBdayTemplate, setFormBdayTemplate] = useState(
    '🎂 Happy Birthday to {mentions}! Wishing you a wonderful day!'
  );

  // Admin Member Profiles state
  const [profileSearchInput, setProfileSearchInput] = useState('');
  const [profileSearch, setProfileSearch] = useState('');
  const [profileOffset, setProfileOffset] = useState(0);
  const [profilesData, setProfilesData] = useState(null);
  const [profilesLoading, setProfilesLoading] = useState(false);
  const [profilesError, setProfilesError] = useState(null);
  const [selectedProfile, setSelectedProfile] = useState(null);
  const [detailLoading, setDetailLoading] = useState(false);

  const postableChannels = useMemo(
    () => (channels || []).filter((c) => c.kind === 'text' || c.kind === 'news'),
    [channels]
  );

  const postableChannelIds = useMemo(
    () => new Set(postableChannels.map((c) => c.id)),
    [postableChannels]
  );

  const bdayChannelMissing = Boolean(
    formBdayChannelId && !postableChannelIds.has(formBdayChannelId)
  );
  const compChannelMissing = Boolean(
    compChannelId && !postableChannelIds.has(compChannelId)
  );
  const compChannelInvalid = Boolean(compChannelMissing && botConnected);
  const savedBdayReady = Boolean(
    settingsMeta?.settings?.birthday_announcements_enabled &&
      settingsMeta?.settings?.birthday_channel_id
  );

  const schedGuard = useAbortableRequest();
  const settingsGuard = useAbortableRequest();
  const profilesGuard = useAbortableRequest();
  const profileDetailGuard = useAbortableRequest();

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
    try {
      const res = await apiFetch('/api/announcements/settings', { signal });
      if (!isCurrent()) return;
      setSettingsMeta(res);
      const s = res.settings;
      setFormScheduledEnabled(Boolean(s.scheduled_announcements_enabled));
      setFormBdayEnabled(Boolean(s.birthday_announcements_enabled));
      setFormBdayChannelId(s.birthday_channel_id || '');
      setFormTimezone(s.guild_timezone || 'UTC');
      setFormBdayHour(Number(s.birthday_announce_hour ?? 9));
      setFormBdayTemplate(
        s.birthday_message_template ||
          '🎂 Happy Birthday to {mentions}! Wishing you a wonderful day!'
      );
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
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
      setProfilesData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setProfilesError(err.message || 'Could not load member profiles right now.');
    } finally {
      if (isCurrent()) setProfilesLoading(false);
    }
  }, [profileOffset, profileSearch, profilesGuard]);

  useEffect(() => {
    if (activeTab === 'scheduled' && isAdmin) {
      loadScheduled();
    } else if (activeTab === 'birthdays' && isAdmin) {
      loadSettings();
    } else if (activeTab === 'profiles') {
      loadProfiles();
    }
  }, [activeTab, isAdmin, loadScheduled, loadSettings, loadProfiles]);

  useModalEscape(composerOpen, () => setComposerOpen(false), compSaving);
  useModalEscape(Boolean(selectedProfile), () => setSelectedProfile(null), false);

  const openNewComposer = () => {
    setEditingMsg(null);
    setCompChannelId(postableChannels.find((c) => c.bot_can_send)?.id || postableChannels[0]?.id || '');
    setCompContent('');
    setCompWhenLocal(toLocalDatetimeInputValue(null));
    setCompMentionMode('none');
    setComposerOpen(true);
  };

  const openEditComposer = (msg) => {
    setEditingMsg(msg);
    setCompChannelId(msg.channel_id);
    setCompContent(msg.content);
    const defaultTime =
      msg.status === 'failed'
        ? toLocalDatetimeInputValue(null)
        : toLocalDatetimeInputValue(msg.scheduled_at);
    setCompWhenLocal(defaultTime);
    setCompMentionMode(msg.mention_mode || 'none');
    setComposerOpen(true);
  };

  const handleSaveScheduled = async (e) => {
    e.preventDefault();
    if (compChannelInvalid) {
      toast.error('Please pick an active Discord channel before saving.');
      return;
    }
    const parsedDate = new Date(compWhenLocal);
    if (Number.isNaN(parsedDate.getTime())) {
      toast.error('Please pick a valid future date and time.');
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
    try {
      setSettingsSaving(true);
      const res = await apiFetch('/api/announcements/settings', {
        method: 'PUT',
        body: JSON.stringify({
          scheduled_announcements_enabled: formScheduledEnabled,
          birthday_announcements_enabled: formBdayEnabled,
          birthday_channel_id: formBdayChannelId || null,
          guild_timezone: formTimezone.trim() || 'UTC',
          birthday_announce_hour: Number(formBdayHour),
          birthday_message_template: formBdayTemplate,
        }),
      });
      setSettingsMeta(res);
      toast.success('Saved scheduled announcement & birthday settings.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSettingsSaving(false);
    }
  };

  const handleRunBirthdaysNow = async () => {
    if (!savedBdayReady) return;
    try {
      setBdayRunBusy(true);
      const res = await apiFetch('/api/announcements/birthdays/run', { method: 'POST' });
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

  const handleInspectProfile = async (userId) => {
    const { signal, isCurrent } = profileDetailGuard.begin();
    setDetailLoading(true);
    try {
      const res = await apiFetch(`/api/admin/member-profiles/${encodeURIComponent(userId)}`, {
        signal,
      });
      if (!isCurrent()) return;
      setSelectedProfile(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message);
    } finally {
      if (isCurrent()) setDetailLoading(false);
    }
  };

  const handleSearchSubmit = (e) => {
    e.preventDefault();
    setProfileOffset(0);
    setProfileSearch(profileSearchInput.trim());
  };

  const counts = schedData?.counts || { pending: 0, posted: 0, failed: 0 };

  return (
    <PageGuideLayout
      pageKey="announcements"
      title="Announcements & Profiles"
      subtitle="Schedule future Discord channel posts, configure timezone-aware daily birthday wishes, and inspect community member profiles."
      actions={
        isAdmin && activeTab === 'scheduled' ? (
          <button
            type="button"
            onClick={openNewComposer}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white transition"
          >
            <PlusIcon className="h-4 w-4" />
            Schedule Announcement
          </button>
        ) : null
      }
    >
      <div className="space-y-6">
        {/* Top Tabs */}
        <div className="flex flex-wrap gap-2 border-b border-gray-800 pb-3" role="tablist">
          {isAdmin && (
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === 'scheduled'}
              onClick={() => setActiveTab('scheduled')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-medium border transition ${
                activeTab === 'scheduled'
                  ? 'bg-indigo-600/20 border-indigo-500 text-indigo-200'
                  : 'bg-gray-800 border-gray-700 text-gray-300 hover:bg-gray-700'
              }`}
            >
              <CalendarDaysIcon className="h-4 w-4" />
              Scheduled Announcements
              {counts.pending > 0 && (
                <span className="px-1.5 py-0.5 text-[11px] rounded-full bg-indigo-500/30 text-indigo-100">
                  {counts.pending}
                </span>
              )}
            </button>
          )}
          {isAdmin && (
            <button
              type="button"
              role="tab"
              aria-selected={activeTab === 'birthdays'}
              onClick={() => setActiveTab('birthdays')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-medium border transition ${
                activeTab === 'birthdays'
                  ? 'bg-amber-600/20 border-amber-500 text-amber-200'
                  : 'bg-gray-800 border-gray-700 text-gray-300 hover:bg-gray-700'
              }`}
            >
              <CakeIcon className="h-4 w-4" />
              Birthdays &amp; Settings
            </button>
          )}
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'profiles'}
            onClick={() => setActiveTab('profiles')}
            className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-medium border transition ${
              activeTab === 'profiles'
                ? 'bg-emerald-600/20 border-emerald-500 text-emerald-200'
                : 'bg-gray-800 border-gray-700 text-gray-300 hover:bg-gray-700'
            }`}
          >
            <IdentificationIcon className="h-4 w-4" />
            Member Profiles
          </button>
        </div>

        {/* Tab 1: Scheduled Announcements */}
        {activeTab === 'scheduled' && isAdmin && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex flex-wrap gap-1.5">
                {[
                  { id: 'all', label: `All (${counts.pending + counts.posted + counts.failed})` },
                  { id: 'pending', label: `Pending (${counts.pending})` },
                  { id: 'posted', label: `Posted (${counts.posted})` },
                  { id: 'failed', label: `Failed (${counts.failed})` },
                ].map((f) => (
                  <button
                    key={f.id}
                    type="button"
                    aria-pressed={statusFilter === f.id}
                    onClick={() => {
                      setStatusFilter(f.id);
                      setSchedOffset(0);
                    }}
                    className={`px-3 py-1.5 rounded-lg text-xs font-medium border transition ${
                      statusFilter === f.id
                        ? 'bg-indigo-600/25 border-indigo-500 text-indigo-200'
                        : 'bg-gray-800 border-gray-700 text-gray-300 hover:bg-gray-700'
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
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
              >
                <ArrowPathIcon className={`h-3.5 w-3.5 ${schedLoading ? 'animate-spin' : ''}`} />
                Refresh
              </button>
            </div>

            {schedError && (
              <div
                role="alert"
                className="rounded-xl bg-red-950/60 border border-red-700 p-4 text-sm text-red-200 flex items-center justify-between gap-3"
              >
                <span>{schedError}</span>
                <button
                  type="button"
                  onClick={loadScheduled}
                  className="px-3 py-1 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            )}

            {schedLoading && !schedData ? (
              <div className="py-10 text-center text-sm text-gray-400">
                Loading scheduled announcements...
              </div>
            ) : (schedData?.data || []).length === 0 ? (
              <div className="rounded-xl bg-gray-800 border border-gray-700 p-10 text-center space-y-3">
                <p className="text-sm text-gray-300 font-medium">
                  No {statusFilter === 'all' ? '' : `${statusFilter} `}scheduled announcements yet.
                </p>
                <p className="text-xs text-gray-400">
                  Announcements are persisted directly in PostgreSQL and delivered automatically every minute.
                </p>
                <button
                  type="button"
                  onClick={openNewComposer}
                  className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white"
                >
                  <PlusIcon className="h-4 w-4" />
                  Schedule Your First Announcement
                </button>
              </div>
            ) : (
              <div className="space-y-3">
                {schedData.data.map((item) => (
                  <div
                    key={item.id}
                    className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-3">
                      <div className="flex flex-wrap items-center gap-2 text-xs">
                        <span
                          className={`px-2.5 py-0.5 rounded-full font-semibold border ${statusBadge(
                            item.status
                          )}`}
                        >
                          {statusLabel(item.status)}
                        </span>
                        <span className="font-semibold text-white">#{item.channel_name}</span>
                        <span className="text-gray-400">
                          Scheduled for <TimeDisplay value={item.scheduled_at} />
                        </span>
                        <span className="text-gray-500">· By {item.created_by_name}</span>
                        {item.mention_mode !== 'none' && (
                          <span className="px-2 py-0.5 rounded bg-amber-900/40 text-amber-200 border border-amber-700/50">
                            Mentions: {item.mention_mode}
                          </span>
                        )}
                      </div>
                      {item.status !== 'posted' && (
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() => openEditComposer(item)}
                            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-gray-700 hover:bg-indigo-600 text-gray-100 transition"
                          >
                            <PencilSquareIcon className="h-3.5 w-3.5" />
                            {item.status === 'failed' ? 'Reschedule' : 'Edit'}
                          </button>
                          <button
                            type="button"
                            onClick={() => setCancelTarget(item)}
                            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-medium bg-red-900/40 hover:bg-red-700 text-red-200 border border-red-700/60 transition"
                          >
                            <TrashIcon className="h-3.5 w-3.5" />
                            {item.status === 'failed' ? 'Dismiss' : 'Cancel'}
                          </button>
                        </div>
                      )}
                    </div>
                    <p className="text-sm text-gray-200 whitespace-pre-wrap break-words bg-gray-900/60 border border-gray-700/60 rounded-lg p-3">
                      {item.content}
                    </p>
                    {item.posted_at && (
                      <p className="text-xs text-emerald-300">
                        Delivered <TimeDisplay value={item.posted_at} />
                        {item.posted_message_id ? ` · Message ID ${item.posted_message_id}` : ''}
                      </p>
                    )}
                    {item.failed_at && (
                      <div
                        role="alert"
                        className="rounded-lg bg-red-950/60 border border-red-700/70 px-3 py-2 text-xs text-red-200 flex items-start gap-2"
                      >
                        <ExclamationTriangleIcon className="h-4 w-4 text-red-400 shrink-0 mt-0.5" />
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

                {schedData.pagination && schedData.pagination.total > PAGE_SIZE && (
                  <div className="flex items-center justify-between pt-2 text-xs text-gray-400">
                    <span>
                      Showing {schedOffset + 1}–
                      {Math.min(schedOffset + PAGE_SIZE, schedData.pagination.total)} of{' '}
                      {schedData.pagination.total}
                    </span>
                    <div className="flex gap-2">
                      <button
                        type="button"
                        disabled={schedOffset === 0}
                        onClick={() => setSchedOffset((o) => Math.max(0, o - PAGE_SIZE))}
                        className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
                      >
                        Previous
                      </button>
                      <button
                        type="button"
                        disabled={!schedData.pagination.has_more}
                        onClick={() => setSchedOffset((o) => o + PAGE_SIZE)}
                        className="px-3 py-1.5 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
                      >
                        Next
                      </button>
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {/* Tab 2: Birthdays & Settings */}
        {activeTab === 'birthdays' && isAdmin && (
          <div className="space-y-6">
            {settingsMeta && (
              <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
                <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
                  <p className="text-xs text-gray-400">Saved Member Profiles</p>
                  <p className="text-2xl font-bold text-white mt-1">
                    {settingsMeta.total_profiles}
                  </p>
                </div>
                <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
                  <p className="text-xs text-gray-400">Profiles With Birthday</p>
                  <p className="text-2xl font-bold text-amber-300 mt-1">
                    {settingsMeta.profiles_with_birthday}
                  </p>
                </div>
                <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
                  <p className="text-xs text-gray-400">Last Announcement Sweep</p>
                  <p className="text-sm font-semibold text-gray-200 mt-2">
                    {settingsMeta.last_scheduled_sweep ? (
                      <TimeDisplay value={settingsMeta.last_scheduled_sweep} />
                    ) : (
                      'Not run yet'
                    )}
                  </p>
                </div>
                <div className="rounded-xl bg-gray-800 border border-gray-700 p-4">
                  <p className="text-xs text-gray-400">Last Birthday Check</p>
                  <p className="text-sm font-semibold text-gray-200 mt-2">
                    {settingsMeta.last_birthday_sweep ? (
                      <TimeDisplay value={settingsMeta.last_birthday_sweep} />
                    ) : (
                      'Not run yet'
                    )}
                  </p>
                </div>
              </div>
            )}

            <form
              onSubmit={handleSaveSettings}
              className="rounded-xl bg-gray-800 border border-gray-700 p-6 space-y-5"
            >
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h3 className="text-base font-semibold text-white">
                    Announcements &amp; Daily Birthday Delivery
                  </h3>
                  <p className="text-xs text-gray-400 mt-0.5">
                    Daily birthday posts respect each member&apos;s GDPR{' '}
                    <code>birthday_announcements</code> opt-out and celebrate Feb 29 birthdays on
                    Feb 28 in non-leap years.
                  </p>
                </div>
                <button
                  type="button"
                  disabled={bdayRunBusy || !savedBdayReady}
                  title={
                    !savedBdayReady
                      ? 'Enable daily birthday announcements, choose a channel, and save settings first.'
                      : undefined
                  }
                  onClick={handleRunBirthdaysNow}
                  className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-amber-600/20 hover:bg-amber-600/30 text-amber-200 border border-amber-500/50 disabled:opacity-40"
                >
                  <CakeIcon className="h-4 w-4" />
                  {bdayRunBusy ? 'Checking...' : "Run Today's Birthday Check Now"}
                </button>
              </div>

              {settingsLoading && !settingsMeta ? (
                <p className="text-sm text-gray-400">Loading settings...</p>
              ) : (
                <>
                  <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                    <label className="flex items-start gap-3 rounded-lg bg-gray-900/70 border border-gray-700 p-4 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={formScheduledEnabled}
                        onChange={(e) => setFormScheduledEnabled(e.target.checked)}
                        className="mt-1 rounded border-gray-600 bg-gray-800 accent-indigo-500"
                      />
                      <div>
                        <p className="text-sm font-semibold text-white">
                          Enable Scheduled Announcements Worker
                        </p>
                        <p className="text-xs text-gray-400 mt-0.5">
                          Automatically deliver due messages from PostgreSQL every 60 seconds.
                        </p>
                      </div>
                    </label>

                    <label className="flex items-start gap-3 rounded-lg bg-gray-900/70 border border-gray-700 p-4 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={formBdayEnabled}
                        onChange={(e) => setFormBdayEnabled(e.target.checked)}
                        className="mt-1 rounded border-gray-600 bg-gray-800 accent-amber-500"
                      />
                      <div>
                        <p className="text-sm font-semibold text-white">
                          Enable Daily Birthday Announcements
                        </p>
                        <p className="text-xs text-gray-400 mt-0.5">
                          Post a daily community birthday card once your guild&apos;s local hour is
                          reached.
                        </p>
                      </div>
                    </label>
                  </div>

                  <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
                    <div>
                      <label
                        htmlFor="bday-channel"
                        className="block text-xs font-medium text-gray-300 mb-1.5"
                      >
                        Birthday Announcement Channel
                      </label>
                      <select
                        id="bday-channel"
                        value={formBdayChannelId}
                        onChange={(e) => setFormBdayChannelId(e.target.value)}
                        className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
                      >
                        <option value="">Not configured</option>
                        {bdayChannelMissing && (
                          <option value={formBdayChannelId}>
                            {botConnected
                              ? `Deleted / unavailable channel (${formBdayChannelId})`
                              : `Channel ${formBdayChannelId}`}
                          </option>
                        )}
                        {postableChannels.map((ch) => (
                          <option key={ch.id} value={ch.id}>
                            #{ch.name}
                            {!ch.bot_can_send ? ' (missing Send permission)' : ''}
                          </option>
                        ))}
                      </select>
                      {bdayChannelMissing && botConnected && (
                        <p className="text-[11px] text-amber-300 mt-1">
                          Saved channel is no longer available in Discord. Pick an active channel before saving.
                        </p>
                      )}
                    </div>

                    <div>
                      <label
                        htmlFor="guild-tz"
                        className="block text-xs font-medium text-gray-300 mb-1.5"
                      >
                        Guild Timezone (IANA)
                      </label>
                      <input
                        id="guild-tz"
                        type="text"
                        list="iana-tz-presets"
                        maxLength={50}
                        value={formTimezone}
                        onChange={(e) => setFormTimezone(e.target.value)}
                        placeholder="America/New_York"
                        className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
                        className="block text-xs font-medium text-gray-300 mb-1.5"
                      >
                        Daily Post Hour (Local Time)
                      </label>
                      <select
                        id="bday-hour"
                        value={formBdayHour}
                        onChange={(e) => setFormBdayHour(Number(e.target.value))}
                        className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
                    <label
                      htmlFor="bday-template"
                      className="block text-xs font-medium text-gray-300 mb-1.5"
                    >
                      Birthday Message Template ({formBdayTemplate.length} / 500)
                    </label>
                    <textarea
                      id="bday-template"
                      rows={3}
                      maxLength={500}
                      value={formBdayTemplate}
                      onChange={(e) => setFormBdayTemplate(e.target.value)}
                      className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
                    />
                    <p className="text-[11px] text-gray-400 mt-1">
                      Use <code>{'{mentions}'}</code> where celebrants should be tagged.
                    </p>
                  </div>

                  <div className="flex justify-end">
                    <button
                      type="submit"
                      disabled={settingsSaving}
                      className="px-5 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50 transition"
                    >
                      {settingsSaving ? 'Saving...' : 'Save Settings'}
                    </button>
                  </div>
                </>
              )}
            </form>
          </div>
        )}

        {/* Tab 3: Admin Member Profiles (PII-Hidden List + Full Detail Modal) */}
        {activeTab === 'profiles' && (
          <div className="space-y-4">
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-wrap items-center justify-between gap-3">
              <div>
                <h3 className="text-sm font-semibold text-white">Community Member Profiles</h3>
                <p className="text-xs text-gray-400">
                  Personal details (birthday, location, timezone, bio, pronouns) are hidden in this
                  list for privacy and only shown when you inspect a specific member.
                </p>
              </div>
              <form
                onSubmit={handleSearchSubmit}
                className="flex flex-wrap items-center gap-2 w-full sm:w-auto"
              >
                <div className="relative flex-1 sm:flex-initial">
                  <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-2.5" />
                  <input
                    type="text"
                    maxLength={MEMBER_SEARCH_MAX_LENGTH}
                    aria-label="Search profiles by display name or Discord ID"
                    value={profileSearchInput}
                    onChange={(e) => setProfileSearchInput(e.target.value)}
                    placeholder="Search by name or ID..."
                    className="rounded-lg bg-gray-900 border border-gray-700 pl-9 pr-3 py-1.5 text-sm text-white placeholder-gray-500 w-full sm:w-60"
                  />
                </div>
                <button
                  type="submit"
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white"
                >
                  Search
                </button>
                {profileSearch && (
                  <button
                    type="button"
                    onClick={() => {
                      setProfileSearchInput('');
                      setProfileSearch('');
                      setProfileOffset(0);
                    }}
                    className="px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200"
                  >
                    Clear
                  </button>
                )}
              </form>
            </div>

            {profilesError ? (
              <div
                role="alert"
                className="rounded-xl bg-red-950/60 border border-red-700 p-5 text-sm text-red-200 flex flex-wrap items-center justify-between gap-3"
              >
                <span>Couldn&apos;t load member profiles: {profilesError}</span>
                <button
                  type="button"
                  onClick={loadProfiles}
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            ) : profilesLoading && !profilesData ? (
              <div className="py-10 text-center text-sm text-gray-400">
                Loading community profiles...
              </div>
            ) : (profilesData?.data || []).length === 0 ? (
              <div className="rounded-xl bg-gray-800 border border-gray-700 p-10 text-center text-sm text-gray-400">
                {profileSearch
                  ? `No profiles matched "${profileSearch}".`
                  : 'No members have created a community profile yet. Members can run /profile edit or visit /profile.'}
              </div>
            ) : (
              <div className="rounded-xl bg-gray-800 border border-gray-700 overflow-hidden">
                <div className="overflow-x-auto">
                  <table className="w-full text-left text-sm">
                    <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
                      <tr>
                        <th className="py-3 px-4">Member</th>
                        <th className="py-3 px-4">Created</th>
                        <th className="py-3 px-4">Updated</th>
                        <th className="py-3 px-4 text-right">Actions</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-gray-700/70">
                      {profilesData.data.map((row) => (
                        <tr key={row.user_id} className="hover:bg-gray-700/40">
                          <td className="py-3 px-4">
                            <div className="flex items-center gap-2.5">
                              <ProfileAvatar
                                src={row.avatar_url}
                                name={row.display_name}
                                size="sm"
                              />
                              <div>
                                <p className="font-medium text-white">{row.display_name}</p>
                                <p className="text-[11px] text-gray-500 font-mono">{row.user_id}</p>
                              </div>
                            </div>
                          </td>
                          <td className="py-3 px-4 text-xs text-gray-400">
                            <TimeDisplay value={row.created_at} />
                          </td>
                          <td className="py-3 px-4 text-xs text-gray-400">
                            <TimeDisplay value={row.updated_at} />
                          </td>
                          <td className="py-3 px-4 text-right space-x-2 whitespace-nowrap">
                            <button
                              type="button"
                              disabled={detailLoading}
                              onClick={() => handleInspectProfile(row.user_id)}
                              className="px-2.5 py-1 rounded-md text-xs font-medium bg-indigo-600/25 hover:bg-indigo-600 text-indigo-200 hover:text-white border border-indigo-500/50 transition"
                            >
                              Inspect Profile
                            </button>
                            <button
                              type="button"
                              onClick={() => openDossier(row.user_id, row.display_name)}
                              className="px-2.5 py-1 rounded-md text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 transition"
                            >
                              Dossier
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>

                {profilesData.pagination && profilesData.pagination.total > PAGE_SIZE && (
                  <div className="px-4 py-3 border-t border-gray-700 flex items-center justify-between text-xs text-gray-400">
                    <span>
                      Showing {profileOffset + 1}–
                      {Math.min(profileOffset + PAGE_SIZE, profilesData.pagination.total)} of{' '}
                      {profilesData.pagination.total}
                    </span>
                    <div className="flex gap-2">
                      <button
                        type="button"
                        disabled={profileOffset === 0}
                        onClick={() => setProfileOffset((o) => Math.max(0, o - PAGE_SIZE))}
                        className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 text-white disabled:opacity-40"
                      >
                        Previous
                      </button>
                      <button
                        type="button"
                        disabled={!profilesData.pagination.has_more}
                        onClick={() => setProfileOffset((o) => o + PAGE_SIZE)}
                        className="px-3 py-1.5 rounded bg-gray-900 border border-gray-700 text-white disabled:opacity-40"
                      >
                        Next
                      </button>
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Compose / Edit Scheduled Announcement Modal */}
      {composerOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label={editingMsg ? 'Edit scheduled announcement' : 'Schedule announcement'}
        >
          <div
            className="fixed inset-0 bg-black/65"
            onClick={() => !compSaving && setComposerOpen(false)}
            aria-hidden="true"
          />
          <form
            onSubmit={handleSaveScheduled}
            className="relative z-10 w-full max-w-xl rounded-2xl bg-gray-800 border border-gray-700 shadow-2xl p-6 space-y-4"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-lg font-bold text-white">
                {editingMsg
                  ? `Edit Scheduled Announcement #${editingMsg.id}`
                  : 'Schedule Discord Announcement'}
              </h3>
              <button
                type="button"
                onClick={() => !compSaving && setComposerOpen(false)}
                className="text-gray-400 hover:text-white p-1 rounded"
                aria-label="Close composer"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div>
                <label
                  htmlFor="sched-channel"
                  className="block text-xs font-medium text-gray-300 mb-1"
                >
                  Target Channel
                </label>
                <select
                  id="sched-channel"
                  required
                  value={compChannelId}
                  onChange={(e) => setCompChannelId(e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
                >
                  <option value="">Choose a channel...</option>
                  {compChannelMissing && (
                    <option value={compChannelId} disabled={botConnected}>
                      {botConnected
                        ? `Deleted / unavailable channel (#${editingMsg?.channel_name || compChannelId})`
                        : `#${editingMsg?.channel_name || compChannelId}`}
                    </option>
                  )}
                  {postableChannels.map((ch) => (
                    <option key={ch.id} value={ch.id}>
                      #{ch.name}
                      {!ch.bot_can_send ? ' (no Send perm)' : ''}
                    </option>
                  ))}
                </select>
                {compChannelInvalid && (
                  <p className="text-[11px] text-amber-300 mt-1">
                    Original channel is missing or inaccessible. Select a valid channel before rescheduling.
                  </p>
                )}
              </div>
              <div>
                <label
                  htmlFor="sched-when"
                  className="block text-xs font-medium text-gray-300 mb-1"
                >
                  Publish Date &amp; Time (Your Local Time)
                </label>
                <input
                  id="sched-when"
                  type="datetime-local"
                  required
                  value={compWhenLocal}
                  onChange={(e) => setCompWhenLocal(e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
                />
              </div>
            </div>

            <div>
              <label
                htmlFor="sched-mentions"
                className="block text-xs font-medium text-gray-300 mb-1"
              >
                Mention Policy
              </label>
              <select
                id="sched-mentions"
                value={compMentionMode}
                onChange={(e) => setCompMentionMode(e.target.value)}
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
              >
                <option value="none">No Mentions (safest — displays tags without pinging)</option>
                <option value="users_roles">Allow User &amp; Role Mentions</option>
                <option value="everyone">Allow @everyone / @here + Users &amp; Roles</option>
              </select>
            </div>

            <div>
              <div className="flex items-center justify-between mb-1">
                <label htmlFor="sched-content" className="text-xs font-medium text-gray-300">
                  Message Content
                </label>
                <span
                  className={`text-[11px] ${
                    compContent.length > 1900 ? 'text-amber-300' : 'text-gray-400'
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
              />
            </div>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                disabled={compSaving}
                onClick={() => setComposerOpen(false)}
                className="px-4 py-2 rounded-lg text-sm font-medium bg-gray-700 hover:bg-gray-600 text-gray-100"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={compSaving || !compChannelId || compChannelInvalid || !compContent.trim()}
                className="px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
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
      )}

      {/* Full Profile Detail Modal (PII Visible to Staff) */}
      {selectedProfile && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label="Member profile details"
        >
          <div
            className="fixed inset-0 bg-black/65"
            onClick={() => setSelectedProfile(null)}
            aria-hidden="true"
          />
          <div className="relative z-10 w-full max-w-lg rounded-2xl bg-gray-800 border border-gray-700 shadow-2xl p-6 space-y-4">
            <div className="flex items-start justify-between gap-3">
              <div className="flex items-center gap-3">
                <ProfileAvatar
                  src={selectedProfile.profile.avatar_url}
                  name={selectedProfile.profile.display_name}
                  size="lg"
                />
                <div>
                  <h3 className="text-lg font-bold text-white">
                    {selectedProfile.profile.display_name}
                  </h3>
                  <p className="text-xs text-gray-400 font-mono">
                    {selectedProfile.profile.user_id}
                  </p>
                </div>
              </div>
              <button
                type="button"
                onClick={() => setSelectedProfile(null)}
                className="text-gray-400 hover:text-white p-1 rounded"
                aria-label="Close profile detail"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            <div className="grid grid-cols-2 gap-3 text-xs">
              <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                <p className="text-gray-400">Pronouns</p>
                <p className="text-white font-medium mt-0.5">
                  {selectedProfile.profile.pronouns || 'Not set'}
                </p>
              </div>
              <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                <p className="text-gray-400">Birthday</p>
                <p className="text-white font-medium mt-0.5">
                  {formatBirthday(
                    selectedProfile.profile.birthday_month,
                    selectedProfile.profile.birthday_day
                  )}
                </p>
                {selectedProfile.birthday_opted_out && (
                  <p className="text-amber-300 mt-0.5">Opted out of announcements</p>
                )}
              </div>
              <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                <p className="text-gray-400">Location</p>
                <p className="text-white font-medium mt-0.5">
                  {selectedProfile.profile.location || 'Not set'}
                </p>
              </div>
              <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                <p className="text-gray-400">Timezone</p>
                <p className="text-white font-medium mt-0.5">
                  {selectedProfile.profile.timezone || 'Not set'}
                </p>
              </div>
            </div>

            <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3 text-xs">
              <p className="text-gray-400 mb-1">Bio</p>
              <p className="text-gray-200 whitespace-pre-wrap break-words">
                {selectedProfile.profile.bio || 'No bio provided.'}
              </p>
            </div>

            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={() => {
                  const uid = selectedProfile.profile.user_id;
                  const name = selectedProfile.profile.display_name;
                  setSelectedProfile(null);
                  openDossier(uid, name);
                }}
                className="px-3.5 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white"
              >
                Open Staff Dossier
              </button>
              <button
                type="button"
                onClick={() => setSelectedProfile(null)}
                className="px-3.5 py-2 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-100"
              >
                Close
              </button>
            </div>
          </div>
        </div>
      )}

      <ConfirmDialog
        open={Boolean(cancelTarget)}
        variant="danger"
        title={`Remove scheduled announcement #${cancelTarget?.id}?`}
        description="This removes the scheduled announcement from PostgreSQL so it will not be posted to Discord."
        confirmLabel="Remove Announcement"
        busy={cancelBusy}
        onConfirm={handleCancelScheduled}
        onCancel={() => setCancelTarget(null)}
      />
    </PageGuideLayout>
  );
}
