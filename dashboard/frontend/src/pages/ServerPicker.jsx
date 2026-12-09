import React, { useEffect, useMemo, useRef } from 'react';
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
  ServerStackIcon,
  SparklesIcon,
} from '@heroicons/react/24/outline';
import { useGuilds } from '../context/GuildContext';
import { useToast } from '../context/ToastContext';
import { SANDBOX_GUILD_ID } from '../sandbox/constants';
import { formatNumber, safeHttpsUrl } from '../utils/format';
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
    <div className="h-11 w-11 rounded-xl bg-accent-soft border border-accent-border text-accent-ink font-bold text-sm flex items-center justify-center shrink-0">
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
    error,
    refreshGuilds,
  } = useGuilds();

  // Automatically refresh the server list when returning to this tab after
  // inviting the bot in Discord OAuth (debounced to avoid rapid double calls).
  useEffect(() => {
    const scheduleRefresh = () => {
      if (document.visibilityState === 'hidden') return;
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
  }, [refreshGuilds]);

  const handleRefresh = async () => {
    lastAutoRefreshRef.current = Date.now();
    const res = await refreshGuilds();
    if (res) {
      toast.success('Refreshed your Discord server list.');
    } else {
      toast.error('Could not refresh server list right now.');
    }
  };

  const genericInviteUrl = useMemo(() => {
    if (!botClientId) return null;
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
  }, [botClientId, invitableGuilds]);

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
        label: 'Invitable',
        value: formatNumber(invitableGuilds.length),
        tone: invitableGuilds.length > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'access',
        label: 'Access',
        value: allowlistEnabled ? 'Allowlist' : 'Open',
        tone: allowlistEnabled ? 'warning' : 'neutral',
      },
    ],
    [connectedGuilds.length, invitableGuilds.length, allowlistEnabled]
  );

  return (
    <PageGuideLayout
      pageKey="servers"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Your Discord Servers"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {isBotOwner && (
                <Link
                  to="/owner/networks"
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border"
                >
                  <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Community Networks
                </Link>
              )}
              <button
                type="button"
                disabled={loading}
                onClick={handleRefresh}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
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
      <div className="space-y-6">
        {/* Asymmetric Synthesis Dispatch Header */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section
            aria-label="Discord server directory summary"
            className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card"
          >
            <div className="xl:col-span-6 p-5 sm:p-6 space-y-1.5">
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold text-ink tracking-tight">
                Your Discord Servers
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed max-w-2xl">
                Pick a connected server to open its console, or invite the bot to another Discord
                server where you hold Manage Server or Administrator permission.
              </p>
            </div>

            <div className="xl:col-span-6 grid grid-cols-2 sm:grid-cols-3 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Connected
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(connectedGuilds.length)}
                </span>
                <span className="text-xs font-medium text-sage-ink">Ready to manage</span>
              </div>
              <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Invitable
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(invitableGuilds.length)}
                </span>
                <span className="text-xs font-medium text-ink-muted">Bot not added yet</span>
              </div>
              <div className="col-span-2 sm:col-span-1 px-4 py-4 flex flex-col justify-between gap-1.5">
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Access Mode
                </span>
                <span className="font-mono text-base font-bold text-accent-ink">
                  {allowlistEnabled ? 'Allowlist' : 'Open OAuth'}
                </span>
                <span className="text-xs font-medium text-ink-muted">
                  {allowlistEnabled ? 'Pre-approved servers' : 'Any manageable server'}
                </span>
              </div>
            </div>
          </section>
        </div>

      {error && (
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
        >
          <div className="flex items-start gap-2.5">
            <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
            <span>Could not load your Discord server list: {error}</span>
          </div>
          <button
            type="button"
            disabled={loading}
            onClick={handleRefresh}
            className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            {loading ? 'Retrying...' : 'Retry'}
          </button>
        </div>
      )}

      {allowlistEnabled && (
        <div className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-xs text-ochre-ink flex items-start gap-2.5">
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <p className="leading-relaxed">
            Server allowlist mode (<code className="font-mono">ALLOWED_GUILD_IDS</code>) is active on this deployment.
            Only pre-approved servers accept bot commands and dashboard access.
          </p>
        </div>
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
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="font-display text-base font-bold text-ink">
                  Try a 2,500-Member Sandbox Server
                </h2>
                <span className="inline-flex items-center px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                  Rehearsal Sandbox
                </span>
              </div>
              <p className="font-mono text-xs text-ink-muted">
                Northwind Makers · 2,500 members · Zero Discord risk
              </p>
              <p className="text-sm text-ink-secondary leading-relaxed max-w-2xl">
                Walk through Smart Discovery, Stage 0 Preflight, Staged Setup Plans, and the
                2,500-member Sweep Simulator in your browser before connecting or changing any live
                Discord server.
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            <Link
              to={`/g/${SANDBOX_GUILD_ID}/configuration`}
              className="wlm-pressable inline-flex items-center justify-center gap-1.5 px-4 py-2.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
            >
              <span>Launch 2,500-Member Sandbox</span>
              <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
            </Link>
          </div>
        </div>
      </section>

      {/* Connected Servers Ledger */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="px-5 py-3.5 bg-inset/35 flex items-center justify-between gap-2">
          <h2 className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink">
            Connected Servers{' '}
            <span className="font-mono text-ink-muted font-semibold">
              ({connectedGuilds.length})
            </span>
          </h2>
        </div>

        {connectedGuilds.length === 0 ? (
          <div className="bg-card p-8 text-center space-y-3">
            <ServerStackIcon className="h-10 w-10 text-ink-muted mx-auto" aria-hidden="true" />
            <h3 className="font-display text-base font-bold text-ink">No connected servers yet</h3>
            <p className="text-sm text-ink-muted max-w-md mx-auto leading-relaxed">
              Invite the bot to one of your servers below, then return to this tab to refresh
              automatically (or click <span className="text-ink font-medium">Refresh List</span>).
            </p>
            {genericInviteUrl && (
              <div className="pt-2">
                <a
                  href={genericInviteUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2.5 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                >
                  <PlusCircleIcon className="h-4 w-4" aria-hidden="true" />
                  Add Bot to a Discord Server
                  <ArrowTopRightOnSquareIcon className="h-4 w-4" aria-hidden="true" />
                </a>
              </div>
            )}
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 bg-line gap-[1px]">
            {connectedGuilds.map((g) => {
              const roles = roleSummary(g.capabilities);
              return (
                <div
                  key={g.guild_id}
                  className="bg-card p-5 flex flex-col justify-between gap-4 hover:bg-hover/40 transition-colors"
                >
                  <div className="space-y-3">
                    <div className="flex items-start gap-3">
                      <GuildIcon guild={g} />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <h3 className="font-display text-base font-bold text-ink truncate">
                            {g.name}
                          </h3>
                          {g.is_primary && (
                            <span className="px-1.5 py-0.5 rounded font-mono text-[11px] font-bold bg-accent-soft text-accent-ink border border-accent-border uppercase">
                              Primary
                            </span>
                          )}
                        </div>
                        <p className="text-[11px] font-mono text-ink-muted mt-0.5">{g.guild_id}</p>
                      </div>
                    </div>

                    <div className="flex flex-wrap gap-1.5">
                      {g.setup_completed ? (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
                          <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Ready
                        </span>
                      ) : (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                          <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Needs Setup
                        </span>
                      )}

                      {g.rehearsal_mode && (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                          <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Rehearsal
                        </span>
                      )}

                      {g.network_name ? (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-semibold bg-accent-soft text-accent-ink border border-accent-border">
                          <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          {g.network_name}
                        </span>
                      ) : (
                        <span className="inline-flex items-center px-2 py-0.5 rounded-md text-[11px] font-medium bg-inset text-ink-muted border border-line">
                          Standalone
                        </span>
                      )}

                      {roles.map((r) => (
                        <span
                          key={r}
                          className="px-2 py-0.5 rounded-md text-[11px] font-medium bg-inset text-ink-secondary border border-line"
                        >
                          {r}
                        </span>
                      ))}
                    </div>

                    {g.network_name && (
                      <div className="font-mono text-[11px] text-ink-muted flex flex-wrap gap-x-3 gap-y-1">
                        {g.share_tomato_economy && <span>Shared Tomato</span>}
                        {g.share_privacy_preferences && <span>Shared Privacy</span>}
                        {g.share_givebutter_supporters && <span>Shared Supporters</span>}
                      </div>
                    )}
                  </div>

                  <div className="flex items-center gap-2 pt-3 border-t border-line">
                    {!g.setup_completed && g.capabilities?.is_admin ? (
                      <>
                        <Link
                          to={`/g/${g.guild_id}/configuration`}
                          className="wlm-pressable flex-1 inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                          title="Configure server roles, channels, and features"
                        >
                          <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Start Setup
                        </Link>
                        <Link
                          to={`/g/${g.guild_id}?preview=1`}
                          className="wlm-pressable inline-flex items-center justify-center px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                        >
                          Preview Dashboard
                        </Link>
                      </>
                    ) : (
                      <>
                        <Link
                          to={`/g/${g.guild_id}`}
                          className="wlm-pressable flex-1 text-center px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                        >
                          Open Dashboard
                        </Link>
                        {g.capabilities?.is_admin && (
                          <Link
                            to={`/g/${g.guild_id}/configuration`}
                            className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                            title="Configure server roles, channels, and features"
                          >
                            <Cog6ToothIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Settings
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

      {/* Add Bot to Another Server */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="px-5 py-3.5 bg-inset/35 flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink">
              Add Bot to Another Server{' '}
              <span className="font-mono text-ink-muted font-semibold">
                ({invitableGuilds.length})
              </span>
            </h2>
            <p className="text-xs text-ink-muted mt-0.5 leading-relaxed">
              Discord servers where you hold Manage Server or Administrator permission and the bot
              has not joined yet. After inviting, return to this tab and the list refreshes
              automatically (or click <span className="text-ink font-medium">Refresh List</span>).
            </p>
          </div>
          {genericInviteUrl && (
            <a
              href={genericInviteUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1.5 text-xs font-semibold text-accent-ink hover:underline"
            >
              Open Discord Invite Link
              <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
            </a>
          )}
        </div>

        {invitableGuilds.length === 0 ? (
          <div className="bg-card p-6 text-xs text-ink-muted leading-relaxed">
            No additional manageable Discord servers were returned from your last sign-in. If you
            recently created or gained Admin access to a server, sign out and back in or use the
            Discord invite link above.
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 bg-line gap-[1px]">
            {invitableGuilds.map((g) => {
              const safeInvite = safeHttpsUrl(g.invite_url);
              return (
                <div
                  key={g.guild_id}
                  className="bg-card p-4 flex items-center justify-between gap-3 hover:bg-hover/40 transition-colors"
                >
                  <div className="flex items-center gap-3 min-w-0">
                    <GuildIcon guild={g} />
                    <div className="min-w-0">
                      <p className="text-sm font-semibold text-ink truncate">{g.name}</p>
                      <p className="text-[11px] text-ink-muted">Bot not installed yet</p>
                    </div>
                  </div>
                  {safeInvite ? (
                    <a
                      href={safeInvite}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="wlm-pressable shrink-0 inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent"
                    >
                      <PlusCircleIcon className="h-4 w-4" aria-hidden="true" />
                      Add Bot
                    </a>
                  ) : (
                    <span className="text-[11px] text-ink-muted shrink-0">Set Client ID</span>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </section>
      </div>
    </PageGuideLayout>
  );
}
