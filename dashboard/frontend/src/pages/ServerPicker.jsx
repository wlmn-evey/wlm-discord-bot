import React, { useEffect } from 'react';
import { Link } from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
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
import { safeHttpsUrl } from '../utils/format';
import MolecularField from '../components/MolecularField';
import SpotlightSurface from '../components/SpotlightSurface';

const EASE_EXPO = [0.16, 1, 0.3, 1];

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
  if (caps.is_welcome_wagon && !caps.is_admin) roles.push('Welcome Wagon');
  return roles;
}

export default function ServerPicker() {
  const toast = useToast();

  useEffect(() => {
    document.title = 'Select Server — WLMNOP';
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

  const handleRefresh = async () => {
    const res = await refreshGuilds();
    if (res) {
      toast.success('Refreshed your Discord server list.');
    } else {
      toast.error('Could not refresh server list right now.');
    }
  };

  const genericInviteUrl = botClientId
    ? `https://discord.com/oauth2/authorize?client_id=${encodeURIComponent(
        botClientId
      )}&permissions=1513962695894&scope=bot%20applications.commands`
    : null;

  return (
    <div
      className="max-w-6xl mx-auto space-y-8"
      style={{ padding: 'var(--wlm-page-pad)' }}
    >
      {/* Luminous Hero Header */}
      <motion.section
        initial={{ opacity: 0, y: 10 }}
        animate={{ opacity: 1, y: 0 }}
        transition={{ duration: 0.36, ease: EASE_EXPO }}
        className="wlm-surface relative overflow-hidden px-6 py-6 sm:px-7 sm:py-7"
      >
        <MolecularField density={16} />
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 bg-gradient-to-r from-card/85 via-card/50 to-transparent"
        />
        <div className="relative z-10 flex flex-wrap items-start justify-between gap-4">
          <div>
            <div className="inline-flex items-center gap-1.5 rounded-full bg-accent-soft border border-accent-border px-2.5 py-0.5 text-[11px] font-semibold uppercase tracking-wider text-accent-ink">
              <ServerStackIcon className="h-3.5 w-3.5" aria-hidden="true" />
              Server Directory
            </div>
            <h1 className="font-display text-2xl sm:text-3xl font-extrabold text-ink mt-2 tracking-tight">
              Your Discord Servers
            </h1>
            <p className="text-sm text-ink-muted mt-1 max-w-[65ch] leading-relaxed">
              Pick a connected server to open its console, or invite the bot to another Discord server
              where you hold Manage Server or Administrator permission.
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {isBotOwner && (
              <Link
                to="/owner/networks"
                className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-sm font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border"
              >
                <GlobeAltIcon className="h-4 w-4" aria-hidden="true" />
                Community Networks
              </Link>
            )}
            <button
              type="button"
              disabled={loading}
              onClick={handleRefresh}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-sm font-medium bg-card/90 hover:bg-hover text-ink-secondary hover:text-ink border border-line shadow-2xs disabled:opacity-50"
            >
              <ArrowPathIcon
                className={`h-4 w-4 ${loading ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
              {loading ? 'Refreshing...' : 'Refresh List'}
            </button>
          </div>
        </div>
      </motion.section>

      {error && (
        <div
          role="alert"
          className="rounded-2xl bg-clay-bg border border-clay-border px-4 py-3 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
        >
          <div className="flex items-start gap-2.5">
            <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
            <span>Could not load your Discord server list: {error}</span>
          </div>
          <button
            type="button"
            disabled={loading}
            onClick={handleRefresh}
            className="wlm-pressable px-3.5 py-1.5 rounded-xl text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            {loading ? 'Retrying...' : 'Retry'}
          </button>
        </div>
      )}

      {allowlistEnabled && (
        <div className="rounded-2xl bg-ochre-bg border border-ochre-border px-4 py-3 text-xs text-ochre-ink flex items-start gap-2.5">
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <p className="leading-relaxed">
            Server allowlist mode (<code>ALLOWED_GUILD_IDS</code>) is active on this deployment.
            Only pre-approved servers accept bot commands and dashboard access.
          </p>
        </div>
      )}

      {/* Connected Servers */}
      <section className="space-y-4">
        <h3 className="font-display text-base font-bold text-ink">
          Connected Servers <span className="text-ink-muted font-normal">({connectedGuilds.length})</span>
        </h3>

        {connectedGuilds.length === 0 ? (
          <div className="wlm-surface p-8 text-center space-y-3">
            <ServerStackIcon className="h-10 w-10 text-ink-muted mx-auto" aria-hidden="true" />
            <h4 className="font-display text-base font-bold text-ink">No connected servers yet</h4>
            <p className="text-sm text-ink-muted max-w-md mx-auto leading-relaxed">
              Invite the bot to one of your servers below, then select{' '}
              <span className="text-ink font-medium">Refresh List</span> to open its Setup Wizard.
            </p>
            {genericInviteUrl && (
              <div className="pt-2">
                <a
                  href={genericInviteUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2.5 rounded-xl text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                >
                  <PlusCircleIcon className="h-4 w-4" aria-hidden="true" />
                  Add Bot to a Discord Server
                  <ArrowTopRightOnSquareIcon className="h-4 w-4" aria-hidden="true" />
                </a>
              </div>
            )}
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4">
            {connectedGuilds.map((g, idx) => {
              const roles = roleSummary(g.capabilities);
              return (
                <motion.div
                  key={g.guild_id}
                  initial={{ opacity: 0, y: 12 }}
                  animate={{ opacity: 1, y: 0 }}
                  transition={{ duration: 0.34, delay: Math.min(idx * 0.05, 0.3), ease: EASE_EXPO }}
                  className="h-full"
                >
                  <SpotlightSurface className="wlm-surface wlm-card-interactive p-5 h-full flex flex-col justify-between gap-4">
                    <div className="relative z-10 space-y-3">
                      <div className="flex items-start gap-3">
                        <GuildIcon guild={g} />
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5 flex-wrap">
                            <h4 className="font-display text-base font-bold text-ink truncate">
                              {g.name}
                            </h4>
                            {g.is_primary && (
                              <span className="px-1.5 py-0.5 rounded-md text-[10px] font-semibold bg-accent-soft text-accent-ink border border-accent-border">
                                Primary
                              </span>
                            )}
                          </div>
                          <p className="text-[11px] font-mono text-ink-muted mt-0.5">{g.guild_id}</p>
                        </div>
                      </div>

                      <div className="flex flex-wrap gap-1.5">
                        {g.setup_completed ? (
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-sage-bg text-sage-ink border border-sage-border">
                            <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Ready
                          </span>
                        ) : (
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-ochre-bg text-ochre-ink border border-ochre-border">
                            <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Needs Setup
                          </span>
                        )}

                        {g.network_name ? (
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-accent-soft text-accent-ink border border-accent-border">
                            <GlobeAltIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            {g.network_name}
                          </span>
                        ) : (
                          <span className="inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-medium bg-inset text-ink-muted border border-line">
                            Standalone
                          </span>
                        )}

                        {roles.map((r) => (
                          <span
                            key={r}
                            className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-inset text-ink-secondary border border-line"
                          >
                            {r}
                          </span>
                        ))}
                      </div>

                      {g.network_name && (
                        <div className="text-[11px] text-ink-muted flex flex-wrap gap-x-3 gap-y-1">
                          {g.share_tomato_economy && <span>Shared Tomato</span>}
                          {g.share_privacy_preferences && <span>Shared Privacy</span>}
                          {g.share_givebutter_supporters && <span>Shared Supporters</span>}
                        </div>
                      )}
                    </div>

                    <div className="relative z-10 flex items-center gap-2 pt-3 border-t border-line">
                      <Link
                        to={`/g/${g.guild_id}`}
                        className="wlm-pressable flex-1 text-center px-3 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                      >
                        Open Dashboard
                      </Link>
                      {g.capabilities?.is_admin && (
                        <Link
                          to={`/g/${g.guild_id}/configuration`}
                          className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-xl text-xs font-medium bg-inset hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                          title="Configure server roles, channels, and features"
                        >
                          <Cog6ToothIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          {g.setup_completed ? 'Settings' : 'Setup'}
                        </Link>
                      )}
                    </div>
                  </SpotlightSurface>
                </motion.div>
              );
            })}
          </div>
        )}
      </section>

      {/* Add Bot to Another Server */}
      <section className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="font-display text-base font-bold text-ink">
              Add Bot to Another Server{' '}
              <span className="text-ink-muted font-normal">({invitableGuilds.length})</span>
            </h3>
            <p className="text-xs text-ink-muted mt-0.5 leading-relaxed">
              Discord servers where you hold Manage Server or Administrator permission and the bot
              has not joined yet. After inviting, select{' '}
              <span className="text-ink font-medium">Refresh List</span> above.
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
          <div className="wlm-inset p-5 text-xs text-ink-muted leading-relaxed">
            No additional manageable Discord servers were returned from your last sign-in. If you
            recently created or gained Admin access to a server, sign out and back in or use the
            Discord invite link above.
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4">
            {invitableGuilds.map((g) => {
              const safeInvite = safeHttpsUrl(g.invite_url);
              return (
                <div
                  key={g.guild_id}
                  className="wlm-surface p-4 flex items-center justify-between gap-3"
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
                      className="wlm-pressable shrink-0 inline-flex items-center gap-1 px-3 py-1.5 rounded-xl text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent"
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
  );
}
