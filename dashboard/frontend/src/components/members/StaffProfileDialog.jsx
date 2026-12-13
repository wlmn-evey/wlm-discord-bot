import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { XMarkIcon } from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import ModalPortal from '../ModalPortal';
import { useModalEscape } from '../modalStack';

export function ProfileAvatar({ src, name, size = 'sm' }) {
  const [failedSrc, setFailedSrc] = useState(null);
  const dim = size === 'lg' ? 'h-12 w-12 text-base' : 'h-8 w-8 text-xs';
  if (src && failedSrc !== src) {
    return (
      <img
        src={src}
        alt=""
        referrerPolicy="no-referrer"
        onError={() => setFailedSrc(src)}
        className={`${dim} rounded-full border border-line object-cover shrink-0`}
      />
    );
  }
  return (
    <span
      aria-hidden="true"
      className={`${dim} rounded-full bg-accent-soft border border-accent-border text-accent-ink font-semibold inline-flex items-center justify-center shrink-0`}
    >
      {Array.from(name?.trim() || '?')[0].toUpperCase()}
    </span>
  );
}

function formatBirthday(month, day) {
  if (!month || !day) return 'Not set';
  // Use a leap year for February 29. Do not add or display a birth year.
  return new Date(Date.UTC(2000, month - 1, day)).toLocaleDateString('en-US', {
    month: 'long', day: 'numeric', timeZone: 'UTC',
  });
}

// Both directory and dossier mount this only after an explicit inspection.
// Closing destroys all private fields and aborts any outstanding request.
export default function StaffProfileDialog({ userId, onClose, onOpenDossier }) {
  const { guildId } = useGuildMetadata();
  const panel = useRef(null);
  const titleId = useId();
  const request = useAbortableRequest();
  const [details, setDetails] = useState(null);
  const [error, setError] = useState(null);
  useFocusTrap(panel, true);
  useModalEscape(true, onClose);

  const load = useCallback(async () => {
    const { signal, isCurrent } = request.begin();
    setError(null);
    setDetails(null);
    try {
      const result = await apiFetch(`/api/admin/member-profiles/${encodeURIComponent(userId)}`, {
        guildId,
        signal,
      });
      if (!isCurrent()) return;
      if (result?.profile?.user_id !== userId || result.profile.guild_id !== guildId) {
        setError('Could not verify the member and server for this profile.');
        return;
      }
      setDetails(result);
    } catch (err) {
      if (isCurrent() && !isAbortError(err)) {
        setError(err.status === 404
          ? 'This profile is no longer available. Close this window and refresh the list.'
          : 'Could not load this profile. Check your connection and staff access.');
      }
    }
  }, [request, userId, guildId]);
  useEffect(() => {
    load();
    return request.abort;
  }, [load, request]);

  const profile = details?.profile;
  return (
    <ModalPortal>
      <div className="fixed inset-0 z-[60] flex items-center justify-center p-4"
        role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="fixed inset-0 backdrop-blur-[2px]" style={{ backgroundColor: 'var(--scrim)' }}
          onClick={onClose} aria-hidden="true" />
        <div ref={panel} tabIndex={-1}
          className="wlm-popover relative z-10 w-full max-w-lg min-w-0 max-h-[calc(100dvh-2rem)] overflow-y-auto overscroll-contain [overflow-wrap:anywhere] rounded-2xl p-4 sm:p-6 space-y-4 focus:outline-none">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h2 id={titleId} className="font-display text-lg font-bold text-ink">Member profile details</h2>
              <p className="text-sm text-ink-secondary">
                Read-only for moderators and admins. Only the member can edit this profile.
              </p>
            </div>
            <button type="button" onClick={onClose}
              className="wlm-pressable min-h-11 min-w-11 inline-flex items-center justify-center text-ink-muted hover:text-ink hover:bg-hover rounded-lg"
              aria-label="Close profile detail">
              <XMarkIcon className="h-5 w-5" aria-hidden="true" />
            </button>
          </div>
          {error ? (
            <div className="p-3 rounded-lg bg-ochre-bg text-sm text-ochre-ink" role="alert">
              <p>{error}</p>
              <button type="button" onClick={load} className="min-h-11 font-semibold underline">Retry</button>
            </div>
          ) : !profile ? (
            <p role="status" className="text-sm text-ink-secondary">Loading profile…</p>
          ) : (
            <>
              <div className="flex items-center gap-3">
                <ProfileAvatar src={profile.avatar_url} name={profile.display_name} size="lg" />
                <div className="min-w-0">
                  <h3 className="text-base font-bold text-ink">{profile.display_name}</h3>
                  <p className="text-xs text-ink-muted font-mono">{profile.user_id}</p>
                </div>
              </div>
              <dl className="grid grid-cols-1 sm:grid-cols-2 gap-x-4 gap-y-3 text-sm border-y border-line py-4">
                {[
                  ['Pronouns', profile.pronouns],
                  ['Birthday', formatBirthday(profile.birthday_month, profile.birthday_day)],
                  ['Location', profile.location],
                  ['Time zone', profile.timezone],
                  ['Bio', profile.bio],
                ].map(([label, value]) => (
                  <div key={label} className={label === 'Bio' ? 'sm:col-span-2' : ''}>
                    <dt className="text-ink-muted">{label}</dt>
                    <dd className="text-ink font-medium whitespace-pre-wrap">
                      {value || 'Not set'}
                      {label === 'Birthday' && details.birthday_opted_out && (
                        <span className="block text-ochre-ink">Opted out of announcements</span>
                      )}
                    </dd>
                  </div>
                ))}
              </dl>
            </>
          )}
          <div className="flex flex-wrap justify-end gap-2">
            <button type="button" onClick={onClose} className="wlm-pressable min-h-11 px-3 py-2 rounded-lg text-sm font-semibold bg-inset hover:bg-hover text-ink border border-line">
              Close
            </button>
            {profile && onOpenDossier && (
              <button type="button" onClick={() => {
                onClose();
                onOpenDossier(profile.user_id, profile.display_name);
              }} className="wlm-pressable min-h-11 px-3 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent">
                Open Staff Dossier
              </button>
            )}
          </div>
        </div>
      </div>
    </ModalPortal>
  );
}
