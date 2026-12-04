import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  CakeIcon,
  GlobeAltIcon,
  IdentificationIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import { BrandBadge } from '../components/BrandLogo';
import MemberServerPicker from '../components/MemberServerPicker';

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
  const [authErrorParam] = useState(() =>
    new URLSearchParams(window.location.search).get('auth_error')
  );
  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    if (params.has('auth_error')) {
      params.delete('auth_error');
      const next = params.toString();
      window.history.replaceState(
        {},
        '',
        `${window.location.pathname}${next ? `?${next}` : ''}${window.location.hash}`
      );
    }
  }, []);

  const handleSelectGuild = useCallback(
    (gid, _guild, opts = {}) => {
      const next = new URLSearchParams(searchParams);
      if (gid) next.set('guild_id', gid);
      else next.delete('guild_id');
      setSearchParams(next, { replace: Boolean(opts.replace) });
      setConfirmDelete(false);
      setError(null);
    },
    [searchParams, setSearchParams]
  );

  // Form state
  const [displayName, setDisplayName] = useState('');
  const [pronouns, setPronouns] = useState('');
  const [bio, setBio] = useState('');
  const [location, setLocation] = useState('');
  const [timezone, setTimezone] = useState('');
  const [birthdayMonth, setBirthdayMonth] = useState('');
  const [birthdayDay, setBirthdayDay] = useState('');
  const [avatarUrl, setAvatarUrl] = useState('');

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
    setMember(null);
    setMeta(null);
    setError(null);
    setConfirmDelete(false);
    hydrateForm(null, null);
  }, [hydrateForm]);

  const loadProfile = useCallback(async () => {
    const seq = ++requestSeqRef.current;
    if (abortRef.current) {
      abortRef.current.abort();
    }
    const controller = new AbortController();
    abortRef.current = controller;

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

      const data = await apiFetch('/api/member/profile', {
        suppressUnauthorized: true,
        guildId: selectedGuildId,
        signal: controller.signal,
      });
      if (seq !== requestSeqRef.current) return;
      setMeta(data);
      hydrateForm(data.profile, me);
      setError(null);
    } catch (err) {
      if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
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
  }, [selectedGuildId, hydrateForm, resetSessionState]);

  useEffect(() => {
    document.title = 'My Community Profile · WLM Community';
    loadProfile();
    return () => {
      if (abortRef.current) {
        abortRef.current.abort();
      }
    };
  }, [loadProfile]);

  const maxDayForMonth =
    MONTHS.find((m) => m.value === birthdayMonth)?.maxDay || 31;

  const handleSave = async (e) => {
    e.preventDefault();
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
    try {
      setSaving(true);
      const res = await apiFetch('/api/member/profile', {
        method: 'PUT',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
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
      setMeta(res);
      hydrateForm(res.profile, member);
      toast.success('Saved your community profile!');
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not save your profile.');
      }
    } finally {
      setSaving(false);
    }
  };

  const handleToggleBirthdayOptOut = async () => {
    if (!meta || optOutBusy) return;
    setOptOutBusy(true);
    try {
      if (meta.birthday_opted_out) {
        await apiFetch('/api/member/privacy/restrictions/birthday_announcements', {
          method: 'DELETE',
          suppressUnauthorized: true,
          guildId: selectedGuildId,
        });
        toast.success('Birthday announcements resumed.');
      } else {
        await apiFetch('/api/member/privacy/restrictions', {
          method: 'POST',
          suppressUnauthorized: true,
          guildId: selectedGuildId,
          body: JSON.stringify({ restriction_type: 'birthday_announcements' }),
        });
        toast.success('Paused birthday announcements for your account.');
      }
      await loadProfile();
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not update birthday preference.');
      }
    } finally {
      setOptOutBusy(false);
    }
  };

  const handleDeleteProfile = async () => {
    try {
      setDeleting(true);
      await apiFetch('/api/member/profile', {
        method: 'DELETE',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
      });
      toast.success('Removed your community profile.');
      setConfirmDelete(false);
      await loadProfile();
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not delete your profile.');
      }
    } finally {
      setDeleting(false);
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

  return (
    <div className="min-h-screen bg-gray-900 text-gray-100 py-10 px-4 sm:px-6">
      <div className="max-w-2xl mx-auto space-y-6">
        <div className="flex flex-wrap items-center justify-between gap-3 pb-1 border-b border-gray-800">
          <Link to="/" className="inline-flex items-center gap-2.5 text-white hover:text-indigo-200 transition">
            <BrandBadge size="sm" />
            <span className="text-sm font-semibold tracking-tight">Wanna Learn More Network</span>
          </Link>
          <Link to="/" className="text-sm text-gray-400 hover:text-gray-200">
            Staff Dashboard
          </Link>
        </div>
        <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
          <div className="flex items-center gap-4">
            <Link to={withGuildQuery('/privacy', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              My Privacy Settings
            </Link>
            <Link to={withGuildQuery('/appeals', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              Moderation Appeals
            </Link>
            <Link to={withGuildQuery('/donate', selectedGuildId)} className="text-amber-300 hover:text-amber-200">
              Support &amp; Claim Role
            </Link>
          </div>
        </div>

        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
        />

        <div className="bg-gray-800 border border-gray-700 rounded-2xl p-6 sm:p-8 shadow-xl space-y-6">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="flex items-center gap-3.5">
              <div className="p-3 rounded-xl bg-indigo-500/15 border border-indigo-500/30 text-indigo-300">
                <IdentificationIcon className="h-7 w-7" />
              </div>
              <div>
                <h1 className="text-2xl font-bold text-white">My Community Profile</h1>
                <p className="text-sm text-gray-400">
                  Customize how you want to be known and optionally add your birthday (month &amp; day
                  only).
                </p>
              </div>
            </div>
            {member && (
              <div className="flex items-center gap-3">
                <span className="text-sm text-gray-300">
                  Signed in as <strong className="text-white">{member.display_name || member.username}</strong>
                </span>
                <button
                  type="button"
                  onClick={handleSignOut}
                  className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3 py-1.5 text-xs font-semibold text-gray-100"
                >
                  Sign Out
                </button>
              </div>
            )}
          </div>

          {authErrorParam && !member && (
            <div className="p-3.5 rounded-xl bg-amber-900/40 border border-amber-600/60 text-amber-200 text-sm">
              {AUTH_ERROR_MESSAGES[authErrorParam] ||
                'Discord sign-in could not be completed. Please try again.'}
            </div>
          )}

          {loading ? (
            <div className="py-10 text-center text-sm text-gray-400">
              Loading your community profile...
            </div>
          ) : error ? (
            <div
              role="alert"
              className="rounded-xl bg-red-950/60 border border-red-700 p-4 text-sm text-red-200 flex items-center justify-between gap-3"
            >
              <span>{error}</span>
              <button
                type="button"
                onClick={loadProfile}
                className="px-3 py-1 rounded-lg text-xs font-semibold bg-red-800 hover:bg-red-700 text-white"
              >
                Retry
              </button>
            </div>
          ) : !member ? (
            <div className="bg-gray-900/70 border border-gray-700 rounded-xl p-6 text-center space-y-4">
              <h2 className="text-lg font-semibold text-white">
                Sign in with Discord to edit your profile
              </h2>
              <p className="text-sm text-gray-300 max-w-md mx-auto">
                Your profile details are private by default and can be exported or erased anytime
                under Privacy Settings.
              </p>
              <a
                href={apiUrl(
                  `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                    withGuildQuery('/profile', selectedGuildId)
                  )}`
                )}
                className="inline-flex items-center justify-center rounded-lg bg-indigo-600 hover:bg-indigo-500 px-5 py-2.5 text-sm font-semibold text-white transition"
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
                    className="block text-xs font-medium text-gray-300 mb-1.5"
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
                  />
                </div>
                <div>
                  <label
                    htmlFor="prof-pronouns"
                    className="block text-xs font-medium text-gray-300 mb-1.5"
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                  />
                </div>
              </div>

              <div>
                <div className="flex items-center justify-between mb-1.5">
                  <label htmlFor="prof-bio" className="text-xs font-medium text-gray-300">
                    Bio (optional)
                  </label>
                  <span className="text-[11px] text-gray-400">{bio.length} / 500</span>
                </div>
                <textarea
                  id="prof-bio"
                  rows={3}
                  maxLength={500}
                  value={bio}
                  onChange={(e) => setBio(e.target.value)}
                  placeholder="Share a bit about yourself..."
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                />
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <div>
                  <label
                    htmlFor="prof-location"
                    className="block text-xs font-medium text-gray-300 mb-1.5"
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                  />
                </div>
                <div>
                  <div className="flex items-center justify-between mb-1.5">
                    <label htmlFor="prof-tz" className="text-xs font-medium text-gray-300">
                      Timezone (IANA, optional)
                    </label>
                    <button
                      type="button"
                      onClick={handleDetectTimezone}
                      className="inline-flex items-center gap-1 text-[11px] text-indigo-300 hover:text-indigo-200"
                    >
                      <GlobeAltIcon className="h-3.5 w-3.5" />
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
                    className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                  />
                  <datalist id="member-iana-tz">
                    {COMMON_TIMEZONES.map((tz) => (
                      <option key={tz} value={tz} />
                    ))}
                  </datalist>
                </div>
              </div>

              <div className="rounded-xl bg-gray-900/60 border border-gray-700 p-4 space-y-3">
                <div className="flex items-center gap-2 text-sm font-semibold text-white">
                  <CakeIcon className="h-4 w-4 text-amber-300" />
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
                    className="rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white"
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
                    className="rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-40"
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
                  <div className="flex flex-wrap items-center justify-between gap-2 pt-1 text-xs text-gray-400">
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
                      className="text-indigo-300 hover:text-indigo-200 font-medium"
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
                  className="block text-xs font-medium text-gray-300 mb-1.5"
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
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                />
                <p className="text-[11px] text-gray-400 mt-1">
                  Only HTTPS links hosted on <code className="text-gray-300">cdn.discordapp.com</code> or{' '}
                  <code className="text-gray-300">media.discordapp.net</code> are accepted.
                </p>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-gray-700">
                {meta?.profile ? (
                  <button
                    type="button"
                    onClick={() => setConfirmDelete(true)}
                    className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-red-900/40 hover:bg-red-700 text-red-200 border border-red-700/60 transition"
                  >
                    <TrashIcon className="h-4 w-4" />
                    Delete Profile
                  </button>
                ) : (
                  <span />
                )}
                <button
                  type="submit"
                  disabled={saving || !displayName.trim()}
                  className="px-5 py-2.5 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50 transition"
                >
                  {saving ? 'Saving...' : 'Save Profile'}
                </button>
              </div>
            </form>
          )}
        </div>
      </div>

      <ConfirmDialog
        open={confirmDelete}
        variant="danger"
        title="Delete your community profile?"
        description="This permanently removes your saved bio, location, timezone, pronouns, avatar URL, and birthday from the community profile table."
        confirmLabel="Delete My Profile"
        busy={deleting}
        onConfirm={handleDeleteProfile}
        onCancel={() => setConfirmDelete(false)}
      />
    </div>
  );
}
