import React, { useCallback, useEffect, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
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
import MemberAtlasShell from '../components/MemberAtlasShell';
import MemberServerPicker from '../components/MemberServerPicker';
import { safeHttpsUrl } from '../utils/format';

const DEFAULT_GUILD_SENTINEL = '__default__';

const AUTH_ERROR_MESSAGES = {
  cancelled: 'Discord sign-in was cancelled.',
  oauth_failed: 'Discord sign-in failed or timed out. Please try again.',
  discord_unavailable:
    'Discord was temporarily unavailable while verifying your account. Please try again.',
  unauthorized: 'Could not verify your Discord account. Please try signing in again.',
};

const LINK_STATUS_BADGES = {
  verified: {
    label: '✓ Verified Supporter',
    cls: 'bg-sage-bg text-sage-ink border-sage-border',
  },
  pending: {
    label: '⏳ Pending Review',
    cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
  revoked: {
    label: '✕ Revoked',
    cls: 'bg-clay-bg text-clay-ink border-clay-border',
  },
  expired: {
    label: '• Expired',
    cls: 'bg-inset text-ink-muted border-line',
  },
};

export default function MemberDonateClaim() {
  const toast = useToast();
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGuildId = searchParams.get('guild_id') || null;
  const [loading, setLoading] = useState(true);
  const [member, setMember] = useState(null);
  const [activeGuild, setActiveGuild] = useState(null);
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
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));

  const requestSeqRef = useRef(0);
  const abortRef = useRef(null);
  const activeGuildRef = useRef(selectedGuildId);
  const loadedGuildIdRef = useRef(null);
  const inFlightGuildIdRef = useRef(null);
  const guildSwitchEpochRef = useRef(0);
  const submitInFlightRef = useRef(false);
  const unlinkInFlightRef = useRef(false);

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const next = new URLSearchParams(searchParams);
    next.delete('auth_error');
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);

  const resetSessionState = useCallback(() => {
    loadedGuildIdRef.current = null;
    inFlightGuildIdRef.current = null;
    submitInFlightRef.current = false;
    unlinkInFlightRef.current = false;
    setMember(null);
    setActiveGuild(null);
    setStatusData(null);
    setNotEnabledForGuild(false);
    setEmail('');
    setCode('');
    setStep('email');
    setRequestNotice('');
    setVerifiedBanner('');
    setUnlinkTarget(null);
    setSubmitting(false);
    setUnlinking(false);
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

        try {
          const data = await apiFetch('/api/member/donations/status', {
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

          setStatusData(data);
          setNotEnabledForGuild(false);
          setError(null);
        } catch (donErr) {
          if (donErr?.name === 'AbortError' || seq !== requestSeqRef.current) return;
          inFlightGuildIdRef.current = null;
          if (donErr.status === 403 && donErr.code === 'donations_not_enabled_for_guild') {
            loadedGuildIdRef.current = targetGuildId || me?.guild_id || null;
            setStatusData(null);
            setNotEnabledForGuild(true);
            setError(null);
          } else if (donErr.status === 403) {
            loadedGuildIdRef.current = null;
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
        inFlightGuildIdRef.current = null;
        loadedGuildIdRef.current = null;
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
    },
    [resetSessionState, toast]
  );

  const handleSelectGuild = useCallback(
    (gid, guild, opts = {}) => {
      if (guild) {
        setActiveGuild(guild);
      }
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

  // Reset open unlink modal, claim flow drafts, and banners on any guild switch
  // (including Browser Back/Forward), while avoiding double-loads on bare /donate -> primary.
  useEffect(() => {
    document.title = 'Community Supporters';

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
    unlinkInFlightRef.current = false;

    setStatusData(null);
    setNotEnabledForGuild(false);
    setStep('email');
    setEmail('');
    setCode('');
    setRequestNotice('');
    setVerifiedBanner('');
    setUnlinkTarget(null);
    setSubmitting(false);
    setUnlinking(false);
    setError(null);
    loadAll({ guildId: selectedGuildId });
  }, [selectedGuildId, loadAll]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const handleRequestCode = async (e) => {
    e.preventDefault();
    if (submitInFlightRef.current) return;
    const trimmed = email.trim();
    if (!trimmed || !trimmed.includes('@')) {
      toast.error('Please enter the email address you used on Givebutter.');
      return;
    }

    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    submitInFlightRef.current = true;
    setSubmitting(true);
    setVerifiedBanner('');
    try {
      const res = await apiFetch('/api/member/donations/claim/request', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        body: JSON.stringify({ email: trimmed }),
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      setRequestNotice(res.message || 'Check your email for a 6-digit verification code.');
      setStep('code');
      setCode('');
      toast.success('Verification code requested. Check your inbox!');
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not request a verification code right now.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        submitInFlightRef.current = false;
        setSubmitting(false);
      }
    }
  };

  const handleVerifyCode = async (e) => {
    e.preventDefault();
    if (submitInFlightRef.current) return;
    const trimmedEmail = email.trim();
    const cleanedCode = code.replace(/[\s-]/g, '');
    if (!/^\d{6}$/.test(cleanedCode)) {
      toast.error('Please enter the 6-digit numeric code from your email.');
      return;
    }

    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    submitInFlightRef.current = true;
    setSubmitting(true);
    try {
      const res = await apiFetch('/api/member/donations/claim/verify', {
        method: 'POST',
        suppressUnauthorized: true,
        guildId: targetGuildId,
        body: JSON.stringify({ email: trimmedEmail, code: cleanedCode }),
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (res.verified) {
        setVerifiedBanner(res.message);
        setRequestNotice('');
        setCode('');
        setEmail('');
        setStep('email');
        toast.success('Supporter donation verified!');
        await loadAll({ silent: true, guildId: targetGuildId });
      } else {
        toast.error(res.message || 'Verification failed.');
      }
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Verification failed. Please check the code and try again.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        submitInFlightRef.current = false;
        setSubmitting(false);
      }
    }
  };

  const handleUnlinkConfirm = async () => {
    if (!unlinkTarget || unlinkInFlightRef.current) return;
    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    const linkId = unlinkTarget.id;
    unlinkInFlightRef.current = true;
    setUnlinking(true);
    try {
      const res = await apiFetch(`/api/member/donations/links/${linkId}`, {
        method: 'DELETE',
        suppressUnauthorized: true,
        guildId: targetGuildId,
      });
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      toast.success(res.message || 'Donor link removed.');
      setUnlinkTarget(null);
      await loadAll({ silent: true, guildId: targetGuildId });
    } catch (err) {
      if (targetGuildId !== activeGuildRef.current || startEpoch !== guildSwitchEpochRef.current) {
        return;
      }
      if (err.status === 401) {
        resetSessionState();
        toast.warning('Your session expired. Please sign in with Discord again.');
      } else {
        toast.error(err.message || 'Could not remove that donor link.');
      }
    } finally {
      if (startEpoch === guildSwitchEpochRef.current) {
        unlinkInFlightRef.current = false;
        setUnlinking(false);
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

  const effectiveGuildId = selectedGuildId || member?.guild_id || null;
  const guildName =
    statusData?.guild_name ||
    (activeGuild && (!selectedGuildId || activeGuild.guild_id === selectedGuildId)
      ? activeGuild.name
      : null);
  const orgName = statusData?.organization_name || guildName || null;
  const donationUrl = safeHttpsUrl(statusData?.donation_url);
  const activeLinks = (statusData?.links || []).filter((l) => l.status !== 'revoked');

  useEffect(() => {
    document.title = orgName ? `Support ${orgName} · Community Supporters` : 'Community Supporters';
  }, [orgName]);

  return (
    <>
      <MemberAtlasShell activePortal="donate" selectedGuildId={effectiveGuildId}>
        <MemberServerPicker
          enabled={Boolean(member)}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
          onActiveGuildChange={setActiveGuild}
          filterGivebutter
        />

        <div className="wlm-ledger rounded-2xl overflow-hidden divide-y divide-line">
          <header className="wlm-band-apricot px-6 py-7 sm:px-8 sm:py-8 space-y-5">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div className="space-y-2 max-w-xl">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.16em] text-band-apricot-accent flex items-center gap-1.5">
                  <HeartIcon className="h-4 w-4" aria-hidden="true" />
                  {orgName ? `${orgName} · Community Supporters` : 'Community Supporters'}
                </p>
                <h1 className="font-atlas text-2xl sm:text-3xl font-extrabold tracking-tight text-band-apricot-ink">
                  {orgName ? `Support ${orgName}` : 'Support Our Community'}
                </h1>
                <p className="text-sm text-band-apricot-muted leading-relaxed">
                  Donate via Givebutter to sustain community programs, and optionally claim your
                  Discord <strong className="text-band-apricot-ink">Supporter</strong> role.
                </p>
              </div>
              {member && (
                <div className="flex items-center gap-3 shrink-0">
                  <span className="text-xs text-band-apricot-muted">
                    Signed in as{' '}
                    <strong className="text-band-apricot-ink">
                      {member.display_name || member.username}
                    </strong>
                  </span>
                  <button
                    type="button"
                    onClick={handleSignOut}
                    className="wlm-pressable rounded-lg bg-band-apricot-surface hover:opacity-90 border border-band-apricot-line px-3 py-1.5 text-xs font-semibold text-band-apricot-ink transition-opacity"
                  >
                    Sign Out
                  </button>
                </div>
              )}
            </div>

            <div className="pt-4 border-t border-band-apricot-line flex flex-wrap items-center justify-between gap-4">
              <div className="space-y-1 max-w-xl">
                <p className="text-sm font-semibold text-band-apricot-ink">
                  Anonymous donations are always welcome
                </p>
                <p className="text-xs text-band-apricot-muted leading-relaxed">
                  Claiming your Supporter role is optional. We never save your actual email address;
                  we only keep a scrambled verification fingerprint so we can match your donation
                  privately.
                </p>
              </div>
              {donationUrl && (
                <a
                  href={donationUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-xl bg-band-apricot-fill hover:opacity-90 text-on-accent font-semibold text-sm px-4 py-2.5 transition-opacity shrink-0"
                >
                  Donate via Givebutter
                  <ArrowTopRightOnSquareIcon className="h-4 w-4" aria-hidden="true" />
                </a>
              )}
            </div>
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

            {verifiedBanner && (
              <div className="rounded-xl bg-sage-bg border border-sage-border p-4 flex items-start gap-3 text-sage-ink text-sm">
                <CheckCircleIcon
                  className="h-5 w-5 shrink-0 mt-0.5 text-sage-ink"
                  aria-hidden="true"
                />
                <div>
                  <p className="font-semibold text-sage-ink">Supporter Role Verified!</p>
                  <p className="mt-0.5 text-ink-secondary">{verifiedBanner}</p>
                </div>
              </div>
            )}

            {loading ? (
              <div className="py-12 text-center text-ink-muted text-sm">
                Loading your supporter status...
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
                <SparklesIcon className="h-8 w-8 text-accent-ink mx-auto" aria-hidden="true" />
                <h2 className="font-atlas text-lg font-bold text-ink">
                  Already donated? Sign in with Discord to claim your Supporter role
                </h2>
                <p className="text-sm text-ink-secondary max-w-lg mx-auto">
                  Sign in with your Discord account so we know who to grant the Supporter role to.
                  You&apos;ll then confirm ownership of the email address you donated with using a
                  quick 6-digit code.
                </p>
                <a
                  href={apiUrl(
                    `/api/auth/login?mode=member&return_to=${encodeURIComponent(
                      withGuildQuery('/donate', selectedGuildId)
                    )}`
                  )}
                  className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover px-5 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                >
                  Sign in with Discord
                </a>
              </div>
            ) : notEnabledForGuild ? (
              <div className="wlm-inset p-6 text-center space-y-2">
                <h2 className="font-atlas text-base font-bold text-ink">
                  Supporter Role Claiming Not Enabled for This Server
                </h2>
                <p className="text-sm text-ink-muted max-w-md mx-auto">
                  Givebutter Supporter role perks are available on the primary server and connected
                  Community Network servers. Use the server picker above if you belong to an
                  eligible server.
                </p>
              </div>
            ) : statusData ? (
              <div className="space-y-6">
                {/* Current Linked Status */}
                {statusData.links.length > 0 && (
                  <section className="space-y-3">
                    <h2 className="font-atlas text-base font-bold text-ink flex items-center gap-2">
                      <SparklesIcon className="h-5 w-5 text-ochre-ink" aria-hidden="true" />
                      Your Supporter Links
                    </h2>
                    <div className="space-y-2.5">
                      {statusData.links.map((link) => {
                        const badge = LINK_STATUS_BADGES[link.status] || LINK_STATUS_BADGES.expired;
                        return (
                          <div
                            key={link.id}
                            className="wlm-inset p-4 flex flex-wrap items-center justify-between gap-3"
                          >
                            <div className="space-y-1">
                              <div className="flex flex-wrap items-center gap-2">
                                <span className="font-mono text-sm text-ink">
                                  {link.masked_email}
                                </span>
                                <span
                                  className={`rounded-full border px-2.5 py-0.5 text-xs font-semibold ${badge.cls}`}
                                >
                                  {badge.label}
                                </span>
                              </div>
                              <p className="text-xs text-ink-muted">
                                Linked <TimeDisplay value={link.linked_at} />
                                {link.verified_at && (
                                  <>
                                    {' · '}Verified <TimeDisplay value={link.verified_at} />
                                  </>
                                )}
                              </p>
                              {link.revocation_reason && link.status === 'revoked' && (
                                <p className="text-xs text-clay-ink">{link.revocation_reason}</p>
                              )}
                            </div>
                            {link.status !== 'revoked' && (
                              <button
                                type="button"
                                onClick={() => setUnlinkTarget(link)}
                                className="wlm-pressable inline-flex items-center gap-1 rounded-lg bg-card hover:bg-clay-bg border border-line hover:border-clay-border px-3 py-1.5 text-xs font-semibold text-ink-secondary hover:text-clay-ink transition-colors"
                              >
                                <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
                  <div className="rounded-xl bg-ochre-bg border border-ochre-border p-5 text-sm text-ochre-ink">
                    Your Discord account is not currently in {guildName || 'this Discord server'}.
                    Join the server first, then return here to claim your Supporter role.
                  </div>
                ) : !statusData.self_service_claim_enabled ? (
                  <div className="wlm-inset p-5 text-sm text-ink-secondary">
                    Self-service Supporter claiming is currently paused. Please open{' '}
                    <code className="text-accent-ink">/ask-a-mod</code> in Discord and share the
                    email you donated with so an admin can verify your Supporter role.
                  </div>
                ) : !statusData.claim_ready ? (
                  <div className="rounded-xl bg-ochre-bg/60 border border-ochre-border p-5 text-sm text-ink-secondary space-y-2">
                    <p className="font-semibold text-ochre-ink">
                      Self-service email verification is almost ready
                    </p>
                    <p>
                      Automatic email verification isn&apos;t turned on yet. In the meantime, open{' '}
                      <code className="text-accent-ink">/ask-a-mod</code> in Discord and share your
                      Givebutter email so an admin can verify your Supporter role manually.
                    </p>
                  </div>
                ) : (
                  <section className="wlm-inset p-5 sm:p-6 space-y-5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <h2 className="font-atlas text-lg font-bold text-ink">
                        {activeLinks.some((l) => l.status === 'verified')
                          ? 'Link Another Donation Email'
                          : 'Claim Your Supporter Role'}
                      </h2>
                      <span className="text-xs text-ink-muted tabular-nums">
                        Step {step === 'email' ? '1 of 2' : '2 of 2'}
                      </span>
                    </div>

                    {step === 'email' ? (
                      <form onSubmit={handleRequestCode} className="space-y-4">
                        <div>
                          <label
                            htmlFor="donate-claim-email"
                            className="block text-sm font-medium text-ink mb-1.5"
                          >
                            Givebutter Donation Email
                          </label>
                          <div className="relative">
                            <EnvelopeIcon
                              className="h-5 w-5 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2"
                              aria-hidden="true"
                            />
                            <input
                              id="donate-claim-email"
                              type="email"
                              required
                              autoComplete="email"
                              value={email}
                              onChange={(e) => setEmail(e.target.value)}
                              placeholder="you@example.com"
                              className="w-full rounded-xl bg-card border border-line-strong focus:border-accent pl-10 pr-3.5 py-2.5 text-sm text-ink placeholder:text-ink-muted"
                            />
                          </div>
                          <p className="text-xs text-ink-muted mt-1.5">
                            Use the{' '}
                            <strong className="text-ink-secondary">exact email address</strong> you
                            entered when donating on Givebutter (it does not need to match your
                            Discord login email).
                          </p>
                        </div>
                        <button
                          type="submit"
                          disabled={submitting}
                          className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                        >
                          {submitting ? 'Sending Code...' : 'Send 6-Digit Verification Code'}
                        </button>
                      </form>
                    ) : (
                      <form onSubmit={handleVerifyCode} className="space-y-4">
                        {requestNotice && (
                          <div className="rounded-xl bg-accent-soft border border-accent-border p-3.5 text-xs text-accent-ink">
                            {requestNotice}
                          </div>
                        )}
                        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-ink-secondary">
                          <span>
                            Verifying email: <strong className="text-ink">{email}</strong>
                          </span>
                          <button
                            type="button"
                            onClick={() => {
                              setStep('email');
                              setCode('');
                            }}
                            className="text-accent-ink hover:underline font-medium"
                          >
                            Use a different email
                          </button>
                        </div>
                        <div>
                          <label
                            htmlFor="donate-claim-code"
                            className="block text-sm font-medium text-ink mb-1.5"
                          >
                            6-Digit Verification Code
                          </label>
                          <div className="relative">
                            <KeyIcon
                              className="h-5 w-5 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2"
                              aria-hidden="true"
                            />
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
                              className="w-full rounded-xl bg-card border border-line-strong focus:border-accent pl-10 pr-3.5 py-2.5 text-base font-mono tracking-widest text-ink placeholder:text-ink-muted"
                            />
                          </div>
                          <p className="text-xs text-ink-muted mt-1.5">
                            Codes expire after {statusData.code_ttl_minutes} minutes. Switching
                            between laptop and phone works fine as long as you&apos;re signed into
                            Discord here.
                          </p>
                        </div>
                        <div className="flex flex-wrap items-center gap-3">
                          <button
                            type="submit"
                            disabled={submitting}
                            className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-sage-fill hover:opacity-90 disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-on-accent transition-opacity"
                          >
                            {submitting ? 'Verifying...' : 'Verify & Activate Supporter Role'}
                          </button>
                          <button
                            type="button"
                            disabled={submitting}
                            onClick={handleRequestCode}
                            className="wlm-pressable rounded-xl bg-card hover:bg-hover border border-line disabled:opacity-60 px-4 py-2.5 text-xs font-semibold text-ink transition-colors"
                          >
                            Resend Code
                          </button>
                        </div>
                      </form>
                    )}

                    <div className="pt-4 border-t border-line flex items-start gap-2.5 text-xs text-ink-muted">
                      <LockClosedIcon
                        className="h-4 w-4 shrink-0 mt-0.5 text-ink-muted"
                        aria-hidden="true"
                      />
                      <p>
                        Didn&apos;t receive an email after a few minutes? Check your spam folder,
                        double-check you entered the same email used on Givebutter, or open{' '}
                        <code className="text-accent-ink">/ask-a-mod</code> in Discord for manual
                        verification.
                      </p>
                    </div>
                  </section>
                )}
              </div>
            ) : null}
          </div>
        </div>
      </MemberAtlasShell>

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
    </>
  );
}
