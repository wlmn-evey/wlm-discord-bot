import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import {
  ArrowTopRightOnSquareIcon,
  CheckCircleIcon,
  EnvelopeIcon,
  HeartIcon,
  KeyIcon,
  LockClosedIcon,
  SparklesIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, apiUrl, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';
import { BrandBadge } from '../components/BrandLogo';
import MemberServerPicker from '../components/MemberServerPicker';
import { safeHttpsUrl } from '../utils/format';

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable: 'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

const LINK_STATUS_BADGES = {
  verified: {
    label: '✓ Verified Supporter',
    cls: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40',
  },
  pending: {
    label: '⏳ Pending Review',
    cls: 'bg-amber-500/15 text-amber-300 border-amber-500/40',
  },
  revoked: {
    label: '✕ Revoked',
    cls: 'bg-rose-500/15 text-rose-300 border-rose-500/40',
  },
  expired: {
    label: '• Expired',
    cls: 'bg-gray-600/30 text-gray-300 border-gray-500/40',
  },
};

export default function MemberDonateClaim() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;
  const [loading, setLoading] = useState(true);
  const [member, setMember] = useState(null);
  const [statusData, setStatusData] = useState(null);
  const [notEnabledForGuild, setNotEnabledForGuild] = useState(false);
  const [error, setError] = useState(null);

  const [email, setEmail] = useState('');
  const [code, setCode] = useState('');
  const [step, setStep] = useState('email'); // 'email' | 'code'
  const [requestNotice, setRequestNotice] = useState('');
  const [verifiedBanner, setVerifiedBanner] = useState('');
  const [submitting, setSubmitting] = useState(false);

  const [unlinkTarget, setUnlinkTarget] = useState(null);
  const [unlinking, setUnlinking] = useState(false);
  const [authErrorParam] = useState(() =>
    new URLSearchParams(window.location.search).get('auth_error')
  );
  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);

  const handleSelectGuild = useCallback(
    (gid, _guild, opts = {}) => {
      const next = new URLSearchParams(searchParams);
      if (gid) next.set('guild_id', gid);
      else next.delete('guild_id');
      setSearchParams(next, { replace: Boolean(opts.replace) });
      setNotEnabledForGuild(false);
      setStep('email');
      setEmail('');
      setCode('');
      setRequestNotice('');
      setVerifiedBanner('');
      setUnlinkTarget(null);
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
    setStatusData(null);
    setNotEnabledForGuild(false);
    setEmail('');
    setCode('');
    setStep('email');
    setRequestNotice('');
    setVerifiedBanner('');
    setUnlinkTarget(null);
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

      try {
        const data = await apiFetch('/api/member/donations/status', {
          suppressUnauthorized: true,
          guildId: selectedGuildId,
          signal: controller.signal,
        });
        if (seq !== requestSeqRef.current) return;
        setStatusData(data);
        setNotEnabledForGuild(false);
        setError(null);
      } catch (donErr) {
        if (donErr?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        if (donErr.status === 403 && donErr.code === 'donations_not_enabled_for_guild') {
          setStatusData(null);
          setNotEnabledForGuild(true);
          setError(null);
        } else if (donErr.status === 403) {
          setStatusData(null);
          setNotEnabledForGuild(false);
          const msg =
            donErr.message || 'You do not have access to supporter claiming on this server.';
          if (!silent) setError(msg);
          else toast.error(msg);
        } else {
          throw donErr;
        }
      }
    } catch (err) {
      if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
      if (err.status === 401 || (!meResolved && err.status === 403)) {
        resetSessionState();
      } else if (!silent) {
        setError(err.message || 'Could not load your supporter claim status right now.');
      } else {
        toast.error(err.message || 'Could not refresh your supporter status.');
      }
    } finally {
      if (!silent && seq === requestSeqRef.current) setLoading(false);
    }
  }, [selectedGuildId, resetSessionState, toast]);

  useEffect(() => {
    document.title = 'Support WLMN & Claim Supporter Role · WLM Community';
    loadAll();
    return () => {
      if (abortRef.current) {
        abortRef.current.abort();
      }
    };
  }, [loadAll]);

  const handleRequestCode = async (e) => {
    e.preventDefault();
    if (submitting) return;
    const trimmed = email.trim();
    if (!trimmed || !trimmed.includes('@')) {
      toast.error('Please enter the email address you used on Givebutter.');
      return;
    }
    setSubmitting(true);
    setVerifiedBanner('');
    try {
      const res = await apiFetch('/api/member/donations/claim/request', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
        body: JSON.stringify({ email: trimmed }),
      });
      setRequestNotice(res.message || 'Check your email for a 6-digit verification code.');
      setStep('code');
      setCode('');
      toast.success('Verification code requested. Check your inbox!');
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not request a verification code right now.');
      }
    } finally {
      setSubmitting(false);
    }
  };

  const handleVerifyCode = async (e) => {
    e.preventDefault();
    if (submitting) return;
    const trimmedEmail = email.trim();
    const cleanedCode = code.replace(/[\s-]/g, '');
    if (!/^\d{6}$/.test(cleanedCode)) {
      toast.error('Please enter the 6-digit numeric code from your email.');
      return;
    }
    setSubmitting(true);
    try {
      const res = await apiFetch('/api/member/donations/claim/verify', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
        body: JSON.stringify({ email: trimmedEmail, code: cleanedCode }),
      });
      if (res.verified) {
        setVerifiedBanner(res.message);
        setRequestNotice('');
        setCode('');
        setEmail('');
        setStep('email');
        toast.success('Supporter donation verified!');
        await loadAll({ silent: true });
      } else {
        toast.error(res.message || 'Verification failed.');
      }
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Verification failed. Please check the code and try again.');
      }
    } finally {
      setSubmitting(false);
    }
  };

  const handleUnlinkConfirm = async () => {
    if (!unlinkTarget || unlinking) return;
    setUnlinking(true);
    try {
      const res = await apiFetch(`/api/member/donations/links/${unlinkTarget.id}`, {
        method: 'DELETE',
        suppressUnauthorized: true,
        guildId: selectedGuildId,
      });
      toast.success(res.message || 'Donor link removed.');
      setUnlinkTarget(null);
      await loadAll({ silent: true });
    } catch (err) {
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not remove that donor link.');
      }
    } finally {
      setUnlinking(false);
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

  const donationUrl = safeHttpsUrl(statusData?.donation_url) || 'https://givebutter.com/wlmn';
  const activeLinks = (statusData?.links || []).filter((l) => l.status !== 'revoked');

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
          <div className="flex flex-wrap items-center gap-4">
            <Link to={withGuildQuery('/privacy', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              My Privacy Settings
            </Link>
            <Link to={withGuildQuery('/privacy/request', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              Data Request Form
            </Link>
            <Link to={withGuildQuery('/appeals', selectedGuildId)} className="text-indigo-300 hover:text-indigo-200">
              Moderation Appeals
            </Link>
          </div>
        </div>

        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
          filterGivebutter
        />

        <div className="bg-gray-800 border border-gray-700 rounded-2xl p-6 sm:p-8 shadow-xl space-y-6">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div className="flex items-start gap-3.5">
              <div className="p-3 rounded-xl bg-amber-500/15 border border-amber-500/35 text-amber-300">
                <HeartIcon className="h-7 w-7" />
              </div>
              <div>
                <h1 className="text-2xl font-bold text-white">Support WLMN</h1>
                <p className="text-sm text-gray-300 mt-1">
                  Donate via Givebutter to sustain community programs — and optionally claim your Discord{' '}
                  <strong className="text-amber-200">Supporter</strong> role.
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

          <div className="rounded-xl bg-amber-500/10 border border-amber-500/30 p-4 flex flex-wrap items-center justify-between gap-4">
            <div className="space-y-1 max-w-xl">
              <p className="text-sm font-semibold text-amber-200">
                Anonymous donations are always welcome
              </p>
              <p className="text-xs text-amber-100/80">
                Claiming your Supporter role is 100% optional. When you do claim, we immediately hash your email with
                HMAC-SHA256 and never store your plaintext email address.
              </p>
            </div>
            <a
              href={donationUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1.5 rounded-lg bg-amber-500 hover:bg-amber-400 text-gray-950 font-semibold text-sm px-4 py-2.5 transition shrink-0"
            >
              Donate via Givebutter
              <ArrowTopRightOnSquareIcon className="h-4 w-4" />
            </a>
          </div>

          {authErrorParam && !member && (
            <div className="p-3.5 rounded-xl bg-amber-900/40 border border-amber-600/60 text-amber-200 text-sm">
              {AUTH_ERROR_MESSAGES[authErrorParam] || 'Discord sign-in could not be completed. Please try again.'}
            </div>
          )}

          {verifiedBanner && (
            <div className="rounded-xl bg-emerald-900/40 border border-emerald-500/50 p-4 flex items-start gap-3 text-emerald-200 text-sm">
              <CheckCircleIcon className="h-5 w-5 shrink-0 mt-0.5 text-emerald-300" />
              <div>
                <p className="font-semibold text-emerald-100">Supporter Role Verified!</p>
                <p className="mt-0.5">{verifiedBanner}</p>
              </div>
            </div>
          )}

          {loading ? (
            <div className="py-12 text-center text-gray-400 text-sm">
              Loading your supporter status...
            </div>
          ) : error ? (
            <div className="p-4 rounded-xl bg-red-900/40 border border-red-600/60 text-red-200 text-sm">
              {error}
            </div>
          ) : !member ? (
            <div className="bg-gray-900/70 border border-gray-700 rounded-xl p-6 text-center space-y-4">
              <SparklesIcon className="h-8 w-8 text-indigo-400 mx-auto" />
              <h2 className="text-lg font-semibold text-white">
                Already donated? Sign in with Discord to claim your Supporter role
              </h2>
              <p className="text-sm text-gray-300 max-w-lg mx-auto">
                Sign in with your Discord account so we know who to grant the Supporter role to. You&apos;ll then confirm
                ownership of the email address you donated with using a quick 6-digit code.
              </p>
              <a
                href={apiUrl(
                  `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                    withGuildQuery('/donate', selectedGuildId)
                  )}`
                )}
                className="inline-flex items-center justify-center rounded-lg bg-indigo-600 hover:bg-indigo-500 px-5 py-2.5 text-sm font-semibold text-white transition"
              >
                Sign in with Discord
              </a>
            </div>
          ) : notEnabledForGuild ? (
            <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-6 text-center space-y-2">
              <h2 className="text-base font-semibold text-white">
                Supporter Role Claiming Not Enabled for This Server
              </h2>
              <p className="text-sm text-gray-400 max-w-md mx-auto">
                Givebutter Supporter role perks are available on the primary WLM server and
                connected Community Network servers. Use the server picker above if you belong to an
                eligible server.
              </p>
            </div>
          ) : statusData ? (
            <div className="space-y-6">
              {/* Current Linked Status */}
              {statusData.links.length > 0 && (
                <section className="space-y-3">
                  <h2 className="text-base font-semibold text-white flex items-center gap-2">
                    <SparklesIcon className="h-5 w-5 text-amber-400" />
                    Your Supporter Links
                  </h2>
                  <div className="space-y-2.5">
                    {statusData.links.map((link) => {
                      const badge = LINK_STATUS_BADGES[link.status] || LINK_STATUS_BADGES.expired;
                      return (
                        <div
                          key={link.id}
                          className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 flex flex-wrap items-center justify-between gap-3"
                        >
                          <div className="space-y-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="font-mono text-sm text-white">{link.masked_email}</span>
                              <span className={`rounded-full border px-2.5 py-0.5 text-xs font-semibold ${badge.cls}`}>
                                {badge.label}
                              </span>
                            </div>
                            <p className="text-xs text-gray-400">
                              Linked <TimeDisplay value={link.linked_at} />
                              {link.verified_at && (
                                <>
                                  {' · '}Verified <TimeDisplay value={link.verified_at} />
                                </>
                              )}
                            </p>
                            {link.revocation_reason && link.status === 'revoked' && (
                              <p className="text-xs text-rose-300/90">{link.revocation_reason}</p>
                            )}
                          </div>
                          {link.status !== 'revoked' && (
                            <button
                              type="button"
                              onClick={() => setUnlinkTarget(link)}
                              className="inline-flex items-center gap-1 rounded-lg bg-gray-800 hover:bg-rose-900/50 border border-gray-700 hover:border-rose-600/60 px-3 py-1.5 text-xs font-semibold text-gray-200 hover:text-rose-200 transition"
                            >
                              <TrashIcon className="h-3.5 w-3.5" />
                              Unlink
                            </button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                </section>
              )}

              {/* Claim Flow */}
              {!statusData.is_guild_member ? (
                <div className="rounded-xl bg-amber-900/30 border border-amber-600/50 p-5 text-sm text-amber-200">
                  Your Discord account is not currently in the WLMN Discord server. Join the server first, then return
                  here to claim your Supporter role.
                </div>
              ) : !statusData.self_service_claim_enabled ? (
                <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-5 text-sm text-gray-300">
                  Self-service Supporter claiming is currently paused. Please open{' '}
                  <code className="text-indigo-300">/ask-a-mod</code> in Discord and share the email you donated with so
                  an admin can verify your Supporter role.
                </div>
              ) : !statusData.claim_ready ? (
                <div className="rounded-xl bg-gray-900/70 border border-amber-500/40 p-5 text-sm text-gray-300 space-y-2">
                  <p className="font-semibold text-amber-200">Self-service email verification is almost ready</p>
                  <p>
                    Server admins haven&apos;t finished connecting transactional email delivery yet. In the meantime,
                    open <code className="text-indigo-300">/ask-a-mod</code> in Discord and share your Givebutter email
                    so an admin can verify your Supporter role manually.
                  </p>
                </div>
              ) : (
                <section className="rounded-xl bg-gray-900/70 border border-gray-700 p-5 sm:p-6 space-y-5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <h2 className="text-lg font-semibold text-white">
                      {activeLinks.some((l) => l.status === 'verified')
                        ? 'Link Another Donation Email'
                        : 'Claim Your Supporter Role'}
                    </h2>
                    <span className="text-xs text-gray-400">
                      Step {step === 'email' ? '1 of 2' : '2 of 2'}
                    </span>
                  </div>

                  {step === 'email' ? (
                    <form onSubmit={handleRequestCode} className="space-y-4">
                      <div>
                        <label
                          htmlFor="donate-claim-email"
                          className="block text-sm font-medium text-gray-200 mb-1.5"
                        >
                          Givebutter Donation Email
                        </label>
                        <div className="relative">
                          <EnvelopeIcon className="h-5 w-5 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2" />
                          <input
                            id="donate-claim-email"
                            type="email"
                            required
                            autoComplete="email"
                            value={email}
                            onChange={(e) => setEmail(e.target.value)}
                            placeholder="you@example.com"
                            className="w-full rounded-lg bg-gray-800 border border-gray-600 focus:border-indigo-500 focus:ring-1 focus:ring-indigo-500 pl-10 pr-3.5 py-2.5 text-sm text-white placeholder-gray-500"
                          />
                        </div>
                        <p className="text-xs text-gray-400 mt-1.5">
                          Use the <strong>exact email address</strong> you entered when donating on Givebutter (it does
                          not need to match your Discord login email).
                        </p>
                      </div>
                      <button
                        type="submit"
                        disabled={submitting}
                        className="inline-flex items-center justify-center rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-white transition"
                      >
                        {submitting ? 'Sending Code...' : 'Send 6-Digit Verification Code'}
                      </button>
                    </form>
                  ) : (
                    <form onSubmit={handleVerifyCode} className="space-y-4">
                      {requestNotice && (
                        <div className="rounded-lg bg-indigo-950/60 border border-indigo-500/40 p-3.5 text-xs text-indigo-200">
                          {requestNotice}
                        </div>
                      )}
                      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-300">
                        <span>
                          Verifying email: <strong className="text-white">{email}</strong>
                        </span>
                        <button
                          type="button"
                          onClick={() => {
                            setStep('email');
                            setCode('');
                          }}
                          className="text-indigo-300 hover:text-indigo-200 underline"
                        >
                          Use a different email
                        </button>
                      </div>
                      <div>
                        <label
                          htmlFor="donate-claim-code"
                          className="block text-sm font-medium text-gray-200 mb-1.5"
                        >
                          6-Digit Verification Code
                        </label>
                        <div className="relative">
                          <KeyIcon className="h-5 w-5 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2" />
                          <input
                            id="donate-claim-code"
                            type="text"
                            inputMode="numeric"
                            autoComplete="one-time-code"
                            required
                            maxLength={8}
                            value={code}
                            onChange={(e) => setCode(e.target.value)}
                            placeholder="123456"
                            className="w-full rounded-lg bg-gray-800 border border-gray-600 focus:border-indigo-500 focus:ring-1 focus:ring-indigo-500 pl-10 pr-3.5 py-2.5 text-base font-mono tracking-widest text-white placeholder-gray-500"
                          />
                        </div>
                        <p className="text-xs text-gray-400 mt-1.5">
                          Codes expire after {statusData.code_ttl_minutes} minutes. Switching between laptop and phone
                          works fine as long as you&apos;re signed into Discord here.
                        </p>
                      </div>
                      <div className="flex flex-wrap items-center gap-3">
                        <button
                          type="submit"
                          disabled={submitting}
                          className="inline-flex items-center justify-center rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-white transition"
                        >
                          {submitting ? 'Verifying...' : 'Verify & Activate Supporter Role'}
                        </button>
                        <button
                          type="button"
                          disabled={submitting}
                          onClick={handleRequestCode}
                          className="rounded-lg bg-gray-700 hover:bg-gray-600 disabled:opacity-60 px-4 py-2.5 text-xs font-semibold text-gray-100"
                        >
                          Resend Code
                        </button>
                      </div>
                    </form>
                  )}

                  <div className="pt-4 border-t border-gray-800 flex items-start gap-2.5 text-xs text-gray-400">
                    <LockClosedIcon className="h-4 w-4 shrink-0 mt-0.5 text-gray-400" />
                    <p>
                      Didn&apos;t receive an email after a few minutes? Check your spam folder, double-check you entered
                      the same email used on Givebutter, or open <code className="text-indigo-300">/ask-a-mod</code> in
                      Discord for manual verification.
                    </p>
                  </div>
                </section>
              )}
            </div>
          ) : null}
        </div>
      </div>

      <ConfirmDialog
        open={Boolean(unlinkTarget)}
        variant="warning"
        title="Unlink this donation?"
        description={
          unlinkTarget
            ? `This will remove your link to ${unlinkTarget.masked_email}. If you have no other verified donation links, your Discord Supporter role will also be removed.`
            : ''
        }
        confirmLabel="Unlink Donation"
        busy={unlinking}
        onConfirm={handleUnlinkConfirm}
        onCancel={() => setUnlinkTarget(null)}
      />
    </div>
  );
}
