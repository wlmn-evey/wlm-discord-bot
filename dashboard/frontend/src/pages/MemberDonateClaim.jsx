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
import { apiFetch, apiUrl, isPortalGuildId, portalGuildId, withGuildQuery } from '../api';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';
import MemberAtlasShell from '../components/MemberAtlasShell';
import { checkMemberResponse, memberServerForRequest, validateMemberServer } from './memberPageScope';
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
  const selectedGuildId = portalGuildId(searchParams);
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
  const [verifiedBanner, setVerifiedBanner] = useState(null);
  const [submitting, setSubmitting] = useState(false);

  const codeInputRef = useRef(null);

  useEffect(() => {
    if (step === 'code' && !submitting) codeInputRef.current?.focus();
  }, [step, submitting]);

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
    requestSeqRef.current += 1;
    guildSwitchEpochRef.current += 1;
    abortRef.current?.abort();
    setLoading(false);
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
    setVerifiedBanner(null);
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

        try {
          const data = await apiFetch('/api/member/donations/status', {
            suppressUnauthorized: true,
            guildId: requestedServer,
            signal: controller.signal,
          });
          if (seq !== requestSeqRef.current) return;

          checkMemberResponse(data, requestedServer, me);
          if (!Array.isArray(data.links)) {
            throw new Error('Your list of donation links was missing. Try again to check your status.');
          }
          loadedGuildIdRef.current = requestedServer;
          inFlightGuildIdRef.current = null;
          if (!activeGuildRef.current) {
            activeGuildRef.current = requestedServer;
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
          } else {
            throw donErr;
          }
        }
      } catch (err) {
        if (err?.name === 'AbortError' || seq !== requestSeqRef.current) return;
        inFlightGuildIdRef.current = null;
        loadedGuildIdRef.current = null;
        if (err.status === 401) {
          resetSessionState();
        } else {
          setStatusData(null);
          setNotEnabledForGuild(false);
          setError(silent
            ? 'Your change was saved, but the latest supporter status could not load. Retry to check your links.'
            : err.message || 'Could not load your supporter status right now.');
        }
      } finally {
        if (!silent && seq === requestSeqRef.current) setLoading(false);
      }
    },
    [resetSessionState]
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
    setVerifiedBanner(null);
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
    if (submitInFlightRef.current || unlinkInFlightRef.current) return;
    const trimmed = email.trim();
    if (!trimmed || !trimmed.includes('@')) {
      toast.error('Please enter the email address you used on Givebutter.');
      return;
    }

    const targetGuildId = activeGuildRef.current;
    const startEpoch = guildSwitchEpochRef.current;
    submitInFlightRef.current = true;
    setSubmitting(true);
    setVerifiedBanner(null);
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
      toast.success('Verification code requested.');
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
    if (submitInFlightRef.current || unlinkInFlightRef.current) return;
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
        setVerifiedBanner({
          granted: Boolean(res.role_granted),
          message: res.message || 'Your donation has been linked to your Discord account.',
        });
        setRequestNotice('');
        setCode('');
        setEmail('');
        setStep('email');
        toast.success('Your donation is linked.');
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
    if (!unlinkTarget || submitInFlightRef.current || unlinkInFlightRef.current) return;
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
      setVerifiedBanner(null);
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

  const effectiveGuildId = selectedGuildId ?? member?.guild_id ?? null;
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
          enabled={Boolean(member) && (selectedGuildId === null || isPortalGuildId(selectedGuildId))}
          selectedGuildId={selectedGuildId}
          onSelectGuild={handleSelectGuild}
          onActiveGuildChange={setActiveGuild}
          filterGivebutter
          allowExternalSelection
        />

        <div className="wlm-ledger rounded-2xl overflow-hidden divide-y divide-line">
          <header className="wlm-band-apricot px-6 py-7 sm:px-8 sm:py-8 space-y-5">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div className="space-y-2 min-w-0 max-w-xl [overflow-wrap:anywhere]">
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
                <div className="flex flex-wrap items-center gap-3 min-w-0 max-w-full [overflow-wrap:anywhere]">
                  <span className="text-xs text-band-apricot-muted">
                    Signed in as{' '}
                    <strong className="text-band-apricot-ink">
                      {member.display_name || member.username}
                    </strong>
                  </span>
                  <button
                    type="button"
                    onClick={handleSignOut}
                    disabled={submitting || unlinking}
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
                  Claiming a role is optional. The bot stores a masked address and a code for
                  matching donations. A Supporter role can make your support visible to others
                  on participating servers.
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
              <div role="status" className="rounded-xl bg-sage-bg border border-sage-border p-4 flex items-start gap-3 text-sage-ink text-sm">
                <CheckCircleIcon
                  className="h-5 w-5 shrink-0 mt-0.5 text-sage-ink"
                  aria-hidden="true"
                />
                <div>
                  <p className="font-semibold text-sage-ink">
                    {verifiedBanner.granted ? 'Donation verified' : 'Donation linked. Discord role pending.'}
                  </p>
                  <p className="mt-0.5 text-ink-secondary">{verifiedBanner.message}</p>
                </div>
              </div>
            )}

            {loading ? (
              <div role="status" className="py-12 text-center text-ink-muted text-sm">
                Loading your supporter status...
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
                            <div className="space-y-1 min-w-0">
                              <div className="flex flex-wrap items-center gap-2">
                                <span className="font-mono text-sm text-ink [overflow-wrap:anywhere]">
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
                                disabled={submitting || unlinking}
                                aria-label={"Unlink " + link.masked_email}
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
                    Self-service claiming is paused. Use{' '}
                    <code className="text-accent-ink">/ask-a-mod open</code> to ask staff for help.
                    Keep your donation email and verification code out of public channels.
                  </div>
                ) : !statusData.claim_ready ? (
                  <div className="rounded-xl bg-ochre-bg/60 border border-ochre-border p-5 text-sm text-ink-secondary space-y-2">
                    <p className="font-semibold text-ochre-ink">
                      Email verification is currently unavailable
                    </p>
                    <p>
                      Use <code className="text-accent-ink">/ask-a-mod open</code> in Discord to ask
                      staff for help. Never share a verification code in a message.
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
                              disabled={submitting || unlinking}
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
                          disabled={submitting || unlinking}
                          className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-accent hover:bg-accent-hover disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-on-accent transition-colors"
                        >
                          {submitting ? 'Sending Code...' : 'Send 6-Digit Verification Code'}
                        </button>
                      </form>
                    ) : (
                      <form onSubmit={handleVerifyCode} className="space-y-4">
                        {requestNotice && (
                          <div role="status" className="rounded-xl bg-accent-soft border border-accent-border p-3.5 text-xs text-accent-ink">
                            {requestNotice}
                          </div>
                        )}
                        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-ink-secondary">
                          <span>
                            Verifying email: <strong className="text-ink [overflow-wrap:anywhere]">{email.trim()}</strong>
                          </span>
                          <button
                            type="button"
                            disabled={submitting || unlinking}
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
                              ref={codeInputRef}
                              disabled={submitting || unlinking}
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
                            Codes expire after {statusData.code_ttl_minutes} minutes. Enter the latest code here. Staff will never need this code.
                          </p>
                        </div>
                        <div className="flex flex-wrap items-center gap-3">
                          <button
                            type="submit"
                            disabled={submitting || unlinking}
                            className="wlm-pressable inline-flex items-center justify-center rounded-xl bg-sage-fill hover:opacity-90 disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-on-accent transition-opacity"
                          >
                            {submitting ? 'Verifying...' : 'Verify & Activate Supporter Role'}
                          </button>
                          <button
                            type="button"
                            disabled={submitting || unlinking}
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
                        <code className="text-accent-ink">/ask-a-mod open</code> in Discord for manual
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
            ? `This will remove your link to ${unlinkTarget.masked_email}. If this is your last verified link, the bot will also try to remove your Supporter role on every participating server.`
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
