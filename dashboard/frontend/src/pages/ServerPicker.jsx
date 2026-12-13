import React, { useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowTopRightOnSquareIcon,
  BeakerIcon,
  CheckCircleIcon,
  Cog6ToothIcon,
  ExclamationTriangleIcon,
  GlobeAltIcon,
  PlusCircleIcon,
  SparklesIcon,
} from '@heroicons/react/24/outline';
import { useGuilds } from '../context/GuildContext';
import { useToast } from '../context/ToastContext';
import { SANDBOX_GUILD_ID } from '../sandbox/constants';
import { formatNumber, safeHttpsUrl } from '../utils/format';
import { LedgerSkeleton } from '../components/Skeleton';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';

function GuildIcon({ guild }) {
  if (guild.icon_url) {
    return (
      <img
        src={guild.icon_url}
        alt=""
        className="h-11 w-11 rounded-xl object-cover border border-line shrink-0"
      />
    );
  }
  const initials = (guild.name || 'S')
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((w) => w[0]?.toUpperCase() || '')
    .join('');
  return (
    <div aria-hidden="true" className="h-11 w-11 rounded-xl bg-accent-soft border border-accent-border text-accent-ink font-bold text-sm flex items-center justify-center shrink-0">
      {initials || 'S'}
    </div>
  );
}

function roleSummary(caps) {
  if (!caps) return [];
  const roles = [];
  if (caps.is_admin) roles.push('Admin');
  if (caps.is_moderator && !caps.is_admin) roles.push('Moderator');
  if (caps.is_welcome_wagon && !caps.is_admin) roles.push('Welcome Team');
  return roles;
}

const RECOMMENDED_INVITE_PERMISSIONS = '1633094593750';
const FOCUS_REFRESH_DEBOUNCE_MS = 600;
const FOCUS_REFRESH_MIN_GAP_MS = 3000;

export default function ServerPicker() {
  const toast = useToast();
  const [search, setSearch] = useState('');
  const lastAutoRefreshRef = useRef(0);
  const autoRefreshTimerRef = useRef(null);

  useEffect(() => {
    document.title = 'Your Discord Servers · Staff Console';
  }, []);
  const {
    connectedGuilds,
    invitableGuilds,
    botClientId,
    allowlistEnabled,
    isBotOwner,
    loading,
    loadedOnce,
    error,
    refreshGuilds,
  } = useGuilds();

  // Automatically refresh the server list when returning to this tab after
  // inviting the bot in Discord OAuth (debounced to avoid rapid double calls).
  useEffect(() => {
    const scheduleRefresh = () => {
      if (loading || document.visibilityState === 'hidden') return;
      const now = Date.now();
      if (now - lastAutoRefreshRef.current < FOCUS_REFRESH_MIN_GAP_MS) return;
      if (autoRefreshTimerRef.current) {
        window.clearTimeout(autoRefreshTimerRef.current);
      }
      autoRefreshTimerRef.current = window.setTimeout(() => {
        autoRefreshTimerRef.current = null;
        lastAutoRefreshRef.current = Date.now();
        refreshGuilds();
      }, FOCUS_REFRESH_DEBOUNCE_MS);
    };

    const handleVisibility = () => {
      if (document.visibilityState === 'visible') {
        scheduleRefresh();
      }
    };

    window.addEventListener('focus', scheduleRefresh);
    document.addEventListener('visibilitychange', handleVisibility);
    return () => {
      window.removeEventListener('focus', scheduleRefresh);
      document.removeEventListener('visibilitychange', handleVisibility);
      if (autoRefreshTimerRef.current) {
        window.clearTimeout(autoRefreshTimerRef.current);
        autoRefreshTimerRef.current = null;
      }
    };
  }, [loading, refreshGuilds]);

  const handleRefresh = async () => {
    window.clearTimeout(autoRefreshTimerRef.current);
    autoRefreshTimerRef.current = null;
    lastAutoRefreshRef.current = Date.now();
    const res = await refreshGuilds();
    if (res) {
      toast.success('Refreshed your Discord server list.');
    } else {
      toast.error('Could not refresh server list right now.');
    }
  };

  const genericInviteUrl = useMemo(() => {
    // An unrestricted invite lets staff choose servers the bot cannot serve.
    // In restricted mode, use only server-specific links returned by the API.
    if (allowlistEnabled || !botClientId) return null;
    const sampleInvite = invitableGuilds.find((g) => safeHttpsUrl(g.invite_url))?.invite_url;
    let perms = RECOMMENDED_INVITE_PERMISSIONS;
    if (sampleInvite) {
      try {
        const parsed = new URL(sampleInvite);
        const serverPerms = parsed.searchParams.get('permissions');
        if (serverPerms && /^\d+$/.test(serverPerms)) {
          perms = serverPerms;
        }
      } catch {
        // Keep default recommended permissions
      }
    }
    return `https://discord.com/oauth2/authorize?client_id=${encodeURIComponent(
      botClientId
    )}&permissions=${perms}&scope=bot%20applications.commands`;
  }, [allowlistEnabled, botClientId, invitableGuilds]);

  // GuildProvider marks failed loads as complete and clears the error at
  // retry. Keep empty-state messaging hidden until that retry resolves.
  const initialLoad = !error && !connectedGuilds.length && !invitableGuilds.length &&
    (loading || loadedOnce === false);
  const needle = search.trim().toLowerCase();
  const matches = (g) => !needle || g.name?.toLowerCase().includes(needle) || g.guild_id.includes(needle);
  const connected = connectedGuilds.filter(matches);
  const invitable = invitableGuilds.filter(matches);
  const canSearch = Boolean(search) || connectedGuilds.length + invitableGuilds.length > 6;
  const showConnected = connectedGuilds.length > 0 || (!initialLoad && !error);
  const showInvites = invitableGuilds.length > 0 || (!initialLoad && !error);

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'connected',
        label: 'Connected',
        value: formatNumber(connectedGuilds.length),
        tone: connectedGuilds.length > 0 ? 'success' : 'neutral',
      },
      {
        id: 'invitable',
        label: 'Available to invite',
        value: formatNumber(invitableGuilds.length),
        tone: invitableGuilds.length > 0 ? 'accent' : 'neutral',
      },
    ],
    [connectedGuilds.length, invitableGuilds.length]
  );

  return (
    <PageGuideLayout
      pageKey="servers"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Your Discord Servers"
          metrics={initialLoad || error ? [] : ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {isBotOwner && (
                <Link
                  to="/owner/networks"
                  className="wlm-pressable min-h-11 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-sm font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border"
                >
                  <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Community Networks
                </Link>
              )}
              <button
                type="button"
                disabled={loading}
                onClick={handleRefresh}
                className="wlm-pressable min-h-11 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-sm font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                {loading ? 'Refreshing...' : 'Refresh List'}
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <div className="space-y-5 [overflow-wrap:anywhere]">
        <header className="space-y-2">
          <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold text-ink tracking-tight">
            Your Discord Servers
          </h1>
          <p className="text-base text-ink-secondary max-w-2xl">
            Open the staff console for a server you help manage, or add the bot to a server below.
          </p>
          {allowlistEnabled && (
            <p className="text-sm text-ochre-ink">
              Only approved servers can use this bot. Contact the bot owner if your server is missing.
            </p>
          )}
        </header>

        {error && (
          <div
            role="alert"
            className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
          >
            <div className="flex items-start gap-2.5">
              <ExclamationTriangleIcon className="h-5 w-5 shrink-0" aria-hidden="true" />
              <p>
                Could not refresh your server list. {error}
                {(connectedGuilds.length > 0 || invitableGuilds.length > 0) && ' Showing the last available list.'}
              </p>
            </div>
            <button
              type="button"
              disabled={loading}
              onClick={handleRefresh}
              className="wlm-pressable min-h-11 px-3.5 rounded-lg text-sm font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
            >
              {loading ? 'Retrying...' : 'Retry'}
            </button>
          </div>
        )}

        {initialLoad && connectedGuilds.length === 0 && (
          <LedgerSkeleton rows={2} label="Loading your Discord servers" />
        )}

        {canSearch && (
          <div className="space-y-1.5">
            <label htmlFor="staff-server-search" className="block text-sm font-semibold text-ink">Find a server by name or ID</label>
            <div className="flex items-center gap-2">
              <input
                id="staff-server-search"
                type="search"
                value={search}
                onChange={(event) => setSearch(event.target.value)}
                className="min-h-11 min-w-0 w-full max-w-lg rounded-lg border border-line-strong bg-card px-3 text-base text-ink"
              />
              {search && (
                <button
                  type="button"
                  className="wlm-pressable min-h-11 px-2 text-sm text-accent-ink font-semibold"
                  onClick={() => {
                    setSearch('');
                    document.getElementById('staff-server-search')?.focus();
                  }}
                >
                  Clear
                </button>
              )}
            </div>
            <p role="status" className="text-sm text-ink-muted">
              {connected.length + invitable.length === 0
                ? 'No matching servers. Check the name or server ID.'
                : <>Showing {formatNumber(connected.length)} connected and {formatNumber(invitable.length)} available to invite.</>}
            </p>
          </div>
        )}

        {showConnected && (!needle || connected.length > 0) && (
          <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line" aria-labelledby="connected-servers-title">
            <div className="px-5 py-3.5 bg-inset/35">
              <h2 id="connected-servers-title" className="font-display text-base font-bold text-ink">
                Connected Servers <span className="font-mono text-ink-muted">({connected.length})</span>
              </h2>
            </div>
            {connected.length === 0 ? (
              <div className="bg-card p-5 space-y-2">
                <h3 className="font-display text-base font-bold text-ink">No connected servers yet</h3>
                <p className="text-sm text-ink-secondary max-w-2xl">
                  {invitable.length || genericInviteUrl
                    ? 'Add the bot below, then return here. Your server list will refresh automatically.'
                    : 'Check that you signed in with the Discord account that has staff access.'}
                </p>
              </div>
            ) : (
              <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,19rem),1fr))] bg-line gap-px">
                {connected.map((g) => {
                  const roles = roleSummary(g.capabilities);
                  return (
                    <div
                      key={g.guild_id}
                      className="bg-card p-5 min-w-0 flex flex-col justify-between gap-4 hover:bg-hover/40 transition-colors"
                    >
                      <div className="space-y-3">
                        <div className="flex items-start gap-3">
                          <GuildIcon guild={g} />
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5 flex-wrap">
                              <h3 className="font-display text-base font-bold text-ink [overflow-wrap:anywhere]">
                                {g.name}
                              </h3>
                              {g.is_primary && (
                                <span className="px-1.5 py-0.5 rounded font-mono text-xs font-bold bg-accent-soft text-accent-ink border border-accent-border uppercase">
                                  Primary
                                </span>
                              )}
                            </div>
                            <p className="text-xs font-mono text-ink-muted mt-0.5">{g.guild_id}</p>
                          </div>
                        </div>

                        <div className="flex flex-wrap gap-1.5">
                          {g.setup_completed ? (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-semibold bg-sage-bg text-sage-ink border border-sage-border">
                              <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Ready
                            </span>
                          ) : (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                              <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Needs Setup
                            </span>
                          )}

                          {g.rehearsal_mode && (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                              <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Rehearsal
                            </span>
                          )}

                          {g.network_name ? (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-semibold bg-accent-soft text-accent-ink border border-accent-border">
                              <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              {g.network_name}
                            </span>
                          ) : (
                            <span className="inline-flex items-center px-2 py-0.5 rounded-md text-xs font-medium bg-inset text-ink-muted border border-line">
                              Standalone
                            </span>
                          )}

                          {roles.map((r) => (
                            <span
                              key={r}
                              className="px-2 py-0.5 rounded-md text-xs font-medium bg-inset text-ink-secondary border border-line"
                            >
                              {r}
                            </span>
                          ))}
                        </div>

                        {g.network_name && (
                          <div className="font-mono text-xs text-ink-muted flex flex-wrap gap-x-3 gap-y-1">
                            {g.share_tomato_economy && <span>Shared Tomato</span>}
                            {g.share_privacy_preferences && <span>Shared Privacy</span>}
                            {g.share_givebutter_supporters && <span>Shared Supporters</span>}
                          </div>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-2 pt-3 border-t border-line">
                        {!g.setup_completed && g.capabilities?.is_admin ? (
                          <>
                            <Link
                              to={`/g/${g.guild_id}/configuration`}
                              className="wlm-pressable min-h-11 flex-1 inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                              title="Configure server roles, channels, and features"
                            >
                              <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                              Start Setup<span className="sr-only"> for {g.name} ({g.guild_id})</span>
                            </Link>
                            <Link
                              to={`/g/${g.guild_id}?preview=1`}
                              className="wlm-pressable min-h-11 inline-flex items-center justify-center px-3 py-2 rounded-lg text-sm font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                            >
                              Preview Dashboard<span className="sr-only"> for {g.name} ({g.guild_id})</span>
                            </Link>
                          </>
                        ) : (
                          <>
                            <Link
                              to={`/g/${g.guild_id}`}
                              className="wlm-pressable min-h-11 flex-1 inline-flex items-center justify-center text-center px-3 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                            >
                              Open Dashboard<span className="sr-only"> for {g.name} ({g.guild_id})</span>
                            </Link>
                            {g.capabilities?.is_admin && (
                              <Link
                                to={`/g/${g.guild_id}/configuration`}
                                className="wlm-pressable min-h-11 inline-flex items-center gap-1 px-3 py-2 rounded-lg text-sm font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                                title="Configure server roles, channels, and features"
                              >
                                <Cog6ToothIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Settings<span className="sr-only"> for {g.name} ({g.guild_id})</span>
                              </Link>
                            )}
                          </>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}

        {showInvites && (!needle || invitable.length > 0) && (
          <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line" aria-labelledby="invite-servers-title">
            <div className="px-5 py-3.5 bg-inset/35 flex flex-wrap items-center justify-between gap-2">
              <div>
                <h2 id="invite-servers-title" className="font-display text-base font-bold text-ink">
                  Add the Bot <span className="font-mono text-ink-muted">({invitable.length})</span>
                </h2>
                <p className="text-sm text-ink-secondary mt-1 max-w-2xl">
                  You need Manage Server or Administrator permission. After inviting the bot, return here to refresh the list automatically.
                </p>
              </div>
              {genericInviteUrl && (
                <a
                  href={genericInviteUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex min-h-11 items-center gap-1.5 text-sm font-semibold text-accent-ink hover:underline"
                >
                  Open Discord Invite Link
                  <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                </a>
              )}
            </div>

            {invitable.length === 0 ? (
              <div className="bg-card p-5 text-sm text-ink-muted leading-relaxed">
                No more servers are available to add. If your permissions changed, sign out and sign back in.
              </div>
            ) : (
              <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,19rem),1fr))] bg-line gap-px">
                {invitable.map((g) => {
                  const safeInvite = safeHttpsUrl(g.invite_url);
                  return (
                    <div
                      key={g.guild_id}
                      className="bg-card p-4 flex flex-wrap items-center justify-between gap-3 hover:bg-hover/40 transition-colors"
                    >
                      <div className="flex items-center gap-3 min-w-0">
                        <GuildIcon guild={g} />
                        <div className="min-w-0">
                          <p className="text-sm font-semibold text-ink [overflow-wrap:anywhere]">{g.name}</p>
                          <p className="font-mono text-xs text-ink-muted">{g.guild_id}</p>
                        </div>
                      </div>
                      {safeInvite ? (
                        <a
                          href={safeInvite}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="wlm-pressable min-h-11 shrink-0 inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-sm font-semibold bg-sage-fill hover:opacity-90 text-on-accent"
                        >
                          <PlusCircleIcon className="h-4 w-4" aria-hidden="true" />
                          Add Bot<span className="sr-only"> for {g.name} ({g.guild_id})</span>
                        </a>
                      ) : (
                        <span className="text-sm text-ink-muted">Invites are unavailable. Ask the bot owner for help.</span>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}

        {/* Interactive 2,500-Member Sandbox Entry Card */}
        <section
          aria-label="Try a 2,500-Member Sandbox Server"
          className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
        >
          <div className="bg-card p-5 sm:p-6 flex flex-col lg:flex-row lg:items-center lg:justify-between gap-4">
            <div className="flex items-start gap-3.5 min-w-0">
              <span className="h-11 w-11 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink flex items-center justify-center shrink-0">
                <BeakerIcon className="h-5 w-5" aria-hidden="true" />
              </span>
              <div className="min-w-0 space-y-1">
                <h2 className="font-display text-base font-bold text-ink">
                  Practice in the 2,500-Member Sandbox
                </h2>
                <p className="text-sm text-ink-secondary leading-relaxed max-w-2xl">
                  Try setup and rehearsal on Northwind Makers, a sample server in this browser. Changes stay in the sandbox.
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              <Link
                to={`/g/${SANDBOX_GUILD_ID}/configuration`}
                className="wlm-pressable min-h-11 inline-flex items-center justify-center gap-1.5 px-4 py-2.5 rounded-lg text-sm font-semibold bg-canvas hover:bg-hover border border-line-strong text-accent-ink"
              >
                <span>Launch Sandbox</span>
                <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
              </Link>
            </div>
          </div>
        </section>

      </div>
    </PageGuideLayout>
  );
}
