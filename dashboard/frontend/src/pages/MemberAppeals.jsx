import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  CheckCircleIcon,
  ClockIcon,
  ScaleIcon,
  ShieldExclamationIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import TimeDisplay from '../components/TimeDisplay';
import { BrandBadge } from '../components/BrandLogo';
import MemberServerPicker from '../components/MemberServerPicker';
import { humanizeAction } from '../utils/format';

const APPEAL_BADGES = {
  pending: 'bg-amber-500/15 text-amber-300 border-amber-500/40',
  upheld: 'bg-rose-500/15 text-rose-300 border-rose-500/40',
  reduced: 'bg-sky-500/15 text-sky-300 border-sky-500/40',
  overturned: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40',
};

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable: 'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

export default function MemberAppeals() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;
  const [loading, setLoading] = useState(true);
  const [member, setMember] = useState(null);
  const [data, setData] = useState(null);
  const [error, setError] = useState(null);
  const [authErrorParam] = useState(() =>
    new URLSearchParams(window.location.search).get('auth_error')
  );

  const [selectedCase, setSelectedCase] = useState(null);
  const [reason, setReason] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);

  const handleSelectGuild = useCallback(
    (gid, _guild, opts = {}) => {
      const next = new URLSearchParams(searchParams);
      if (gid) next.set('guild_id', gid);
      else next.delete('guild_id');
      setSearchParams(next, { replace: Boolean(opts.replace) });
      setSelectedCase(null);
      setReason('');
      setError(null);
    },
    [searchParams, setSearchParams]
  );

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

  const resetSessionState = useCallback(() => {
    setMember(null);
    setData(null);
    setSelectedCase(null);
    setReason('');
    setError(null);
  }, []);

  const loadAll = useCallback(async ({ silent = false } = {}) => {
    const seq = ++requestSeqRef.current;
    if (abortRef.current) {
      abortRef.current.abort();
    }
    const controller = new AbortController();
    abortRef.current = controller;

    if (!silent) {
      setLoading(true);
      setError(null);
    }

    let meResolved = false;
    try {
      const me = await apiFetch('/api/member/me', {
        suppressUnauthorized: true,
        signal: controller.signal,
      });
      if (seq !== requestSeqRef.current) return;
      meResolved = true;
      setMember(me);

      const res = await apiFetch('/api/member/appeals', {
        suppressUnauthorized: true,
        guildId: selectedGuildId,
        signal: controller.signal,
      });
      if (seq !== requestSeqRef.current) return;
      setData(res);
      setError(null);
    } catch (err) {
      if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
      if (err.status === 401 || (!meResolved && err.status === 403)) {
        resetSessionState();
      } else if (err.status === 403) {
        setData(null);
        setSelectedCase(null);
        setReason('');
        const msg = err.message || 'You do not have access to moderation appeals on this server.';
        if (!silent) setError(msg);
        else toast.error(msg);
      } else if (!silent) {
        setError(err.message || 'Could not load your moderation appeals right now.');
      } else {
        toast.error(err.message || 'Could not refresh your moderation appeals.');
      }
    } finally {
      if (!silent && seq === requestSeqRef.current) setLoading(false);
    }
  }, [selectedGuildId, resetSessionState, toast]);

  useEffect(() => {
    document.title = 'Moderation Appeals · WLM Community';
    loadAll();
    return () => {
      if (abortRef.current) {
        abortRef.current.abort();
      }
    };
  }, [loadAll]);

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (!selectedCase || submitting) return;
    if (reason.trim().length < 10) {
      toast.error('Please write at least 10 characters explaining your appeal.');
      return;
    }
    setSubmitting(true);
    try {
      await apiFetch('/api/member/appeals', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
        body: JSON.stringify({
          case_id: selectedCase.id,
          reason: reason.trim(),
        }),
      });
      toast.success(`Appeal submitted for Case #${selectedCase.id}.`);
      setSelectedCase(null);
      setReason('');
      await loadAll({ silent: true });
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not submit your appeal.');
      }
    } finally {
      setSubmitting(false);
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

  return (
    <div className="min-h-screen bg-gray-900 text-gray-100 py-10 px-4 sm:px-6">
      <div className="max-w-3xl mx-auto space-y-6">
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
            <Link to={withGuildQuery('/privacy/request', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              Data Request Form
            </Link>
          </div>
        </div>

        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
          allowExternalSelection
        />

        <div className="bg-gray-800 border border-gray-700 rounded-2xl p-6 sm:p-8 shadow-xl space-y-6">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="flex items-center gap-3.5">
              <div className="p-3 rounded-xl bg-indigo-500/15 border border-indigo-500/30 text-indigo-300">
                <ScaleIcon className="h-7 w-7" />
              </div>
              <div>
                <h1 className="text-2xl font-bold text-white">Moderation Appeals</h1>
                <p className="text-sm text-gray-400">
                  Request an independent staff review of a warning, timeout, kick, or ban on your account.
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
              {AUTH_ERROR_MESSAGES[authErrorParam] || 'Discord sign-in could not be completed. Please try again.'}
            </div>
          )}

          {loading ? (
            <div className="py-12 text-center text-gray-400 text-sm">Loading your appeal records...</div>
          ) : error ? (
            <div className="p-4 rounded-xl bg-red-900/40 border border-red-600/60 text-red-200 text-sm">
              {error}
            </div>
          ) : !member ? (
            <div className="bg-gray-900/70 border border-gray-700 rounded-xl p-6 text-center space-y-4">
              <h2 className="text-lg font-semibold text-white">Sign in with Discord to review your cases</h2>
              <p className="text-sm text-gray-300 max-w-lg mx-auto">
                This portal works even if you were kicked or banned from the server. Appeals are always reviewed by a different moderator within 72 hours.
              </p>
              <a
                href={apiUrl(
                  `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                    withGuildQuery('/appeals', selectedGuildId)
                  )}`
                )}
                className="inline-flex items-center justify-center rounded-lg bg-indigo-600 hover:bg-indigo-500 px-5 py-2.5 text-sm font-semibold text-white transition"
              >
                Sign in with Discord
              </a>
            </div>
          ) : (
            data && (
              <div className="space-y-8">
                {/* Appealable Cases */}
                <section className="space-y-3">
                  <h2 className="text-lg font-semibold text-white flex items-center gap-2">
                    <ShieldExclamationIcon className="h-5 w-5 text-amber-400" />
                    Moderation Cases on Your Account
                  </h2>
                  {data.cases.length === 0 ? (
                    <div className="rounded-xl bg-gray-900/60 border border-gray-700 p-5 text-sm text-gray-400">
                      No active appealable moderation cases found on your account.
                    </div>
                  ) : (
                    <div className="space-y-2.5">
                      {data.cases.map((c) => (
                        <div
                          key={c.id}
                          className="rounded-xl bg-gray-900/60 border border-gray-700 p-4 flex flex-wrap items-start justify-between gap-3"
                        >
                          <div className="space-y-1 min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="font-mono text-xs text-gray-400">Case #{c.id}</span>
                              <span className="rounded-full bg-gray-700 px-2.5 py-0.5 text-xs font-semibold text-white">
                                {humanizeAction(c.action)}
                              </span>
                              <span className="text-xs text-gray-400">
                                <TimeDisplay value={c.created_at} />
                              </span>
                            </div>
                            <p className="text-sm text-gray-200 break-words">{c.reason}</p>
                          </div>
                          {c.already_appealed ? (
                            <span
                              className={`rounded-full border px-2.5 py-1 text-xs font-semibold capitalize ${
                                APPEAL_BADGES[c.appeal_status] || 'bg-gray-700 text-gray-200 border-gray-600'
                              }`}
                            >
                              Appealed ({c.appeal_status})
                            </span>
                          ) : (
                            <button
                              type="button"
                              onClick={() => {
                                setSelectedCase(c);
                                setReason('');
                              }}
                              className="rounded-lg bg-indigo-600 hover:bg-indigo-500 px-3.5 py-1.5 text-xs font-semibold text-white transition"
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
                    onSubmit={handleSubmit}
                    className="rounded-xl bg-indigo-950/35 border border-indigo-500/40 p-5 space-y-3"
                  >
                    <h3 className="text-base font-semibold text-white">
                      Submit Appeal for Case #{selectedCase.id} ({humanizeAction(selectedCase.action)})
                    </h3>
                    <p className="text-xs text-indigo-200/80">
                      Explain calmly why you believe this action was mistaken or should be reduced. A different moderator will review your request within 72 hours.
                    </p>
                    <textarea
                      rows={4}
                      required
                      minLength={10}
                      maxLength={1500}
                      value={reason}
                      onChange={(e) => setReason(e.target.value)}
                      placeholder="Provide context or anything you'd like the reviewing staff member to know (10–1,500 characters)..."
                      className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3.5 py-2.5 text-sm text-white placeholder-gray-500"
                    />
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="submit"
                        disabled={submitting}
                        className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-4 py-2 text-xs font-semibold text-white"
                      >
                        {submitting ? 'Submitting...' : 'Submit Appeal'}
                      </button>
                      <button
                        type="button"
                        onClick={() => setSelectedCase(null)}
                        className="rounded-lg bg-gray-700 hover:bg-gray-600 px-4 py-2 text-xs font-semibold text-gray-100"
                      >
                        Cancel
                      </button>
                    </div>
                  </form>
                )}

                {/* Existing Appeals */}
                <section className="space-y-3 border-t border-gray-700 pt-6">
                  <h2 className="text-lg font-semibold text-white flex items-center gap-2">
                    <ClockIcon className="h-5 w-5 text-indigo-400" />
                    Your Submitted Appeals
                  </h2>
                  {data.appeals.length === 0 ? (
                    <p className="text-sm text-gray-400">You have not submitted any appeals yet.</p>
                  ) : (
                    <div className="space-y-3">
                      {data.appeals.map((a) => (
                        <div
                          key={a.id}
                          className="rounded-xl bg-gray-900/60 border border-gray-700 p-4 space-y-2"
                        >
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="flex items-center gap-2">
                              <span className="font-mono text-xs text-gray-400">
                                Appeal #{a.id} · Case #{a.case_id}
                              </span>
                              <span className="text-xs text-gray-300">{humanizeAction(a.action)}</span>
                            </div>
                            <span
                              className={`rounded-full border px-2.5 py-0.5 text-xs font-semibold capitalize ${
                                APPEAL_BADGES[a.status] || 'bg-gray-700 text-gray-200 border-gray-600'
                              }`}
                            >
                              {a.status}
                            </span>
                          </div>
                          <p className="text-sm text-gray-200">{a.reason}</p>
                          {a.reviewer_reason && (
                            <div className="rounded-lg bg-gray-800 border border-gray-700 p-3 text-xs text-gray-200 flex items-start gap-2">
                              <CheckCircleIcon className="h-4 w-4 text-indigo-300 shrink-0 mt-0.5" />
                              <div>
                                <p className="font-semibold text-gray-300 mb-0.5">Staff Decision Note</p>
                                <p>{a.reviewer_reason}</p>
                              </div>
                            </div>
                          )}
                          <p className="text-xs text-gray-400">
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
    </div>
  );
}
