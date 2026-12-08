import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  ArrowDownTrayIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  GlobeAltIcon,
  LockClosedIcon,
  ShieldCheckIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, apiUrl, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import MemberAtlasShell from '../components/MemberAtlasShell';
import MemberServerPicker from '../components/MemberServerPicker';

const DEFAULT_GUILD_SENTINEL = '__default__';

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

const PROFILE_CENSUS_DESCRIPTIONS = {
  profile_data:
    'Controls your optional community profile (bio, pronouns, timezone, and birthday). Pausing blocks /profile edits, hides your profile, and skips birthday announcements.',
  census_data:
    'Controls your optional Onboarding Census responses. Pausing blocks new /census submissions and immediately clears any saved census responses.',
};

function formatStepBreakdown(steps, actions) {
  const matches = (steps || []).filter((s) => actions.includes(s.action) && s.row_count > 0);
  if (matches.length === 0) return 'None found';
  return matches.map((s) => `${s.label} (${s.row_count})`).join(', ');
}

function countStepsByActions(steps, actions) {
  return (steps || [])
    .filter((s) => actions.includes(s.action))
    .reduce((sum, s) => sum + (Number(s.row_count) || 0), 0);
}

export default function MemberPrivacySettings() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;
  const [loading, setLoading] = useState(true);
  const [member, setMember] = useState(null);
  const [state, setState] = useState(null);
  const [busyKey, setBusyKey] = useState(null);
  const [exportScope, setExportScope] = useState('guild'); // 'guild' | 'all'
  const [deleteScope, setDeleteScope] = useState('guild'); // 'guild' | 'all'
  const [erasurePreview, setErasurePreview] = useState(null);
  const [confirmErasureOpen, setConfirmErasureOpen] = useState(false);
  const [erasureDone, setErasureDone] = useState(null);
  const [error, setError] = useState(null);
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));

  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);
  const previewAbortRef = useRef(null);
  const previewSeqRef = useRef(0);
  const activeGuildRef = useRef(selectedGuildId);
  const loadedGuildIdRef = useRef(null);
  const inFlightGuildIdRef = useRef(null);
  const guildSwitchEpochRef = useRef(0);
  const busyRef = useRef(null);

  const cancelPendingPreview = useCallback(() => {
    previewAbortRef.current?.abort();
    previewAbortRef.current = null;
    previewSeqRef.current += 1;
    if (busyRef.current === 'erasure:preview') {
      busyRef.current = null;
    }
    setBusyKey((prev) => (prev === 'erasure:preview' ? null : prev));
  }, []);

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const next = new URLSearchParams(searchParams);
    next.delete('auth_error');
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);

  const resetSessionState = useCallback(
    ({ preserveErasureDone = false } = {}) => {
      cancelPendingPreview();
      loadedGuildIdRef.current = null;
      inFlightGuildIdRef.current = null;
      busyRef.current = null;
      setBusyKey(null);
      setMember(null);
      setState(null);
      setErasurePreview(null);
      setConfirmErasureOpen(false);
      if (!preserveErasureDone) {
        setErasureDone(null);
      }
      setError(null);
    },
    [cancelPendingPreview]
  );

  const handleMutationError = useCallback(
    (err, fallback) => {
      if (err?.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
        return;
      }
      toast.error(err?.message || fallback);
    },
    [resetSessionState, toast]
  );

  const loadAll = useCallback(
    async ({ silent = false, preserveErasureDone = false, guildId = activeGuildRef.current } = {}) => {
      const targetGuildId = guildId ?? null;
      abortRef.current?.abort();
      const controller = new AbortController();
      abortRef.current = controller;
      const seq = ++requestSeqRef.current;

      if (!silent) {
        inFlightGuildIdRef.current = targetGuildId || DEFAULT_GUILD_SENTINEL;
        setLoading(true);
        setError(null);
      }
      try {
        const me = await apiFetch('/api/member/me', {
          suppressUnauthorized: true,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        setMember(me);

        if (!targetGuildId && me?.guild_id) {
          inFlightGuildIdRef.current = me.guild_id;
          if (!activeGuildRef.current) {
            activeGuildRef.current = me.guild_id;
          }
        }

        const privacyState = await apiFetch('/api/member/privacy/state', {
          suppressUnauthorized: true,
          guildId: targetGuildId,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;

        const resolvedGuildId = privacyState?.guild_id || targetGuildId || me?.guild_id || null;
        loadedGuildIdRef.current = resolvedGuildId;
        inFlightGuildIdRef.current = null;
        if (resolvedGuildId && !activeGuildRef.current) {
          activeGuildRef.current = resolvedGuildId;
        }

        setState(privacyState);
        setError(null);
      } catch (err) {
        if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        inFlightGuildIdRef.current = null;
        loadedGuildIdRef.current = null;
        if (err.status === 401) {
          resetSessionState({ preserveErasureDone });
        } else if (err.status === 403) {
          setState(null);
          setErasurePreview(null);
          setConfirmErasureOpen(false);
          if (!silent) {
            setError(err.message || 'You do not have access to privacy controls for this server.');
          } else {
            toast.error(err.message || 'You do not have access to privacy controls for this server.');
          }
        } else if (!silent) {
          setError(err.message || 'Could not load your privacy settings right now.');
        } else {
          toast.error(err.message || 'Could not refresh your privacy settings right now.');
        }
      } finally {
        if (seq === requestSeqRef.current && !silent) {
          setLoading(false);
        }
      }
    },
    [resetSessionState, toast]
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

  // Reset destructive erasure workflow & abort any in-flight preview whenever
  // the selected guild changes (including browser Back/Forward), while skipping
  // redundant reloads when bare /privacy resolves to the already-loaded primary guild.
  useEffect(() => {
    document.title = 'My Privacy Settings · WLMN';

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
    busyRef.current = null;

    cancelPendingPreview();
    setBusyKey(null);
    setState(null);
    setErasurePreview(null);
    setConfirmErasureOpen(false);
    setErasureDone(null);
    setError(null);
    loadAll({ guildId: selectedGuildId });
  }, [selectedGuildId, cancelPendingPreview, loadAll]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
      previewAbortRef.current?.abort();
      previewAbortRef.current = null;
    };
  }, []);

  const toggleRestriction = async (option) => {
    if (busyRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    const key = `r:${option.key}`;
    busyRef.current = key;
    setBusyKey(key);
    try {
      if (option.active) {
        await apiFetch(`/api/member/privacy/restrictions/${encodeURIComponent(option.key)}`, {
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
        toast.success(`Resumed ${option.label}.`);
      } else {
        await apiFetch('/api/member/privacy/restrictions', {
          method: 'POST',
          suppressUnauthorized: true,
          guildId: targetGuildId,
          body: JSON.stringify({ restriction_type: option.key }),
        });
        if (
          targetGuildId !== activeGuildRef.current ||
          startEpoch !== guildSwitchEpochRef.current
        ) {
          return;
        }
        toast.success(`Paused ${option.label}.`);
      }
      await loadAll({ silent: true, guildId: targetGuildId });
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      handleMutationError(err, 'Could not update this setting.');
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        busyRef.current = null;
        setBusyKey(null);
      }
    }
  };

  const setConsentState = async (option, enable) => {
    if (busyRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    const key = `c:${option.key}`;
    busyRef.current = key;
    setBusyKey(key);
    try {
      if (!enable) {
        await apiFetch(`/api/member/privacy/consents/${encodeURIComponent(option.key)}`, {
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
        if (option.key === 'census_data') {
          toast.success(`Paused ${option.label} and cleared any saved census responses.`);
        } else {
          toast.success(`Paused ${option.label}.`);
        }
      } else {
        await apiFetch('/api/member/privacy/consents', {
          method: 'POST',
          suppressUnauthorized: true,
          guildId: targetGuildId,
          body: JSON.stringify({ consent_type: option.key }),
        });
        if (
          targetGuildId !== activeGuildRef.current ||
          startEpoch !== guildSwitchEpochRef.current
        ) {
          return;
        }
        toast.success(`Enabled ${option.label}.`);
      }
      await loadAll({ silent: true, guildId: targetGuildId });
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      handleMutationError(err, 'Could not update consent.');
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        busyRef.current = null;
        setBusyKey(null);
      }
    }
  };

  const handleDownload = async (format) => {
    if (busyRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    const key = `export:${format}`;
    busyRef.current = key;
    setBusyKey(key);
    try {
      const scopeParam = exportScope === 'all' ? 'all' : 'guild';
      const filename = await apiDownload(
        `/api/member/privacy/export?format=${format}&scope=${scopeParam}`,
        {
          filenameFallback: `wlm-my-data-${scopeParam}.${format}`,
          suppressUnauthorized: true,
          guildId: targetGuildId,
        }
      );
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      toast.success(`Downloaded ${filename}.`);
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      handleMutationError(err, 'Export failed.');
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        busyRef.current = null;
        setBusyKey(null);
      }
    }
  };

  const handlePreviewErasure = async () => {
    if (busyRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    const scope = deleteScope;
    previewAbortRef.current?.abort();
    const controller = new AbortController();
    previewAbortRef.current = controller;
    const seq = ++previewSeqRef.current;

    busyRef.current = 'erasure:preview';
    setBusyKey('erasure:preview');
    try {
      const res = await apiFetch('/api/member/privacy/delete', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        signal: controller.signal,
        body: JSON.stringify({ confirm: false, scope }),
      });
      if (
        controller.signal.aborted ||
        seq !== previewSeqRef.current ||
        targetGuildId !== activeGuildRef.current ||
        startEpoch !== guildSwitchEpochRef.current
      ) {
        return;
      }
      setErasurePreview({ summary: res.summary, scope, guildId: targetGuildId });
    } catch (err) {
      if (
        err?.name === 'AbortError' ||
        seq !== previewSeqRef.current ||
        startEpoch !== guildSwitchEpochRef.current
      ) {
        return;
      }
      handleMutationError(err, 'Could not preview deletion.');
    } finally {
      if (previewAbortRef.current === controller) {
        previewAbortRef.current = null;
      }
      if (seq === previewSeqRef.current && startEpoch === guildSwitchEpochRef.current) {
        if (busyRef.current === 'erasure:preview') {
          busyRef.current = null;
        }
        setBusyKey((prev) => (prev === 'erasure:preview' ? null : prev));
      }
    }
  };

  const handleConfirmErasure = async () => {
    if (busyRef.current || !erasurePreview) return;
    const currentEffectiveGuild = activeGuildRef.current;
    if (erasurePreview.guildId !== currentEffectiveGuild) {
      setErasurePreview(null);
      setConfirmErasureOpen(false);
      toast.warning('Selected server changed. Please preview deletion again before confirming.');
      return;
    }
    const targetGuildId = erasurePreview.guildId;
    const startEpoch = guildSwitchEpochRef.current;
    const scopeToExecute = erasurePreview.scope;
    busyRef.current = 'erasure:confirm';
    setBusyKey('erasure:confirm');
    try {
      const res = await apiFetch('/api/member/privacy/delete', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        body: JSON.stringify({ confirm: true, scope: scopeToExecute }),
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      const sessionCleared = Boolean(res.session_cleared);
      setErasureDone({ summary: res.summary, scope: scopeToExecute, sessionCleared });
      setErasurePreview(null);
      setConfirmErasureOpen(false);
      if (scopeToExecute === 'guild' && !sessionCleared) {
        toast.success('Your personal data for this server has been erased.');
        await loadAll({ silent: true, preserveErasureDone: true, guildId: targetGuildId });
      } else if (scopeToExecute === 'guild') {
        resetSessionState({ preserveErasureDone: true });
        toast.success(
          'Your personal data for this server has been erased and your session was signed out.'
        );
      } else {
        resetSessionState({ preserveErasureDone: true });
        toast.success(
          'Your personal data across all servers has been erased and you have been signed out.'
        );
      }
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      handleMutationError(err, 'Deletion failed.');
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        busyRef.current = null;
        setBusyKey(null);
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

  const effectiveGuildId = selectedGuildId || state?.guild_id || member?.guild_id || null;
  const previewMatchesGuild = Boolean(
    erasurePreview &&
      (erasurePreview.guildId === selectedGuildId ||
        erasurePreview.guildId === effectiveGuildId)
  );
  const previewSummary = previewMatchesGuild ? erasurePreview.summary : null;
  const previewScope = previewMatchesGuild ? erasurePreview.scope : deleteScope;
  const retainedSharedCount = previewSummary
    ? countStepsByActions(previewSummary.steps, ['retained_shared_network'])
    : 0;

  return (
    <>
      <MemberAtlasShell activePortal="privacy" selectedGuildId={effectiveGuildId}>
        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
        />

        <div className="wlm-ledger rounded-2xl overflow-hidden divide-y divide-line">
          <header className="wlm-band-sage px-6 py-7 sm:px-8 sm:py-8 flex flex-wrap items-start justify-between gap-4">
            <div className="space-y-2 max-w-xl">
              <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.16em] text-band-sage-accent flex items-center gap-1.5">
                <ShieldCheckIcon className="h-4 w-4" aria-hidden="true" />
                WLMN · Privacy Controls
              </p>
              <h1 className="font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-sage-ink">
                Your Privacy Settings
              </h1>
              <p className="text-sm text-band-sage-muted leading-relaxed">
                Manage feature opt-outs, consents, data exports, and personal data deletion.
              </p>
            </div>
            {member && (
              <div className="flex items-center gap-3 shrink-0">
                <span className="text-xs text-band-sage-muted">
                  Signed in as{' '}
                  <strong className="text-band-sage-ink">
                    {member.display_name || member.username}
                  </strong>
                </span>
                <button
                  type="button"
                  onClick={handleSignOut}
                  className="wlm-pressable rounded-lg bg-band-sage-surface hover:opacity-90 border border-band-sage-line px-3 py-1.5 text-xs font-semibold text-band-sage-ink transition-opacity"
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

            {erasureDone && (
              <div className="rounded-xl bg-sage-bg border border-sage-border p-5 space-y-2">
                <div className="flex items-center gap-2 text-sage-ink font-semibold">
                  <CheckCircleIcon className="h-5 w-5" aria-hidden="true" />
                  {erasureDone.scope === 'guild'
                    ? 'Server Personal Data Deleted'
                    : 'All Personal Data Deleted'}
                </div>
                <p className="text-sm text-ink-secondary">
                  Removed {erasureDone.summary.total_deleted} personal record(s), redacted/anonymized{' '}
                  {erasureDone.summary.total_anonymized} community contribution(s), and kept{' '}
                  {erasureDone.summary.total_exempt} safety/moderation record(s).
                  {erasureDone.scope === 'guild' && !erasureDone.sessionCleared
                    ? ' You remain signed in so you can manage other servers or adjust opt-outs.'
                    : ' Your session has been signed out.'}
                </p>
              </div>
            )}

            {loading ? (
              <div className="py-12 text-center text-ink-muted text-sm">
                Loading your privacy controls...
              </div>
            ) : error ? (
              <div
                role="alert"
                className="p-4 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm flex items-center justify-between gap-3"
              >
                <span>{error}</span>
                <button
                  type="button"
                  onClick={() => loadAll({ guildId: selectedGuildId })}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent transition-opacity"
                >
                  Retry
                </button>
              </div>
            ) : !member ? (
              <div className="wlm-inset p-6 text-center space-y-4">
                <h2 className="font-atlas text-lg font-bold text-ink">
                  Sign in with Discord to manage your data
                </h2>
                <p className="text-sm text-ink-secondary max-w-lg mx-auto">
                  Verify your Discord account to pause XP or game tracking, download your data in
                  JSON or CSV, or erase your personal data instantly.
                </p>
                <div className="flex flex-wrap justify-center gap-3 pt-1">
                  <a
                    href={apiUrl(
                      `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                        withGuildQuery('/privacy', selectedGuildId)
                      )}`
                    )}
                    className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-5 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                  >
                    Sign in with Discord
                  </a>
                  <Link
                    to={withGuildQuery('/privacy/request', selectedGuildId)}
                    className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-card hover:bg-hover border border-line px-5 py-2.5 text-sm font-semibold text-ink transition-colors"
                  >
                    No Longer in Server? Use No-Login Form
                  </Link>
                </div>
              </div>
            ) : (
              state && (
                <div className="space-y-8">
                  {state.privacy_scope_shared && (
                    <div className="rounded-xl bg-accent-soft border border-accent-border px-4 py-3 text-xs text-accent-ink flex items-start gap-2.5">
                      <GlobeAltIcon
                        className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                        aria-hidden="true"
                      />
                      <p>
                        <strong>Community Network Privacy:</strong> Your feature opt-outs and
                        consents apply automatically across all servers in the{' '}
                        <strong>{state.network_name || 'connected'}</strong> Community Network.
                      </p>
                    </div>
                  )}

                  {/* Opt-Outs / Processing Restrictions */}
                  <section className="space-y-3">
                    <div>
                      <h2 className="font-atlas text-lg font-bold text-ink">
                        Pause Feature Data Collection
                      </h2>
                      <p className="text-xs text-ink-muted mt-0.5">
                        Toggle any feature below to stop new collection right away. Changes also
                        sync with <code className="text-ink-secondary">/privacy</code> in Discord.
                      </p>
                    </div>
                    <div className="space-y-2.5">
                      {(state.restriction_options || [])
                        .filter((opt) => opt.key !== 'profile_data' && opt.key !== 'census_data')
                        .map((opt) => {
                          const isBusy = busyKey === `r:${opt.key}`;
                          const isPaused = Boolean(opt.paused || opt.active);
                          return (
                            <div
                              key={opt.key}
                              className="wlm-inset p-4 flex flex-wrap items-center justify-between gap-3"
                            >
                              <div>
                                <p className="text-sm font-semibold text-ink">{opt.label}</p>
                                <p className="text-xs text-ink-muted">
                                  {isPaused
                                    ? 'Paused: no new data is collected.'
                                    : 'Active: participating normally.'}
                                </p>
                              </div>
                              <button
                                type="button"
                                disabled={Boolean(busyKey)}
                                onClick={() => toggleRestriction({ ...opt, active: isPaused })}
                                className={`wlm-pressable rounded-xl px-3.5 py-2 text-xs font-semibold transition-opacity disabled:opacity-60 ${
                                  isPaused
                                    ? 'bg-sage-fill hover:opacity-90 text-on-accent'
                                    : 'bg-ochre-fill hover:opacity-90 text-on-accent'
                                }`}
                              >
                                {isBusy
                                  ? 'Saving...'
                                  : isPaused
                                    ? 'Resume Collection'
                                    : 'Opt Out / Pause'}
                              </button>
                            </div>
                          );
                        })}
                    </div>
                    {state.opt_out_persistence_notice && (
                      <div className="rounded-xl bg-accent-soft border border-accent-border p-3.5 text-xs text-accent-ink flex gap-2.5">
                        <LockClosedIcon
                          className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                          aria-hidden="true"
                        />
                        <p>{state.opt_out_persistence_notice}</p>
                      </div>
                    )}
                  </section>

                  {/* Profile & Census Controls (Decision 5A / PRIV-03: real runtime enforcement, zero overlap) */}
                  <section className="space-y-3 border-t border-line pt-6">
                    <div>
                      <h2 className="font-atlas text-lg font-bold text-ink">
                        Profile &amp; Census Controls
                      </h2>
                      <p className="text-xs text-ink-muted mt-0.5">
                        Control your optional community profile and onboarding census answers in
                        Discord and the Member Hub.
                      </p>
                    </div>
                    <div className="space-y-2.5">
                      {(state.consent_options || [])
                        .filter((opt) => opt.key === 'profile_data' || opt.key === 'census_data')
                        .map((opt) => {
                          const isBusy = busyKey === `c:${opt.key}`;
                          const isPaused = Boolean(opt.paused);
                          const isGranted = Boolean(opt.active) && !isPaused;
                          return (
                            <div
                              key={opt.key}
                              className="wlm-inset p-4 flex flex-wrap items-center justify-between gap-3"
                            >
                              <div className="max-w-xl space-y-0.5">
                                <p className="text-sm font-semibold text-ink">{opt.label}</p>
                                <p className="text-xs text-ink-muted">
                                  {isPaused
                                    ? 'Paused: submissions and edits are blocked.'
                                    : isGranted
                                      ? 'Enabled: active consent recorded.'
                                      : 'Optional: not yet enabled or paused.'}
                                </p>
                                {PROFILE_CENSUS_DESCRIPTIONS[opt.key] && (
                                  <p className="text-xs text-ink-muted/90 leading-relaxed">
                                    {PROFILE_CENSUS_DESCRIPTIONS[opt.key]}
                                  </p>
                                )}
                              </div>
                              <div className="flex flex-wrap items-center gap-2 shrink-0">
                                {isPaused ? (
                                  <button
                                    type="button"
                                    disabled={Boolean(busyKey)}
                                    onClick={() => setConsentState(opt, true)}
                                    className="wlm-pressable rounded-xl px-3.5 py-2 text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent transition-opacity disabled:opacity-60"
                                  >
                                    {isBusy ? 'Saving...' : 'Re-enable'}
                                  </button>
                                ) : isGranted ? (
                                  <button
                                    type="button"
                                    disabled={Boolean(busyKey)}
                                    onClick={() => setConsentState(opt, false)}
                                    className="wlm-pressable rounded-xl px-3.5 py-2 text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent transition-opacity disabled:opacity-60"
                                  >
                                    {isBusy ? 'Saving...' : 'Pause & Revoke'}
                                  </button>
                                ) : (
                                  <>
                                    <button
                                      type="button"
                                      disabled={Boolean(busyKey)}
                                      onClick={() => setConsentState(opt, true)}
                                      className="wlm-pressable rounded-xl px-3.5 py-2 text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent transition-colors disabled:opacity-60"
                                    >
                                      {isBusy ? 'Saving...' : 'Enable'}
                                    </button>
                                    <button
                                      type="button"
                                      disabled={Boolean(busyKey)}
                                      onClick={() => setConsentState(opt, false)}
                                      className="wlm-pressable rounded-xl px-3.5 py-2 text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent transition-opacity disabled:opacity-60"
                                    >
                                      {isBusy ? 'Saving...' : 'Pause / Block'}
                                    </button>
                                  </>
                                )}
                              </div>
                            </div>
                          );
                        })}
                    </div>
                  </section>

                  {/* Data Export */}
                  <section className="space-y-3 border-t border-line pt-6">
                    <div>
                      <h2 className="font-atlas text-lg font-bold text-ink">
                        Download a Copy of Your Data
                      </h2>
                      <p className="text-xs text-ink-muted mt-0.5">
                        Export all personal records we hold for your account (XP, Tomato Game stats,
                        community profile, Q&amp;A, Suggestions, Ask a Mod, restrictions, consents,
                        and safety records) in JSON or spreadsheet-safe CSV.
                      </p>
                    </div>

                    <div
                      className="inline-flex rounded-xl bg-inset border border-line p-1 text-xs"
                      role="group"
                      aria-label="Export scope"
                    >
                      <button
                        type="button"
                        aria-pressed={exportScope === 'guild'}
                        onClick={() => setExportScope('guild')}
                        className={`px-3 py-1.5 rounded-lg font-medium transition-colors ${
                          exportScope === 'guild'
                            ? 'bg-accent text-on-accent'
                            : 'text-ink-secondary hover:text-ink'
                        }`}
                      >
                        This server only
                      </button>
                      <button
                        type="button"
                        aria-pressed={exportScope === 'all'}
                        onClick={() => setExportScope('all')}
                        className={`px-3 py-1.5 rounded-lg font-medium transition-colors ${
                          exportScope === 'all'
                            ? 'bg-accent text-on-accent'
                            : 'text-ink-secondary hover:text-ink'
                        }`}
                      >
                        All servers
                      </button>
                    </div>

                    <p className="text-xs text-ink-muted">
                      {exportScope === 'guild'
                        ? 'Exports records tied to the currently selected server (plus any shared Community Network data it uses).'
                        : 'Exports all of your records across every Discord server using this bot.'}
                    </p>

                    <div className="flex flex-wrap gap-3">
                      <button
                        type="button"
                        disabled={busyKey === 'export:json'}
                        onClick={() => handleDownload('json')}
                        className="wlm-pressable inline-flex items-center gap-2 rounded-xl bg-accent hover:bg-accent-hover disabled:opacity-60 px-4 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                      >
                        <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
                        {busyKey === 'export:json' ? 'Preparing JSON...' : 'Download JSON'}
                      </button>
                      <button
                        type="button"
                        disabled={busyKey === 'export:csv'}
                        onClick={() => handleDownload('csv')}
                        className="wlm-pressable inline-flex items-center gap-2 rounded-xl bg-inset hover:bg-hover border border-line disabled:opacity-60 px-4 py-2.5 text-sm font-semibold text-ink transition-colors"
                      >
                        <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
                        {busyKey === 'export:csv' ? 'Preparing CSV...' : 'Download CSV'}
                      </button>
                    </div>
                  </section>

                  {/* Self-Service Deletion */}
                  <section className="space-y-3 border-t border-line pt-6">
                    <div className="rounded-xl bg-clay-bg/60 border border-clay-border p-5 space-y-4">
                      <div className="flex items-start gap-3">
                        <ExclamationTriangleIcon
                          className="h-6 w-6 text-clay-ink shrink-0 mt-0.5"
                          aria-hidden="true"
                        />
                        <div>
                          <h2 className="font-atlas text-base font-bold text-clay-ink">
                            Delete My Personal Data
                          </h2>
                          <p className="text-xs text-ink-secondary mt-1 leading-relaxed">
                            Choose whether to erase your personal data for{' '}
                            <strong className="text-ink">this server only</strong> or across{' '}
                            <strong className="text-ink">all servers using this bot</strong>. Safety
                            warnings and moderation audit logs remain exempt for community safety.
                          </p>
                        </div>
                      </div>

                      <div className="space-y-1.5">
                        <div
                          className="inline-flex rounded-xl bg-card border border-clay-border p-1 text-xs"
                          role="group"
                          aria-label="Deletion scope"
                        >
                          <button
                            type="button"
                            aria-pressed={deleteScope === 'guild'}
                            onClick={() => {
                              cancelPendingPreview();
                              setDeleteScope('guild');
                              setErasurePreview(null);
                              setConfirmErasureOpen(false);
                            }}
                            className={`px-3 py-1.5 rounded-lg font-medium transition-colors ${
                              deleteScope === 'guild'
                                ? 'bg-clay-fill text-on-accent'
                                : 'text-ink-secondary hover:text-ink'
                            }`}
                          >
                            This server only
                          </button>
                          <button
                            type="button"
                            aria-pressed={deleteScope === 'all'}
                            onClick={() => {
                              cancelPendingPreview();
                              setDeleteScope('all');
                              setErasurePreview(null);
                              setConfirmErasureOpen(false);
                            }}
                            className={`px-3 py-1.5 rounded-lg font-medium transition-colors ${
                              deleteScope === 'all'
                                ? 'bg-clay-fill text-on-accent'
                                : 'text-ink-secondary hover:text-ink'
                            }`}
                          >
                            All servers
                          </button>
                        </div>
                        <p className="text-xs text-ink-secondary">
                          {deleteScope === 'guild'
                            ? 'Removes your XP, profile, and server-local records for the selected server only. Shared Community Network data used by other active servers is kept intact unless you choose "All servers".'
                            : 'Permanently erases your XP, Tomato Game progress, profiles, donor links, votes, preferences, and active sessions across EVERY Discord server on this bot and signs you out.'}
                        </p>
                      </div>

                      {!previewSummary ? (
                        <button
                          type="button"
                          disabled={busyKey === 'erasure:preview'}
                          onClick={handlePreviewErasure}
                          className="wlm-pressable inline-flex items-center gap-2 rounded-xl bg-clay-fill hover:opacity-90 disabled:opacity-60 px-4 py-2 text-sm font-semibold text-on-accent transition-opacity"
                        >
                          <TrashIcon className="h-4 w-4" aria-hidden="true" />
                          {busyKey === 'erasure:preview'
                            ? 'Checking Records...'
                            : deleteScope === 'guild'
                              ? 'Preview This Server Deletion'
                              : 'Preview All-Servers Deletion'}
                        </button>
                      ) : (
                        <div className="rounded-xl bg-card border border-clay-border p-4 space-y-3 text-xs text-ink-secondary">
                          <p className="font-semibold text-clay-ink text-sm">
                            Deletion Impact Preview (
                            {previewScope === 'guild' ? 'This Server Only' : 'All Servers'})
                          </p>
                          <p>
                            <strong className="text-ink">
                              Will be permanently deleted ({previewSummary.total_deleted}):
                            </strong>{' '}
                            {formatStepBreakdown(previewSummary.steps, ['hard_delete'])}
                          </p>
                          <p>
                            <strong className="text-ink">
                              Will be redacted &amp; anonymized ({previewSummary.total_anonymized}):
                            </strong>{' '}
                            {formatStepBreakdown(previewSummary.steps, ['anonymize', 'sentinel'])}
                          </p>
                          {retainedSharedCount > 0 && (
                            <p className="text-accent-ink">
                              <strong>
                                Retained for other servers in your Community Network (
                                {retainedSharedCount}):
                              </strong>{' '}
                              {formatStepBreakdown(previewSummary.steps, [
                                'retained_shared_network',
                              ])}
                            </p>
                          )}
                          <p>
                            <strong className="text-ink">
                              Retained for safety / legal accountability (
                              {previewSummary.total_exempt}):
                            </strong>{' '}
                            {formatStepBreakdown(previewSummary.steps, ['exempt'])}
                          </p>
                          <div className="flex flex-wrap gap-3 pt-2">
                            <button
                              type="button"
                              disabled={busyKey === 'erasure:confirm'}
                              onClick={() => setConfirmErasureOpen(true)}
                              className="wlm-pressable rounded-xl bg-clay-fill hover:opacity-90 disabled:opacity-60 px-4 py-2 text-xs font-semibold text-on-accent transition-opacity"
                            >
                              {busyKey === 'erasure:confirm'
                                ? 'Deleting...'
                                : previewScope === 'guild'
                                  ? 'Delete My Data for This Server...'
                                  : 'Permanently Delete All My Data...'}
                            </button>
                            <button
                              type="button"
                              onClick={() => {
                                cancelPendingPreview();
                                setErasurePreview(null);
                                setConfirmErasureOpen(false);
                              }}
                              className="wlm-pressable rounded-xl bg-inset hover:bg-hover border border-line px-4 py-2 text-xs font-semibold text-ink transition-colors"
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      )}
                    </div>
                  </section>
                </div>
              )
            )}
          </div>
        </div>
      </MemberAtlasShell>

      <ConfirmDialog
        open={confirmErasureOpen && Boolean(previewSummary)}
        variant="danger"
        title={
          previewScope === 'guild'
            ? 'Permanently delete your data for this server?'
            : 'Permanently delete your data across ALL servers?'
        }
        description={
          previewScope === 'guild'
            ? `This will permanently delete ${previewSummary?.total_deleted ?? 0} record(s) and anonymize ${previewSummary?.total_anonymized ?? 0} contribution(s) for the selected server. Records in other servers (and any shared Community Network data used by other servers) remain untouched, and you will stay signed in.`
            : `This will permanently delete ${previewSummary?.total_deleted ?? 0} record(s), anonymize ${previewSummary?.total_anonymized ?? 0} contribution(s), revoke any verified Supporter donor links, and immediately sign you out across EVERY Discord server using this bot. This cannot be undone.`
        }
        confirmLabel={
          previewScope === 'guild' ? 'Delete This Server Data' : 'Delete All My Data'
        }
        busy={busyKey === 'erasure:confirm'}
        onConfirm={handleConfirmErasure}
        onCancel={() => setConfirmErasureOpen(false)}
      />
    </>
  );
}
