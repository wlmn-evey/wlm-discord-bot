import { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useLocation, useSearchParams } from 'react-router-dom';
import { TrashIcon } from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, isPortalGuildId, portalGuildId, withGuildQuery } from '../api';
import { memberServerForRequest } from './memberPageScope';
import { useToast } from '../context/ToastContext';
import { useDirtyNavigationBlocker } from '../hooks/useDirtyNavigationBlocker';
import ConfirmDialog from '../components/ConfirmDialog';
import MemberAtlasShell from '../components/MemberAtlasShell';
import MemberServerPicker from '../components/MemberServerPicker';
import MemberProfileEditor, { ProfileSummary } from './MemberProfileEditor';

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

function profileFields(profile, member) {
  return {
    display_name: profile?.display_name || member?.display_name || member?.username || '',
    pronouns: profile?.pronouns || '',
    bio: profile?.bio || '',
    location: profile?.location || '',
    timezone: profile?.timezone || '',
    birthday_month: String(profile?.birthday_month || ''),
    birthday_day: String(profile?.birthday_day || ''),
    avatar_url: profile?.avatar_url || '',
  };
}

function checkProfile(data, target, member) {
  if (
    !isPortalGuildId(data?.guild_id) ||
    data.guild_id !== target ||
    !member?.user_id || data.user_id !== member.user_id ||
    (!data.paused && data.profile !== null && !data.profile?.display_name) ||
    (data.profile?.guild_id && data.profile.guild_id !== data.guild_id) ||
    (data.profile?.user_id && data.profile.user_id !== member.user_id) ||
    (!data.paused && data.has_saved_profile && !data.profile)
  ) {
    throw new Error('We could not verify the account and server for this profile. Please try again.');
  }
}

export default function MemberProfile() {
  const toast = useToast();
  const route = useLocation();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = portalGuildId(searchParams);
  const invalidGuild = selectedGuildId !== null && !isPortalGuildId(selectedGuildId);
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));
  const [member, setMember] = useState(null);
  const [activeGuild, setActiveGuild] = useState(null);
  const [meta, setMeta] = useState(null);
  const [draft, setDraft] = useState(profileFields);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [actionError, setActionError] = useState(null);
  const [conflict, setConflict] = useState(false);
  const [busy, setBusy] = useState(null);
  const [pendingNav, setPendingNav] = useState(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const bypassGuardRef = useRef(false);
  const sequence = useRef(0);
  const controller = useRef(null);
  const requestedGuild = useRef(null);
  const mutation = useRef(null);
  const alertRef = useRef(null);

  const effectiveGuildId = selectedGuildId ?? meta?.guild_id ?? member?.guild_id ?? null;
  const guild = activeGuild?.guild_id === effectiveGuildId ? activeGuild : null;
  const destination = guild?.name || (effectiveGuildId ? 'server ' + effectiveGuildId : 'this server');
  const hasSaved = meta?.has_saved_profile ?? Boolean(meta?.profile);
  const canEdit = meta?.is_guild_member ?? guild?.is_member ?? member?.is_guild_member;
  const original = profileFields(meta?.profile, member);
  const dirty = Boolean(
    meta && !meta.paused && canEdit && Object.keys(original).some((key) => original[key] !== draft[key])
  );

  useDirtyNavigationBlocker(
    dirty && busy !== 'save' && busy !== 'delete' && busy !== 'logout',
    route, setPendingNav, bypassGuardRef, { watchGuild: true }
  );

  useEffect(() => {
    if (!dirty) return;
    const warn = (event) => {
      event.preventDefault();
      event.returnValue = true;
    };
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [dirty]);

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const clean = new URLSearchParams(searchParams);
    clean.delete('auth_error');
    setSearchParams(clean, { replace: true });
  }, [searchParams, setSearchParams]);

  const clearEditor = useCallback(() => {
    setMeta(null);
    setDraft(profileFields());
    setError(null);
    setActionError(null);
    setConflict(false);
    setConfirmDelete(false);
    setPendingNav(null);
    mutation.current = null;
    setBusy(null);
  }, []);

  const clearSession = useCallback(() => {
    sequence.current += 1;
    controller.current?.abort();
    requestedGuild.current = null;
    clearEditor();
    setActiveGuild(null);
    setMember(null);
    setLoading(false);
  }, [clearEditor]);

  const loadProfile = useCallback(async (target) => {
    const seq = ++sequence.current;
    controller.current?.abort();
    controller.current = new AbortController();
    const { signal } = controller.current;
    requestedGuild.current = target;
    clearEditor();
    setMember(null);
    setLoading(true);
    try {
      const me = await apiFetch('/api/member/me', {
        suppressUnauthorized: true, guildId: target, signal,
      });
      if (seq !== sequence.current) return;
      // On a bare profile URL pin the next request to the same server even
      // if the default server changes while the account is loading.
      const resolved = memberServerForRequest(target, me);
      setMember(me);
      requestedGuild.current = resolved;
      const data = await apiFetch('/api/member/profile', {
        suppressUnauthorized: true, guildId: resolved, signal,
      });
      if (seq !== sequence.current) return;
      checkProfile(data, resolved, me);
      requestedGuild.current = data.guild_id;
      setMeta(data);
      setDraft(profileFields(data.paused ? null : data.profile, me));
    } catch (err) {
      if (err.name === 'AbortError' || seq !== sequence.current) return;
      if (err.status === 401) {
        clearSession();
      } else {
        setError(err.message || 'Could not load your profile. Please try again.');
      }
    } finally {
      if (seq === sequence.current) setLoading(false);
    }
  }, [clearEditor, clearSession]);

  useEffect(() => {
    document.title = 'My Community Profile · WLMN';
    return () => {
      sequence.current += 1;
      controller.current?.abort();
      requestedGuild.current = null;
    };
  }, []);

  useEffect(() => {
    if (invalidGuild) {
      clearSession();
      return;
    }
    // The server picker updates a bare URL once its primary server resolves.
    if (selectedGuildId && requestedGuild.current === selectedGuildId) return;
    loadProfile(selectedGuildId);
  }, [selectedGuildId, invalidGuild, loadProfile, clearSession]);

  useEffect(() => {
    if (conflict || actionError) alertRef.current?.focus();
  }, [conflict, actionError]);

  const handleSelectGuild = (gid, _guild, opts = {}) => {
    const next = new URLSearchParams(searchParams);
    if (gid) next.set('guild_id', gid);
    else next.delete('guild_id');
    // Normalizing the URL to the already loaded server keeps the same draft.
    const normalize = opts.replace && gid && requestedGuild.current === gid;
    if (normalize) bypassGuardRef.current = true;
    try {
      setSearchParams(next, { replace: Boolean(opts.replace) });
    } finally {
      if (normalize) bypassGuardRef.current = false;
    }
  };

  const handleAction = async (kind) => {
    if (mutation.current || loading || !member) return;
    const guildId = meta?.guild_id;
    if (kind !== 'logout' && (!guildId || guildId !== effectiveGuildId || conflict)) return;
    if (kind === 'save' && (meta.paused || !canEdit)) return;
    const seq = sequence.current;
    mutation.current = kind;
    setBusy(kind);
    setActionError(null);
    const opts = { suppressUnauthorized: true, guildId };
    try {
      if (kind === 'logout') {
        await apiFetch('/api/auth/logout', { method: 'POST', suppressUnauthorized: true });
        if (seq === sequence.current) clearSession();
      } else if (kind === 'delete') {
        const version = meta.edit_version ? '?edit_version=' + encodeURIComponent(meta.edit_version) : '';
        await apiFetch('/api/member/profile' + version, { ...opts, method: 'DELETE' });
        if (seq !== sequence.current) return;
        toast.success('Removed your community profile.');
        await loadProfile(guildId);
      } else if (kind === 'birthday') {
        if (meta.birthday_opted_out) {
          await apiFetch('/api/member/privacy/restrictions/birthday_announcements', {
            ...opts, method: 'DELETE',
          });
        } else {
          await apiFetch('/api/member/privacy/restrictions', {
            ...opts, method: 'POST',
            body: JSON.stringify({ restriction_type: 'birthday_announcements' }),
          });
        }
        if (seq !== sequence.current) return;
        // This setting is immediate and must never replace profile edits.
        setMeta((prev) => ({ ...prev, birthday_opted_out: !meta.birthday_opted_out }));
        toast.success(meta.birthday_opted_out ? 'Birthday wishes allowed.' : 'Birthday wishes paused.');
      } else if (kind === 'save') {
        const data = await apiFetch('/api/member/profile', {
          ...opts,
          method: 'PUT',
          body: JSON.stringify({
            edit_version: meta.edit_version,
            display_name: draft.display_name.trim(),
            pronouns: draft.pronouns.trim() || null,
            bio: draft.bio.trim() || null,
            location: draft.location.trim() || null,
            timezone: draft.timezone.trim() || null,
            birthday_month: Number(draft.birthday_month) || null,
            birthday_day: Number(draft.birthday_day) || null,
            avatar_url: draft.avatar_url.trim() || null,
          }),
        });
        if (seq !== sequence.current) return;
        checkProfile(data, guildId, member);
        if (!data.profile || data.paused) {
          setConflict(true);
          return;
        }
        setMeta(data);
        setDraft(profileFields(data.profile, member));
        toast.success('Saved your community profile.');
      }
    } catch (err) {
      if (seq !== sequence.current) return;
      setConfirmDelete(false);
      if (err.status === 401) {
        clearSession();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else if (err.status === 409 && (kind === 'save' || kind === 'delete')) {
        setConflict(true);
      } else if (kind === 'logout') {
        toast.error(err.message || 'Could not sign out. Please try again.');
      } else {
        setActionError(err.message || 'Could not complete this action. Please try again.');
      }
    } finally {
      if (seq === sequence.current) {
        mutation.current = null;
        setBusy(null);
      }
    }
  };

  const protectDraft = (label, run) => {
    if (dirty) setPendingNav({ label, run });
    else run();
  };

  const discardAndContinue = () => {
    const action = pendingNav;
    setPendingNav(null);
    bypassGuardRef.current = true;
    try {
      action?.run();
    } finally {
      queueMicrotask(() => { bypassGuardRef.current = false; });
    }
  };

  const alert = (actionError || conflict) && (
    <div role="alert" ref={alertRef} tabIndex={-1} className="rounded-xl bg-ochre-bg border border-ochre-border p-4 text-sm text-ochre-ink">
      {conflict ? (
        <>
          <p className="font-semibold">Your saved profile changed elsewhere.</p>
          <p>We stopped this action to protect newer changes.{dirty && ' Check your draft before reloading.'}</p>
          <button
            type="button"
            className="min-h-11 font-semibold underline"
            onClick={() => protectDraft('Discard and reload', () => loadProfile(effectiveGuildId))}
          >
            Reload saved profile
          </button>
        </>
      ) : actionError}
    </div>
  );

  const deleteButton = hasSaved && (
    <button
      type="button"
      disabled={Boolean(busy) || conflict}
      onClick={() => setConfirmDelete(true)}
      className="wlm-pressable inline-flex min-h-11 items-center gap-1.5 px-3 rounded-xl text-sm font-semibold text-clay-ink hover:bg-clay-bg disabled:opacity-50"
    >
      <TrashIcon className="h-4 w-4" aria-hidden="true" />
      Delete Profile
    </button>
  );

  return (
    <>
      <MemberAtlasShell activePortal="profile" selectedGuildId={effectiveGuildId}>
        <MemberServerPicker
          enabled={Boolean(member) && !invalidGuild}
          allowExternalSelection
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
          onActiveGuildChange={setActiveGuild}
        />
        <div className="wlm-ledger min-w-0 rounded-2xl overflow-hidden divide-y divide-line [overflow-wrap:anywhere]">
          <header className="wlm-band-lagoon px-4 py-5 sm:px-8 sm:py-7 flex flex-wrap items-center justify-between gap-4">
            <div className="min-w-0 space-y-1.5">
              <h1 className="font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-lagoon-ink">
                My Community Profile
              </h1>
              <p className="text-sm text-band-lagoon-muted">
                {member ? <>Signed in as <strong className="text-band-lagoon-ink">{member.display_name || member.username}</strong></> : 'Choose what to share with this server.'}
              </p>
            </div>
            {member && (
              <button
                type="button"
                disabled={loading || Boolean(busy)}
                onClick={() => protectDraft('Discard and sign out', () => handleAction('logout'))}
                className="wlm-pressable min-h-11 rounded-lg bg-band-lagoon-surface hover:opacity-90 border border-band-lagoon-line px-3 text-sm font-semibold text-band-lagoon-ink disabled:opacity-50"
              >
                {busy === 'logout' ? 'Signing out…' : 'Sign Out'}
              </button>
            )}
          </header>

          <div className="bg-card p-4 sm:p-8 space-y-5">
            {authErrorParam && !member && !loading && (
              <div role="alert" className="p-3.5 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink text-sm">
                {AUTH_ERROR_MESSAGES[authErrorParam] || 'Discord sign-in failed. Please try again.'}
              </div>
            )}

            {invalidGuild ? (
              <div role="alert" className="text-sm text-clay-ink">
                This profile link has an invalid server ID.{' '}
                <Link className="underline" to="/profile" replace>Open your default profile</Link>
              </div>
            ) : loading || (meta && effectiveGuildId !== meta.guild_id) ? (
              <div role="status" className="py-10 text-center text-sm text-ink-muted">
                Loading your community profile…
              </div>
            ) : error ? (
              <div role="alert" className="rounded-xl bg-clay-bg border border-clay-border p-4 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
                <span>{error}</span>
                <button
                  type="button"
                  onClick={() => loadProfile(selectedGuildId)}
                  className="wlm-pressable min-h-11 px-3 rounded-lg text-sm font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            ) : !member ? (
              <div className="wlm-inset p-5 text-center space-y-4">
                <h2 className="font-atlas text-lg font-bold text-ink">
                  Sign in with Discord to edit your profile
                </h2>
                <p className="text-sm text-ink-secondary max-w-md mx-auto">
                  You, server moderators and administrators can see your saved details.
                  Manage your data in Privacy Settings.
                </p>
                <a
                  href={apiUrl('/api/auth/login?mode=member&return_to=' + encodeURIComponent(withGuildQuery('/profile', selectedGuildId)))}
                  className="wlm-pressable min-h-11 inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-5 py-2.5 text-sm font-semibold text-on-accent"
                >
                  Sign in with Discord
                </a>
              </div>
            ) : meta?.paused ? (
              <section className="wlm-inset space-y-3 p-5">
                <h2 className="font-atlas text-lg font-bold text-ink">Your profile is paused</h2>
                <p className="text-sm text-ink-secondary">
                  Profile details are hidden and birthday announcements are paused.
                  {hasSaved
                    ? ' You can delete your saved profile without re-enabling it.'
                    : ' You have no saved profile on this server.'}
                </p>
                {alert}
                <div className="flex flex-wrap items-center gap-3">
                  <Link to={withGuildQuery('/privacy', effectiveGuildId)} className="inline-flex items-center min-h-11 text-sm text-accent-ink underline">
                    Re-enable in Privacy Settings
                  </Link>
                  {deleteButton}
                </div>
              </section>
            ) : !canEdit ? (
              <section className="space-y-4">
                <h2 className="font-atlas text-xl font-bold text-ink">Only current members can edit a profile</h2>
                <p className="text-sm text-ink-secondary">
                  {hasSaved
                    ? 'You can still review or delete the profile you saved on this server.'
                    : 'You have no saved profile on this server.'}
                </p>
                {meta?.profile && <ProfileSummary draft={draft} member={member} saved={meta.profile} />}
                {alert}
                <div className="flex flex-wrap items-center gap-3">
                  <Link to={withGuildQuery('/privacy', effectiveGuildId)} className="inline-flex items-center min-h-11 text-sm text-accent-ink underline">
                    Privacy Settings
                  </Link>
                  {deleteButton}
                </div>
              </section>
            ) : (
              <MemberProfileEditor
                member={member}
                draft={draft}
                meta={meta}
                guild={guild}
                busy={busy}
                dirty={dirty}
                conflict={conflict}
                alert={alert}
                deleteButton={deleteButton}
                onChange={(fields) => {
                  setDraft((prev) => ({ ...prev, ...fields }));
                  setActionError(null);
                }}
                onToggleBirthday={() => handleAction('birthday')}
                onSave={() => handleAction('save')}
                onDiscard={() => protectDraft('Discard changes', () => {
                  setDraft(original);
                  setActionError(null);
                })}
              />
            )}
          </div>
        </div>
      </MemberAtlasShell>

      <ConfirmDialog
        open={confirmDelete}
        variant="danger"
        title="Delete your community profile?"
        description={'This permanently removes your saved display name, pronouns, bio, location, timezone, avatar and birthday from ' + destination + '. Your privacy settings stay the same.' + (dirty ? ' This also discards your unsaved edits.' : '')}
        confirmLabel="Delete My Profile"
        busy={busy === 'delete'}
        onConfirm={() => handleAction('delete')}
        onCancel={() => setConfirmDelete(false)}
      />
      <ConfirmDialog
        open={Boolean(pendingNav)}
        variant="warning"
        title="Discard unsaved profile changes?"
        description={'Your edits for ' + destination + ' have not been saved. Any changes to birthday wishes already took effect.'}
        confirmLabel={pendingNav?.label || 'Discard and leave'}
        cancelLabel="Keep editing"
        onConfirm={discardAndContinue}
        onCancel={() => setPendingNav(null)}
      />
    </>
  );
}
