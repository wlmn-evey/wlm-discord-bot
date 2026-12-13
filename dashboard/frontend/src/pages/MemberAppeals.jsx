import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useLocation, useSearchParams } from 'react-router-dom';
import {
  CheckCircleIcon,
  ClockIcon,
  ScaleIcon,
  ShieldExclamationIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, isPortalGuildId, portalGuildId, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import { useDirtyNavigationBlocker } from '../hooks/useDirtyNavigationBlocker';
import TimeDisplay from '../components/TimeDisplay';
import MemberAtlasShell from '../components/MemberAtlasShell';
import { checkMemberResponse, memberServerForRequest, validateMemberServer } from './memberPageScope';
import MemberServerPicker from '../components/MemberServerPicker';
import { humanizeAction } from '../utils/format';

const DEFAULT_GUILD_SENTINEL = '__default__';

const APPEAL_BADGES = {
  pending: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  upheld: 'bg-clay-bg text-clay-ink border-clay-border',
  reduced: 'bg-sky-bg text-sky-ink border-sky-border',
  overturned: 'bg-sage-bg text-sage-ink border-sage-border',
};

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

export default function MemberAppeals() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = portalGuildId(searchParams);
  const [loading, setLoading] = useState(true);
  const [member, setMember] = useState(null);
  const [data, setData] = useState(null);
  const [error, setError] = useState(null);
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));

  const [selectedCase, setSelectedCase] = useState(null);
  const [reason, setReason] = useState('');
  const [submitting, setSubmitting] = useState(false);

  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);
  const activeGuildRef = useRef(selectedGuildId);
  const loadedGuildIdRef = useRef(null);
  const inFlightGuildIdRef = useRef(null);
  const guildSwitchEpochRef = useRef(0);
  const submitInFlightRef = useRef(false);
  const reasonRef = useRef(null);
  const [discard, setDiscard] = useState(null);
  const location = useLocation();
  const bypassGuard = useRef(false);
  const dirty = Boolean(reason.trim()) && !submitting;
  useDirtyNavigationBlocker(dirty, location, setDiscard, bypassGuard, { watchGuild: true });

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
    if (selectedCase) reasonRef.current?.focus();
  }, [selectedCase]);

  const changeCase = (next) => {
    if (submitInFlightRef.current) return;
    if (selectedCase?.id === next?.id) {
      reasonRef.current?.focus();
      return;
    }
    const run = () => {
      setSelectedCase(next);
      setReason('');
    };
    if (dirty) setDiscard({ run });
    else run();
  };

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const next = new URLSearchParams(searchParams);
    next.delete('auth_error');
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);

  const resetSessionState = useCallback(() => {
    requestSeqRef.current += 1;
    guildSwitchEpochRef.current += 1;
    abortRef.current?.abort();
    setLoading(false);
    loadedGuildIdRef.current = null;
    inFlightGuildIdRef.current = null;
    submitInFlightRef.current = false;
    setMember(null);
    setDiscard(null);
    setData(null);
    setSelectedCase(null);
    setReason('');
    setSubmitting(false);
    setError(null);
  }, []);

  const loadAll = useCallback(
    async ({ silent = false, guildId = activeGuildRef.current } = {}) => {
      const targetGuildId = guildId ?? null;
      const seq = ++requestSeqRef.current;
      if (abortRef.current) {
        abortRef.current.abort();
      }
      const controller = new AbortController();
      abortRef.current = controller;
      if (!silent) {
        inFlightGuildIdRef.current = targetGuildId || DEFAULT_GUILD_SENTINEL;
        setLoading(true);
        setError(null);
      }

      try {
        validateMemberServer(targetGuildId);
        const me = await apiFetch('/api/member/me', {
          guildId: targetGuildId,
          suppressUnauthorized: true,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        const requestedServer = memberServerForRequest(targetGuildId, me);
        setMember(me);
        if (targetGuildId === null) {
          inFlightGuildIdRef.current = me.guild_id;
          if (!activeGuildRef.current) {
            activeGuildRef.current = me.guild_id;
          }
        }

        const res = await apiFetch('/api/member/appeals', {
          suppressUnauthorized: true,
          guildId: requestedServer,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;

        checkMemberResponse(res, requestedServer, me);
        if (!Array.isArray(res.cases) || !Array.isArray(res.appeals)) {
          throw new Error('The list of cases and appeals was incomplete. Try again to check your status.');
        }
        loadedGuildIdRef.current = requestedServer;
        inFlightGuildIdRef.current = null;
        if (!activeGuildRef.current) {
          activeGuildRef.current = requestedServer;
        }

        setData(res);
        setError(null);
      } catch (err) {
        if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        inFlightGuildIdRef.current = null;
        loadedGuildIdRef.current = null;
        if (err.status === 401) {
          resetSessionState();
        } else {
          setData(null);
          setError(silent
            ? 'Your appeal was submitted, but the latest records could not load. Retry to check the status.'
            : err.message || 'Could not load your moderation appeals right now.');
        }
      } finally {
        if (!silent && seq === requestSeqRef.current) setLoading(false);
      }
    },
    [resetSessionState]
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

  // Reset open appeal form/draft on any guild change (including Browser Back/Forward),
  // while avoiding redundant double-fetches when bare /appeals resolves to the primary guild.
  useEffect(() => {
    document.title = 'Moderation Appeals · WLMN';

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
    submitInFlightRef.current = false;

    setSelectedCase(null);
    setDiscard(null);
    setReason('');
    setSubmitting(false);
    setData(null);
    setError(null);
    loadAll({ guildId: selectedGuildId });
  }, [selectedGuildId, loadAll]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (!selectedCase || submitInFlightRef.current) return;
    if (Array.from(reason.trim()).length < 10) {
      reasonRef.current?.focus();
      toast.error('Please write at least 10 characters explaining your appeal.');
      return;
    }

    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    const caseId = selectedCase.id;
    submitInFlightRef.current = true;
    setSubmitting(true);
    try {
      await apiFetch('/api/member/appeals', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        body: JSON.stringify({
          case_id: caseId,
          reason: reason.trim(),
        }),
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      toast.success(`Appeal submitted for Case #${caseId}.`);
      setSelectedCase(null);
      setReason('');
      await loadAll({ silent: true, guildId: targetGuildId });
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not submit your appeal.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        submitInFlightRef.current = false;
        setSubmitting(false);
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

  const effectiveGuildId = selectedGuildId ?? member?.guild_id ?? null;

  return (
    <MemberAtlasShell activePortal="appeals" selectedGuildId={effectiveGuildId}>
      <MemberServerPicker
        enabled={Boolean(member) && (selectedGuildId === null || isPortalGuildId(selectedGuildId))}
        selectedGuildId={selectedGuildId}
        onSelectGuild={handleSelectGuild}
        allowExternalSelection
      />

      <div className="wlm-ledger rounded-2xl overflow-hidden divide-y divide-line">
        <header className="wlm-band-lagoon px-6 py-7 sm:px-8 sm:py-8 flex flex-wrap items-start justify-between gap-4">
          <div className="space-y-2 max-w-xl">
            <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.16em] text-band-lagoon-accent flex items-center gap-1.5">
              <ScaleIcon className="h-4 w-4" aria-hidden="true" />
              WLMN · Moderation Appeals
            </p>
            <h1 className="font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-lagoon-ink">
              Moderation Appeals
            </h1>
            <p className="text-sm text-band-lagoon-muted leading-relaxed">
              Request an independent staff review of a warning, timeout, kick, or ban on your
              account.
            </p>
          </div>
          {member && (
            <div className="flex flex-wrap items-center gap-3 min-w-0 max-w-full [overflow-wrap:anywhere]">
              <span className="text-xs text-band-lagoon-muted">
                Signed in as{' '}
                <strong className="text-band-lagoon-ink">
                  {member.display_name || member.username}
                </strong>
              </span>
              <button
                type="button"
                onClick={() => dirty ? setDiscard({ run: handleSignOut }) : handleSignOut()}
                disabled={submitting}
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
            <div role="status" className="py-12 text-center text-ink-muted text-sm">
              Loading your appeal records...
            </div>
          ) : error ? (
            <div
              role="alert"
              className="p-4 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm flex flex-wrap items-center justify-between gap-3"
            >
              <span>{error}</span>
              {selectedGuildId !== null && !isPortalGuildId(selectedGuildId) ? (
                <Link to="/portal" className="font-semibold underline">Choose a server in My Hub</Link>
              ) : (
                <button
                  type="button"
                  onClick={() => loadAll({ guildId: selectedGuildId })}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent transition-opacity"
                >
                  Retry
                </button>
              )}
            </div>
          ) : !member ? (
            <div className="wlm-inset p-6 text-center space-y-4">
              <h2 className="font-atlas text-lg font-bold text-ink">
                Sign in with Discord to review your cases
              </h2>
              <p className="text-sm text-ink-secondary max-w-lg mx-auto">
                This portal works even if you were kicked or banned from the server. A different moderator can review your appeal for 72 hours. If nobody decides it in time, the original decision is automatically upheld.
              </p>
              <a
                href={apiUrl(
                  `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                    withGuildQuery('/appeals', selectedGuildId)
                  )}`
                )}
                className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-5 py-2.5 text-sm font-semibold text-on-accent transition-colors"
              >
                Sign in with Discord
              </a>
            </div>
          ) : (
            data && (
              <div className="space-y-8">
                {/* Appealable Cases */}
                <section className="space-y-3">
                  <h2 className="font-atlas text-lg font-bold text-ink flex items-center gap-2">
                    <ShieldExclamationIcon
                      className="h-5 w-5 text-ochre-ink"
                      aria-hidden="true"
                    />
                    Moderation Cases on Your Account
                  </h2>
                  {data.cases.length === 0 ? (
                    <div className="wlm-inset p-5 text-sm text-ink-muted">
                      No active appealable moderation cases found on your account.
                    </div>
                  ) : (
                    <div className="space-y-2.5">
                      {data.cases.map((c) => (
                        <div
                          key={c.id}
                          className="wlm-inset p-4 flex flex-wrap items-start justify-between gap-3"
                        >
                          <div className="space-y-1 min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="font-mono text-xs text-ink-muted">Case #{c.id}</span>
                              <span className="rounded-full bg-card border border-line px-2.5 py-0.5 text-xs font-semibold text-ink">
                                {humanizeAction(c.action)}
                              </span>
                              <span className="text-xs text-ink-muted">
                                <TimeDisplay value={c.created_at} />
                              </span>
                            </div>
                            <p className="text-sm text-ink-secondary break-words">{c.reason}</p>
                          </div>
                          {c.already_appealed ? (
                            <span
                              className={`rounded-full border px-2.5 py-1 text-xs font-semibold capitalize ${
                                APPEAL_BADGES[c.appeal_status] ||
                                'bg-card text-ink-secondary border-line'
                              }`}
                            >
                              Appealed ({c.appeal_status})
                            </span>
                          ) : (
                            <button
                              type="button"
                              onClick={() => changeCase(c)}
                              disabled={submitting}
                              aria-expanded={selectedCase?.id === c.id}
                              aria-controls={selectedCase?.id === c.id ? 'appeal-form' : undefined}
                              className="wlm-pressable rounded-xl bg-accent hover:bg-accent-hover px-3.5 py-1.5 text-xs font-semibold text-on-accent transition-colors"
                            >
                              Appeal Case #{c.id}
                            </button>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                </section>

                {/* Inline Submit Form */}
                {selectedCase && (
                  <form
                    id="appeal-form"
                    onSubmit={handleSubmit}
                    className="rounded-xl bg-accent-soft/60 border border-accent-border p-5 space-y-3"
                  >
                    <h3 className="font-atlas text-base font-bold text-ink">
                      Submit Appeal for Case #{selectedCase.id} (
                      {humanizeAction(selectedCase.action)})
                    </h3>
                    <p id="appeal-instructions" className="text-sm text-ink-secondary">
                      Explain why you think this action was a mistake or should be reduced. A different moderator has 72 hours to decide. If the deadline passes without a decision, your appeal closes and the original action is upheld.
                    </p>
                    <label htmlFor="appeal-reason-input" className="block text-sm font-semibold text-ink">
                      Appeal explanation for Case #{selectedCase.id}
                    </label>
                    <textarea
                      id="appeal-reason-input"
                      ref={reasonRef}
                      aria-describedby="appeal-instructions appeal-length"
                      disabled={submitting}
                      rows={4}
                      required
                      minLength={10}
                      maxLength={1500}
                      value={reason}
                      onChange={(e) => setReason(e.target.value)}
                      placeholder="What would you like the reviewing moderator to know?"
                      className="w-full rounded-xl bg-card border border-line-strong px-3.5 py-2.5 text-sm text-ink placeholder:text-ink-muted focus:border-accent"
                    />
                    <p id="appeal-length" className="text-xs text-ink-secondary">
                      10 to 1,500 characters. You have entered {Array.from(reason.trim()).length}.
                    </p>
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="submit"
                        disabled={submitting}
                        className="wlm-pressable rounded-xl bg-accent hover:bg-accent-hover disabled:opacity-60 px-4 py-2 text-xs font-semibold text-on-accent transition-colors"
                      >
                        {submitting ? 'Submitting...' : 'Submit Appeal'}
                      </button>
                      <button
                        type="button"
                        onClick={() => changeCase(null)}
                        disabled={submitting}
                        className="wlm-pressable rounded-xl bg-card hover:bg-hover border border-line px-4 py-2 text-xs font-semibold text-ink transition-colors"
                      >
                        Cancel
                      </button>
                    </div>
                  </form>
                )}

                {/* Existing Appeals */}
                <section className="space-y-3 border-t border-line pt-6">
                  <h2 className="font-atlas text-lg font-bold text-ink flex items-center gap-2">
                    <ClockIcon className="h-5 w-5 text-accent-ink" aria-hidden="true" />
                    Your Submitted Appeals
                  </h2>
                  {data.appeals.length === 0 ? (
                    <p className="text-sm text-ink-muted">You have not submitted any appeals yet.</p>
                  ) : (
                    <div className="space-y-3">
                      {data.appeals.map((a) => (
                        <div key={a.id} className="wlm-inset p-4 space-y-2">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex items-center gap-2">
                              <span className="font-mono text-xs text-ink-muted">
                                Appeal #{a.id} · Case #{a.case_id}
                              </span>
                              <span className="text-xs text-ink-secondary">
                                {humanizeAction(a.action)}
                              </span>
                            </div>
                            <span
                              className={`rounded-full border px-2.5 py-0.5 text-xs font-semibold capitalize ${
                                APPEAL_BADGES[a.status] || 'bg-card text-ink-secondary border-line'
                              }`}
                            >
                              {a.status}
                            </span>
                          </div>
                          <p className="text-sm text-ink whitespace-pre-wrap [overflow-wrap:anywhere]">{a.reason}</p>
                          {a.reviewer_reason && (
                            <div className="rounded-lg bg-card border border-line p-3 text-xs text-ink-secondary flex items-start gap-2">
                              <CheckCircleIcon
                                className="h-4 w-4 text-accent-ink shrink-0 mt-0.5"
                                aria-hidden="true"
                              />
                              <div>
                                <p className="font-semibold text-ink mb-0.5">Staff Decision Note</p>
                                <p className="[overflow-wrap:anywhere]">{a.reviewer_reason}</p>
                              </div>
                            </div>
                          )}
                          <p className="text-xs text-ink-muted">
                            Submitted <TimeDisplay value={a.created_at} />
                            {a.status === 'pending' && a.timeout_at && (
                              <>
                                {' · '}Review window ends{' '}
                                <TimeDisplay value={a.timeout_at} mode="local" />
                              </>
                            )}
                            {a.status !== 'pending' && a.resolved_at && (
                              <>
                                {' · '}Reviewed{' '}
                                <TimeDisplay value={a.resolved_at} mode="local" />
                              </>
                            )}
                          </p>
                        </div>
                      ))}
                    </div>
                  )}
                </section>
              </div>
            )
          )}
        </div>
      </div>
      <ConfirmDialog
        open={Boolean(discard)}
        title="Discard your appeal draft?"
        description="Your explanation has not been submitted. You can keep editing or discard it to continue."
        variant="warning"
        confirmLabel="Discard draft"
        cancelLabel="Keep editing"
        onCancel={() => setDiscard(null)}
        onConfirm={() => {
          setDiscard(null);
          discard?.run();
        }}
      />
    </MemberAtlasShell>
  );
}
