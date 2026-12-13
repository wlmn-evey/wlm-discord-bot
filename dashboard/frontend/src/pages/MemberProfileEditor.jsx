import { useEffect, useRef, useState } from 'react';
import { CakeIcon, GlobeAltIcon, IdentificationIcon } from '@heroicons/react/24/outline';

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

const inputStyle =
  'w-full min-w-0 min-h-11 rounded-xl bg-inset border border-line-strong px-3 py-2 text-base text-ink placeholder:text-ink-muted focus:border-accent aria-invalid:border-clay-ink';
const labelStyle = 'block text-sm font-semibold text-ink-secondary mb-1.5';
const secondaryButton =
  'wlm-pressable min-h-11 px-3 rounded-xl text-sm font-semibold border border-line-strong hover:bg-hover text-ink disabled:opacity-50';

function birthdayLabel(draft) {
  if (!draft.birthday_month || !draft.birthday_day) return '';
  return MONTHS[Number(draft.birthday_month)].label + ' ' + draft.birthday_day;
}

// The summary is private and local. Never send a partially typed avatar URL to the CDN.
export function ProfileSummary({ draft, saved, member }) {
  const [brokenAvatar, setBrokenAvatar] = useState(null);
  const pendingAvatar = Boolean(draft.avatar_url.trim() && draft.avatar_url.trim() !== saved?.avatar_url);
  const src = pendingAvatar ? null : (draft.avatar_url.trim() || member.avatar_url);
  const name = draft.display_name.trim();
  return (
    <div className="wlm-band-sage rounded-xl p-4 space-y-3 min-w-0 [overflow-wrap:anywhere]">
      <div className="flex gap-3 items-center">
        {src && src !== brokenAvatar && isAllowedDiscordCdnUrl(src) ? (
          <img
            src={src}
            alt=""
            referrerPolicy="no-referrer"
            onError={() => setBrokenAvatar(src)}
            className="size-12 rounded-full shrink-0 object-cover"
          />
        ) : (
          <IdentificationIcon aria-hidden="true" className="size-10 shrink-0" />
        )}
        <div className="min-w-0">
          <p className="font-atlas font-bold text-lg">{name || 'Add a display name'}</p>
          {draft.pronouns.trim() && <p className="text-sm">{draft.pronouns.trim()}</p>}
        </div>
      </div>
      {pendingAvatar && <p className="text-sm">Your new avatar will load after you save.</p>}
      {src && src === brokenAvatar && <p className="text-sm">This avatar did not load. Check the link.</p>}
      {draft.bio.trim() && <p className="whitespace-pre-wrap">{draft.bio.trim()}</p>}
      <dl className="grid gap-3 text-sm sm:grid-cols-3">
        {[
          ['Location', draft.location.trim()],
          ['Timezone', draft.timezone.trim()],
          ['Birthday', birthdayLabel(draft)],
        ].map(([label, value]) => (
          <div key={label}>
            <dt className="font-semibold">{label}</dt>
            <dd>{value || 'Not set'}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

export default function MemberProfileEditor({
  member, draft, meta, guild, busy, dirty, conflict, alert, deleteButton,
  onChange, onToggleBirthday, onSave, onDiscard,
}) {
  const [preview, setPreview] = useState(false);
  const [issue, setIssue] = useState(null);
  const previewRef = useRef(null);
  useEffect(() => {
    if (preview) previewRef.current?.focus();
  }, [preview]);
  const selectedMonth = MONTHS.find((month) => month.value === draft.birthday_month);
  const shared = meta.privacy_scope_shared ?? guild?.share_privacy_preferences;
  const network = meta.network_name || guild?.network_name || 'this network';
  const locked = Boolean(busy && busy !== 'birthday');
  const disabled = Boolean(busy || conflict);

  const update = (fields) => {
    if (issue && Object.hasOwn(fields, issue.key)) setIssue(null);
    onChange(fields);
  };

  const inputProps = (key, help) => ({
    id: 'prof-' + key,
    value: draft[key],
    onChange: (event) => update({ [key]: event.target.value }),
    'aria-invalid': issue?.key === key || undefined,
    'aria-describedby': [help, issue?.key === key && 'prof-issue'].filter(Boolean).join(' ') || undefined,
    className: inputStyle,
  });

  const issueFor = (key) =>
    issue?.key === key && (
      <p id="prof-issue" role="alert" className="mt-1 text-sm font-semibold text-clay-ink">
        {issue.text}
      </p>
    );

  const handleSubmit = (event) => {
    event.preventDefault();
    if (disabled) return;
    const invalid = (key, text) => {
      setIssue({ key, text });
      event.currentTarget.elements.namedItem('prof-' + key)?.focus();
    };
    if (!draft.display_name.trim()) {
      invalid('display_name', 'Enter the name you want to use on this server.');
      return;
    }
    if (!isAllowedDiscordCdnUrl(draft.avatar_url)) {
      invalid('avatar_url', 'Use an HTTPS link from a Discord host listed above, or clear this field.');
      return;
    }
    const zone = draft.timezone.trim();
    if (zone && (!/^[\w+./-]+$/.test(zone) || zone.includes('..') || zone.startsWith('/') || zone.endsWith('/'))) {
      invalid('timezone', 'Use a timezone such as America/New_York, try Auto-detect, or clear the field.');
      return;
    }
    if (draft.birthday_month && !draft.birthday_day) {
      invalid('birthday_day', 'Choose a day or clear your birthday.');
      return;
    }
    setIssue(null);
    onSave();
  };

  const detectTimezone = () => {
    try {
      const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
      if (zone) {
        update({ timezone: zone });
        document.getElementById('prof-timezone')?.focus();
        return;
      }
    } catch {
      // Some browsers disable location-derived timezone information.
    }
    setIssue({ key: 'timezone', text: 'Could not detect a timezone. Select one or leave it blank.' });
  };

  return (
    <form noValidate autoComplete="off" onSubmit={handleSubmit} className="space-y-5">
      <div className="space-y-1.5">
        <h2 className="font-atlas text-xl font-bold text-ink">
          {meta.profile ? 'Edit your profile' : 'Create your profile'}
        </h2>
        <p className="text-sm text-ink-secondary">
          {meta.profile ? 'Edits apply to this server only.' : 'Only your display name is required.'}{' '}
          You, server moderators and administrators can see saved details.
          The <code>/profile view</code> command shows your card only to you.
        </p>
      </div>

      <fieldset disabled={locked || conflict} className="min-w-0 space-y-4">
        <legend className="sr-only">About you</legend>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div>
            <label htmlFor="prof-display_name" className={labelStyle}>Display Name (required)</label>
            <input {...inputProps('display_name')} required maxLength={100} />
            {issueFor('display_name')}
          </div>
          <div>
            <label htmlFor="prof-pronouns" className={labelStyle}>Pronouns (optional)</label>
            <input {...inputProps('pronouns')} maxLength={50} placeholder="e.g. she/her, they/them" />
          </div>
        </div>
        <div>
          <div className="flex items-baseline justify-between gap-2">
            <label htmlFor="prof-bio" className={labelStyle}>Bio (optional)</label>
            <span id="prof-bio-length" className="text-xs text-ink-muted tabular-nums">
              {draft.bio.length} / 500
            </span>
          </div>
          <textarea
            {...inputProps('bio', 'prof-bio-length')}
            rows={3}
            maxLength={500}
            placeholder="Share a bit about yourself…"
          />
        </div>
        <div>
          <label htmlFor="prof-avatar_url" className={labelStyle}>Custom Avatar URL (optional)</label>
          <input
            {...inputProps('avatar_url', 'prof-avatar-help')}
            type="url"
            maxLength={500}
            placeholder="https://cdn.discordapp.com/avatars/…"
            autoCapitalize="none"
            spellCheck={false}
          />
          <p id="prof-avatar-help" className="mt-1.5 text-sm text-ink-secondary">
            Leave blank to use your Discord avatar. Custom links must use HTTPS on{' '}
            <code>cdn.discordapp.com</code> or <code>media.discordapp.net</code>.
          </p>
          {issueFor('avatar_url')}
        </div>
      </fieldset>

      <fieldset disabled={locked || conflict} className="min-w-0 border-t border-line pt-4">
        <legend className="sr-only">Location and time</legend>
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 sm:items-start">
          <div>
            <label htmlFor="prof-location" className="flex items-center min-h-11 text-sm font-semibold text-ink-secondary">
              Location (optional, visible to profile staff)
            </label>
            <input {...inputProps('location')} maxLength={100} placeholder="e.g. Pacific Northwest" />
          </div>
          <div>
            <div className="flex flex-wrap items-center gap-x-2 justify-between">
              <label htmlFor="prof-timezone" className="text-sm font-semibold text-ink-secondary">
                Timezone (optional)
              </label>
              <button
                type="button"
                onClick={detectTimezone}
                className="inline-flex min-h-11 items-center gap-1 text-sm font-semibold text-accent-ink hover:underline"
              >
                <GlobeAltIcon className="size-4" aria-hidden="true" />
                Auto-detect
              </button>
            </div>
            <input {...inputProps('timezone')} list="member-iana-tz" maxLength={50} placeholder="America/New_York" />
            <datalist id="member-iana-tz">
              {COMMON_TIMEZONES.map((tz) => <option key={tz} value={tz} />)}
            </datalist>
            {issueFor('timezone')}
          </div>
        </div>
      </fieldset>

      <fieldset disabled={locked || conflict} className="min-w-0 wlm-inset p-3 sm:p-5 space-y-3">
        <legend className="sr-only">Birthday and wishes</legend>
        <h3 className="flex items-center gap-2 font-atlas text-lg font-bold text-ink">
          <CakeIcon className="size-5 shrink-0 text-ochre-ink" aria-hidden="true" />
          Birthday (optional)
        </h3>
        <p id="prof-birthday-help" className="text-sm text-ink-secondary">
          Staff who manage profiles can see this date even if you opt out of birthday wishes.
          When wishes are on, the server can mention you in a birthday post. We only save the month and day.
        </p>
        <div className="flex flex-wrap gap-x-3 gap-y-1 items-center">
          <div className="grid w-full min-w-0 grid-cols-[minmax(0,3fr)_minmax(0,2fr)] gap-2 sm:max-w-sm">
            <select
              {...inputProps('birthday_month', 'prof-birthday-help')}
              aria-label="Birthday month"
              onChange={(e) => {
                const month = e.target.value;
                const max = MONTHS.find((m) => m.value === month)?.maxDay;
                // Never silently replace a member's birthday with a different date.
                const day = max && Number(draft.birthday_day) <= max ? draft.birthday_day : '';
                update({ birthday_month: month, birthday_day: day });
              }}
            >
              {MONTHS.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
            </select>
            <select
              {...inputProps('birthday_day', 'prof-birthday-help')}
              aria-label="Birthday day"
              disabled={!draft.birthday_month}
              required={Boolean(draft.birthday_month)}
            >
              <option value="">Day…</option>
              {Array.from({ length: selectedMonth?.maxDay || 0 }, (_, idx) => (
                <option key={idx + 1} value={String(idx + 1)}>{idx + 1}</option>
              ))}
            </select>
          </div>
          {draft.birthday_month && (
            <button
              type="button"
              className="min-h-11 text-sm font-semibold text-accent-ink hover:underline"
              onClick={() => {
                update({ birthday_month: '', birthday_day: '' });
                document.getElementById('prof-birthday_month')?.focus();
              }}
            >
              Clear birthday
            </button>
          )}
        </div>
        {issueFor('birthday_day')}
        {draft.birthday_month === '2' && draft.birthday_day === '29' && (
          <p className="text-sm text-ink-secondary">In years without February 29, birthday posts go out on February 28.</p>
        )}
        {meta.profile?.birthday_month && !draft.birthday_month && (
          <p role="status" className="text-sm text-ink-secondary">Save your profile to remove the birthday.</p>
        )}
        <div className="pt-3 border-t border-line flex flex-wrap justify-between items-center gap-3">
          <div className="min-w-0 flex-auto basis-72 space-y-1">
            <p className="text-sm font-semibold text-ink" role="status">
              {meta.birthday_opted_out
                ? 'You paused birthday wishes.'
                : meta.birthday_announcements_enabled
                  ? 'You allow birthday posts. They use server time (' + meta.guild_timezone + ').'
                  : 'You allow wishes. This server has birthday posts turned off.'}
            </p>
            <p className="text-sm text-ink-secondary" id="prof-birthday-scope">
              {shared
                ? 'Changing wishes takes effect immediately across linked servers in ' + network + '.'
                : 'Changing wishes takes effect immediately.'}{' '}
              This does not save profile edits.
            </p>
          </div>
          <button
            type="button"
            disabled={disabled}
            aria-describedby="prof-birthday-scope"
            onClick={onToggleBirthday}
            className={secondaryButton}
          >
            {busy === 'birthday' ? 'Updating…' : meta.birthday_opted_out ? 'Resume Birthday Wishes' : 'Opt Out of Birthday Wishes'}
          </button>
        </div>
      </fieldset>

      {alert}
      {preview && (
        <section
          ref={previewRef}
          tabIndex={-1}
          id="prof-preview"
          aria-label="Profile preview"
          className="space-y-2 rounded-xl scroll-mt-5"
        >
          <h3 className="font-atlas font-bold text-lg text-ink">Profile preview</h3>
          <ProfileSummary draft={draft} member={member} saved={meta.profile} />
        </section>
      )}
      <div className="flex flex-wrap items-center gap-3 border-t border-line pt-4">
        <p role="status" className="mr-auto text-sm text-ink-secondary">
          {conflict ? 'Reload needed' : dirty ? 'Unsaved changes' : meta.profile ? 'Profile saved' : 'No profile saved yet'}
        </p>
        <button
          type="button"
          aria-controls={preview ? 'prof-preview' : undefined}
          aria-expanded={preview}
          onClick={() => setPreview((prev) => !prev)}
          className={secondaryButton}
        >
          {preview ? 'Hide preview' : 'Preview profile'}
        </button>
        <button
          type="submit"
          disabled={disabled || (Boolean(meta.profile) && !dirty)}
          className="wlm-pressable w-full sm:w-auto min-h-11 px-5 py-2.5 rounded-xl text-base font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
        >
          {busy === 'save' ? 'Saving…' : meta.profile ? 'Save Profile' : 'Create Profile'}
        </button>
      </div>
      {(deleteButton || (dirty && !conflict)) && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          {dirty && !conflict && (
            <button
              type="button"
              disabled={Boolean(busy)}
              onClick={() => { setIssue(null); onDiscard(); }}
              className="min-h-11 px-2 text-sm font-semibold text-ink-secondary hover:underline"
            >
              Discard edits
            </button>
          )}
          {deleteButton}
        </div>
      )}
    </form>
  );
}
