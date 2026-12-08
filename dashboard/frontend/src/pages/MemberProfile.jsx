import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  CakeIcon,
  GlobeAltIcon,
  IdentificationIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import MemberAtlasShell from '../components/MemberAtlasShell';
import MemberServerPicker from '../components/MemberServerPicker';

const DEFAULT_GUILD_SENTINEL = '__default__';

const MONTHS = [
  { value: '', label: 'Month...' },
  { value: '1', label: 'January', maxDay: 31 },
  { value: '2', label: 'February', maxDay: 29 },
  { value: '3', label: 'March', maxDay: 31 },
  { value: '4', label: 'April', maxDay: 30 },
  { value: '5', label: 'May', maxDay: 31 },
  { value: '6', label: 'June', maxDay: 30 },
  { value: '7', label: 'July', maxDay: 31 },
  { value: '8', label: 'August', maxDay: 31 },
  { value: '9', label: 'September', maxDay: 30 },
  { value: '10', label: 'October', maxDay: 31 },
  { value: '11', label: 'November', maxDay: 30 },
  { value: '12', label: 'December', maxDay: 31 },
];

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

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

const ALLOWED_AVATAR_HOSTS = new Set(['cdn.discordapp.com', 'media.discordapp.net']);

function isAllowedDiscordCdnUrl(raw) {
  const trimmed = (raw || '').trim();
  if (!trimmed) return true;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'https:') return false;
    if (parsed.username || parsed.password || parsed.port) return false;
    return ALLOWED_AVATAR_HOSTS.has(parsed.hostname.toLowerCase());
  } catch {
    return false;
  }
}

export default function MemberProfile() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;
  const [loading, setLoading] = useState(true);
  const [member, setMember] = useState(null);
  const [meta, setMeta] = useState(null);
  const [error, setError] = useState(null);
  const [saving, setSaving] = useState(false);
  const [optOutBusy, setOptOutBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));

  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);
  const activeGuildRef = useRef(selectedGuildId);
  const loadedGuildIdRef = useRef(null);
  const inFlightGuildIdRef = useRef(null);
  const guildSwitchEpochRef = useRef(0);
  const saveInFlightRef = useRef(false);
  const optOutInFlightRef = useRef(false);
  const deleteInFlightRef = useRef(false);

  // Form state
  const [displayName, setDisplayName] = useState('');
  const [pronouns, setPronouns] = useState('');
  const [bio, setBio] = useState('');
  const [location, setLocation] = useState('');
  const [timezone, setTimezone] = useState('');
  const [birthdayMonth, setBirthdayMonth] = useState('');
  const [birthdayDay, setBirthdayDay] = useState('');
  const [avatarUrl, setAvatarUrl] = useState('');

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const next = new URLSearchParams(searchParams);
    next.delete('auth_error');
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);

  const hydrateForm = useCallback((profile, me) => {
    setDisplayName(profile?.display_name || me?.display_name || me?.username || '');
    setPronouns(profile?.pronouns || '');
    setBio(profile?.bio || '');
    setLocation(profile?.location || '');
    setTimezone(profile?.timezone || '');
    setBirthdayMonth(profile?.birthday_month ? String(profile.birthday_month) : '');
    setBirthdayDay(profile?.birthday_day ? String(profile.birthday_day) : '');
    setAvatarUrl(profile?.avatar_url || '');
  }, []);

  const resetSessionState = useCallback(() => {
    loadedGuildIdRef.current = null;
    inFlightGuildIdRef.current = null;
    saveInFlightRef.current = false;
    optOutInFlightRef.current = false;
    deleteInFlightRef.current = false;
    setMember(null);
    setMeta(null);
    setError(null);
    setConfirmDelete(false);
    setSaving(false);
    setOptOutBusy(false);
    setDeleting(false);
    hydrateForm(null, null);
  }, [hydrateForm]);

  const loadProfile = useCallback(
    async (guildIdOverride = activeGuildRef.current) => {
      const targetGuildId = guildIdOverride ?? null;
      const seq = ++requestSeqRef.current;
      if (abortRef.current) {
        abortRef.current.abort();
      }
      const controller = new AbortController();
      abortRef.current = controller;
      inFlightGuildIdRef.current = targetGuildId || DEFAULT_GUILD_SENTINEL;

      setLoading(true);
      setError(null);
      let meResolved = false;
      try {
        const me = await apiFetch('/api/member/me', {
          suppressUnauthorized: true,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        meResolved = true;
        setMember(me);

        if (!targetGuildId && me?.guild_id) {
          inFlightGuildIdRef.current = me.guild_id;
          if (!activeGuildRef.current) {
            activeGuildRef.current = me.guild_id;
          }
        }

        const data = await apiFetch('/api/member/profile', {
          suppressUnauthorized: true,
          guildId: targetGuildId,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;

        const resolvedGuildId = data?.guild_id || targetGuildId || me?.guild_id || null;
        loadedGuildIdRef.current = resolvedGuildId;
        inFlightGuildIdRef.current = null;
        if (resolvedGuildId && !activeGuildRef.current) {
          activeGuildRef.current = resolvedGuildId;
        }

        setMeta(data);
        hydrateForm(data.profile, me);
        setError(null);
      } catch (err) {
        if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        inFlightGuildIdRef.current = null;
        loadedGuildIdRef.current = null;
        if (err.status === 401 || (!meResolved && err.status === 403)) {
          resetSessionState();
        } else if (err.status === 403) {
          setMeta(null);
          setError(err.message || 'You do not have access to your profile on this server.');
        } else {
          setError(err.message || 'Could not load your community profile right now.');
        }
      } finally {
        if (seq === requestSeqRef.current) setLoading(false);
      }
    },
    [hydrateForm, resetSessionState]
  );

  const handleSelectGuild = useCallback(
    (gid, _guild, opts = {}) => {
      if (
        opts.replace &&
        opts.isPrimaryFallback &&
        gid &&
        (inFlightGuildIdRef.current === DEFAULT_GUILD_SENTINEL ||
          inFlightGuildIdRef.current === gid ||
          loadedGuildIdRef.current === gid)
      ) {
        if (inFlightGuildIdRef.current === DEFAULT_GUILD_SENTINEL) {
          inFlightGuildIdRef.current = gid;
        }
        activeGuildRef.current = gid;
      }
      const next = new URLSearchParams(searchParams);
      if (gid) next.set('guild_id', gid);
      else next.delete('guild_id');
      setSearchParams(next, { replace: Boolean(opts.replace) });
    },
    [searchParams, setSearchParams]
  );

  // Sync guild state & clear transient modals/drafts on any guild change (including Back/Forward),
  // while skipping redundant reloads when bare /profile resolves to the already-loaded primary guild.
  useEffect(() => {
    document.title = 'My Community Profile · WLMN';

    if (
      selectedGuildId &&
      (selectedGuildId === loadedGuildIdRef.current ||
        selectedGuildId === inFlightGuildIdRef.current)
    ) {
      activeGuildRef.current = selectedGuildId;
      return;
    }

    activeGuildRef.current = selectedGuildId;
    loadedGuildIdRef.current = null;
    inFlightGuildIdRef.current = null;
    guildSwitchEpochRef.current += 1;
    saveInFlightRef.current = false;
    optOutInFlightRef.current = false;
    deleteInFlightRef.current = false;

    setConfirmDelete(false);
    setSaving(false);
    setOptOutBusy(false);
    setDeleting(false);
    setMeta(null);
    setError(null);
    loadProfile(selectedGuildId);
  }, [selectedGuildId, loadProfile]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const maxDayForMonth = MONTHS.find((m) => m.value === birthdayMonth)?.maxDay || 31;

  const handleSave = async (e) => {
    e.preventDefault();
    if (saveInFlightRef.current) return;
    if (birthdayMonth && !birthdayDay) {
      toast.error('Please pick both a birthday month and day, or clear the month.');
      return;
    }
    const trimmedAvatar = avatarUrl.trim();
    if (trimmedAvatar && !isAllowedDiscordCdnUrl(trimmedAvatar)) {
      toast.error(
        'Custom avatar URL must be an HTTPS link from cdn.discordapp.com or media.discordapp.net.'
      );
      return;
    }

    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    saveInFlightRef.current = true;
    setSaving(true);
    try {
      const res = await apiFetch('/api/member/profile', {
        method: 'PUT',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        body: JSON.stringify({
          display_name: displayName,
          pronouns: pronouns || null,
          bio: bio || null,
          location: location || null,
          timezone: timezone || null,
          birthday_month: birthdayMonth ? Number(birthdayMonth) : null,
          birthday_day: birthdayDay ? Number(birthdayDay) : null,
          avatar_url: trimmedAvatar || null,
        }),
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      setMeta(res);
      hydrateForm(res.profile, member);
      toast.success('Saved your community profile!');
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not save your profile.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        saveInFlightRef.current = false;
        setSaving(false);
      }
    }
  };

  const handleToggleBirthdayOptOut = async () => {
    if (!meta || optOutInFlightRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    optOutInFlightRef.current = true;
    setOptOutBusy(true);
    try {
      if (meta.birthday_opted_out) {
        await apiFetch('/api/member/privacy/restrictions/birthday_announcements', {
          method: 'DELETE',
          suppressUnauthorized: true,
          guildId: targetGuildId,
        });
        if (
          targetGuildId !== activeGuildRef.current ||
          startEpoch !== guildSwitchEpochRef.current
        ) {
          return;
        }
        toast.success('Birthday announcements resumed.');
      } else {
        await apiFetch('/api/member/privacy/restrictions', {
          method: 'POST',
          suppressUnauthorized: true,
          guildId: targetGuildId,
          body: JSON.stringify({ restriction_type: 'birthday_announcements' }),
        });
        if (
          targetGuildId !== activeGuildRef.current ||
          startEpoch !== guildSwitchEpochRef.current
        ) {
          return;
        }
        toast.success('Paused birthday announcements for your account.');
      }
      await loadProfile(targetGuildId);
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not update birthday preference.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        optOutInFlightRef.current = false;
        setOptOutBusy(false);
      }
    }
  };

  const handleDeleteProfile = async () => {
    if (deleteInFlightRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    deleteInFlightRef.current = true;
    setDeleting(true);
    try {
      await apiFetch('/api/member/profile', {
        method: 'DELETE',
        suppressUnauthorized: true,
        guildId: targetGuildId,
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      toast.success('Removed your community profile.');
      setConfirmDelete(false);
      await loadProfile(targetGuildId);
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not delete your profile.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        deleteInFlightRef.current = false;
        setDeleting(false);
      }
    }
  };

  const handleSignOut = async () => {
    try {
      await apiFetch('/api/auth/logout', { method: 'POST', suppressUnauthorized: true });
      resetSessionState();
    } catch (err) {
      toast.error(err.message || 'Could not sign out.');
    }
  };

  const handleDetectTimezone = () => {
    try {
      const detected = Intl.DateTimeFormat().resolvedOptions().timeZone;
      if (detected) {
        setTimezone(detected);
        toast.info(`Detected timezone: ${detected}`);
      }
    } catch {
      toast.error('Could not detect browser timezone automatically.');
    }
  };

  const effectiveGuildId = selectedGuildId || member?.guild_id || null;

  return (
    <>
      <MemberAtlasShell activePortal="profile" selectedGuildId={effectiveGuildId}>
        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
        />

        <div className="wlm-ledger rounded-2xl overflow-hidden divide-y divide-line">
          <header className="wlm-band-lagoon px-6 py-7 sm:px-8 sm:py-8 flex flex-wrap items-start justify-between gap-4">
            <div className="space-y-2 max-w-xl">
              <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.16em] text-band-lagoon-accent flex items-center gap-1.5">
                <IdentificationIcon className="h-4 w-4" aria-hidden="true" />
                WLMN · Community Profile
              </p>
              <h1 className="font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-lagoon-ink">
                My Community Profile
              </h1>
              <p className="text-sm text-band-lagoon-muted leading-relaxed">
                Customize how you want to be known and optionally add your birthday (month &amp; day
                only).
              </p>
            </div>
            {member && (
              <div className="flex items-center gap-3 shrink-0">
                <span className="text-xs text-band-lagoon-muted">
                  Signed in as{' '}
                  <strong className="text-band-lagoon-ink">
                    {member.display_name || member.username}
                  </strong>
                </span>
                <button
                  type="button"
                  onClick={handleSignOut}
                  className="wlm-pressable rounded-lg bg-band-lagoon-surface hover:opacity-90 border border-band-lagoon-line px-3 py-1.5 text-xs font-semibold text-band-lagoon-ink transition-opacity"
                >
                  Sign Out
                </button>
              </div>
            )}
          </header>

          <div className="bg-card p-6 sm:p-8 space-y-6">
            {authErrorParam && !member && (
              <div
                role="alert"
                className="p-3.5 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink text-sm"
              >
                {AUTH_ERROR_MESSAGES[authErrorParam] ||
                  'Discord sign-in could not be completed. Please try again.'}
              </div>
            )}

            {loading ? (
              <div className="py-10 text-center text-sm text-ink-muted">
                Loading your community profile...
              </div>
            ) : error ? (
              <div
                role="alert"
                className="rounded-xl bg-clay-bg border border-clay-border p-4 text-sm text-clay-ink flex items-center justify-between gap-3"
              >
                <span>{error}</span>
                <button
                  type="button"
                  onClick={() => loadProfile(selectedGuildId)}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent transition-opacity"
                >
                  Retry
                </button>
              </div>
            ) : !member ? (
              <div className="wlm-inset p-6 text-center space-y-4">
                <h2 className="font-atlas text-lg font-bold text-ink">
                  Sign in with Discord to edit your profile
                </h2>
                <p className="text-sm text-ink-secondary max-w-md mx-auto">
                  Your profile details are private by default and can be exported or erased anytime
                  under Privacy Settings.
                </p>
                <a
                  href={apiUrl(
                    `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                      withGuildQuery('/profile', selectedGuildId)
                    )}`
                  )}
                  className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-5 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                >
                  Sign in with Discord
                </a>
              </div>
            ) : (
              <form onSubmit={handleSave} className="space-y-5">
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                  <div>
                    <label
                      htmlFor="prof-name"
                      className="block text-xs font-medium text-ink-secondary mb-1.5"
                    >
                      Display Name *
                    </label>
                    <input
                      id="prof-name"
                      type="text"
                      required
                      maxLength={100}
                      value={displayName}
                      onChange={(e) => setDisplayName(e.target.value)}
                      className="w-full rounded-xl bg-inset border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                    />
                  </div>
                  <div>
                    <label
                      htmlFor="prof-pronouns"
                      className="block text-xs font-medium text-ink-secondary mb-1.5"
                    >
                      Pronouns (optional)
                    </label>
                    <input
                      id="prof-pronouns"
                      type="text"
                      maxLength={50}
                      value={pronouns}
                      onChange={(e) => setPronouns(e.target.value)}
                      placeholder="e.g. she/her, they/them"
                      className="w-full rounded-xl bg-inset border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                    />
                  </div>
                </div>

                <div>
                  <div className="flex items-center justify-between mb-1.5">
                    <label htmlFor="prof-bio" className="text-xs font-medium text-ink-secondary">
                      Bio (optional)
                    </label>
                    <span className="text-[11px] text-ink-muted tabular-nums">
                      {bio.length} / 500
                    </span>
                  </div>
                  <textarea
                    id="prof-bio"
                    rows={3}
                    maxLength={500}
                    value={bio}
                    onChange={(e) => setBio(e.target.value)}
                    placeholder="Share a bit about yourself..."
                    className="w-full rounded-xl bg-inset border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                  />
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                  <div>
                    <label
                      htmlFor="prof-location"
                      className="block text-xs font-medium text-ink-secondary mb-1.5"
                    >
                      Location (optional, private)
                    </label>
                    <input
                      id="prof-location"
                      type="text"
                      maxLength={100}
                      value={location}
                      onChange={(e) => setLocation(e.target.value)}
                      placeholder="e.g. Seattle, WA"
                      className="w-full rounded-xl bg-inset border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                    />
                  </div>
                  <div>
                    <div className="flex items-center justify-between mb-1.5">
                      <label htmlFor="prof-tz" className="text-xs font-medium text-ink-secondary">
                        Timezone (optional)
                      </label>
                      <button
                        type="button"
                        onClick={handleDetectTimezone}
                        className="inline-flex items-center gap-1 text-[11px] font-medium text-accent-ink hover:underline"
                      >
                        <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Auto-detect
                      </button>
                    </div>
                    <input
                      id="prof-tz"
                      type="text"
                      list="member-iana-tz"
                      maxLength={50}
                      value={timezone}
                      onChange={(e) => setTimezone(e.target.value)}
                      placeholder="America/New_York"
                      className="w-full rounded-xl bg-inset border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                    />
                    <datalist id="member-iana-tz">
                      {COMMON_TIMEZONES.map((tz) => (
                        <option key={tz} value={tz} />
                      ))}
                    </datalist>
                  </div>
                </div>

                <div className="wlm-inset p-4 space-y-3">
                  <div className="flex items-center gap-2 text-sm font-semibold text-ink">
                    <CakeIcon className="h-4 w-4 text-ochre-ink" aria-hidden="true" />
                    Optional Birthday (Month &amp; Day Only)
                  </div>
                  <div className="grid grid-cols-2 gap-3">
                    <select
                      aria-label="Birthday month"
                      value={birthdayMonth}
                      onChange={(e) => {
                        const nextM = e.target.value;
                        setBirthdayMonth(nextM);
                        if (!nextM) {
                          setBirthdayDay('');
                        } else {
                          const maxD = MONTHS.find((m) => m.value === nextM)?.maxDay || 31;
                          if (Number(birthdayDay) > maxD) setBirthdayDay(String(maxD));
                        }
                      }}
                      className="rounded-xl bg-card border border-line-strong px-3 py-2 text-sm text-ink focus:border-accent"
                    >
                      {MONTHS.map((m) => (
                        <option key={m.value || 'none'} value={m.value}>
                          {m.label}
                        </option>
                      ))}
                    </select>
                    <select
                      aria-label="Birthday day"
                      disabled={!birthdayMonth}
                      required={Boolean(birthdayMonth)}
                      value={birthdayDay}
                      onChange={(e) => setBirthdayDay(e.target.value)}
                      className="rounded-xl bg-card border border-line-strong px-3 py-2 text-sm text-ink disabled:opacity-40 focus:border-accent"
                    >
                      <option value="">Day...</option>
                      {Array.from({ length: maxDayForMonth }, (_, idx) => (
                        <option key={idx + 1} value={String(idx + 1)}>
                          {idx + 1}
                        </option>
                      ))}
                    </select>
                  </div>
                  {meta && (
                    <div className="flex flex-wrap items-center justify-between gap-2 pt-1 text-xs text-ink-muted">
                      <span>
                        {meta.birthday_opted_out
                          ? 'Birthday announcements are paused for your account.'
                          : meta.birthday_announcements_enabled
                            ? `Daily birthday wishes post using the server timezone (${meta.guild_timezone}).`
                            : 'Daily birthday announcements are currently turned off by server admins.'}
                      </span>
                      <button
                        type="button"
                        disabled={optOutBusy}
                        onClick={handleToggleBirthdayOptOut}
                        className="text-accent-ink hover:underline font-medium"
                      >
                        {optOutBusy
                          ? 'Updating...'
                          : meta.birthday_opted_out
                            ? 'Resume Birthday Wishes'
                            : 'Opt Out of Birthday Wishes'}
                      </button>
                    </div>
                  )}
                </div>

                <div>
                  <label
                    htmlFor="prof-avatar"
                    className="block text-xs font-medium text-ink-secondary mb-1.5"
                  >
                    Custom Avatar URL (Discord CDN HTTPS only, optional)
                  </label>
                  <input
                    id="prof-avatar"
                    type="url"
                    maxLength={500}
                    value={avatarUrl}
                    onChange={(e) => setAvatarUrl(e.target.value)}
                    placeholder="https://cdn.discordapp.com/avatars/..."
                    className="w-full rounded-xl bg-inset border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                  />
                  <p className="text-[11px] text-ink-muted mt-1">
                    Only HTTPS links hosted on{' '}
                    <code className="text-ink-secondary">cdn.discordapp.com</code> or{' '}
                    <code className="text-ink-secondary">media.discordapp.net</code> are accepted.
                  </p>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-line">
                  {meta?.profile ? (
                    <button
                      type="button"
                      onClick={() => setConfirmDelete(true)}
                      className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-xl text-xs font-semibold bg-clay-bg hover:bg-clay-fill text-clay-ink hover:text-on-accent border border-clay-border transition-colors"
                    >
                      <TrashIcon className="h-4 w-4" aria-hidden="true" />
                      Delete Profile
                    </button>
                  ) : (
                    <span />
                  )}
                  <button
                    type="submit"
                    disabled={saving || !displayName.trim()}
                    className="wlm-pressable px-5 py-2.5 rounded-xl text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50 transition-colors"
                  >
                    {saving ? 'Saving...' : 'Save Profile'}
                  </button>
                </div>
              </form>
            )}
          </div>
        </div>
      </MemberAtlasShell>

      <ConfirmDialog
        open={confirmDelete}
        variant="danger"
        title="Delete your community profile?"
        description="This permanently deletes your saved bio, location, timezone, pronouns, avatar URL, and birthday."
        confirmLabel="Delete My Profile"
        busy={deleting}
        onConfirm={handleDeleteProfile}
        onCancel={() => setConfirmDelete(false)}
      />
    </>
  );
}
