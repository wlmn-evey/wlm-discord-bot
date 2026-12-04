import React, { useEffect } from 'react';
import { Link } from 'react-router-dom';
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

function GuildIcon({ guild }) {
  if (guild.icon_url) {
    return (
      <img
        src={guild.icon_url}
        alt=""
        className="h-12 w-12 rounded-xl object-cover border border-gray-700 shrink-0"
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
    <div className="h-12 w-12 rounded-xl bg-indigo-600/25 border border-indigo-500/40 text-indigo-200 font-bold text-base flex items-center justify-center shrink-0">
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
  const {
    connectedGuilds,
    invitableGuilds,
    botClientId,
    allowlistEnabled,
    isBotOwner,
    loading,
    loadedOnce,
    refreshGuilds,
  } = useGuilds();

  useEffect(() => {
    document.title = 'Your Discord Servers · WLM Staff Dashboard';
  }, []);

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
    <div className="p-6 max-w-6xl mx-auto space-y-8">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-indigo-300">
            <ServerStackIcon className="h-4 w-4" />
            Server Directory
          </div>
          <h2 className="text-2xl font-bold text-white mt-1">Your Discord Servers</h2>
          <p className="text-sm text-gray-400 mt-1 max-w-2xl">
            Pick a server to manage, or invite the bot to another Discord server where you have
            Manage Server or Administrator permissions.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2.5">
          {isBotOwner && (
            <Link
              to="/owner/networks"
              className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-semibold bg-amber-600/20 hover:bg-amber-600/30 text-amber-200 border border-amber-500/50 transition"
            >
              <GlobeAltIcon className="h-4 w-4" />
              Community Networks Console
            </Link>
          )}
          <button
            type="button"
            disabled={loading}
            onClick={handleRefresh}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-50 transition"
          >
            <ArrowPathIcon className={`h-4 w-4 ${loading ? 'animate-spin' : ''}`} />
            {loading ? 'Refreshing...' : 'Refresh Server List'}
          </button>
        </div>
      </div>

      {allowlistEnabled && (
        <div className="rounded-xl bg-amber-950/40 border border-amber-600/50 px-4 py-3 text-xs text-amber-200 flex items-start gap-2.5">
          <ExclamationTriangleIcon className="h-4 w-4 text-amber-400 shrink-0 mt-0.5" />
          <p>
            Server allowlist mode (<code className="text-amber-100">ALLOWED_GUILD_IDS</code>) is
            active on this deployment. Only pre-approved servers will accept bot commands and
            dashboard access.
          </p>
        </div>
      )}

      {/* Connected Servers */}
      <section className="space-y-4">
        <div className="flex items-center justify-between">
          <h3 className="text-lg font-semibold text-white">
            Connected Servers ({connectedGuilds.length})
          </h3>
        </div>

        {loading && !loadedOnce && connectedGuilds.length === 0 ? (
          <div className="rounded-2xl bg-gray-800 border border-gray-700 p-8 text-center text-sm text-gray-400">
            Loading your connected Discord servers...
          </div>
        ) : connectedGuilds.length === 0 ? (
          <div className="rounded-2xl bg-gray-800 border border-gray-700 p-8 text-center space-y-3">
            <ServerStackIcon className="h-10 w-10 text-gray-500 mx-auto" />
            <h4 className="text-base font-semibold text-white">No connected servers yet</h4>
            <p className="text-sm text-gray-400 max-w-md mx-auto">
              Invite the bot to one of your servers below, then click{' '}
              <span className="text-gray-200 font-medium">Refresh Server List</span> to open its
              Setup Wizard.
            </p>
            {genericInviteUrl && (
              <div className="pt-2">
                <a
                  href={genericInviteUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white transition"
                >
                  <PlusCircleIcon className="h-4 w-4" />
                  Add Bot to a Discord Server
                  <ArrowTopRightOnSquareIcon className="h-4 w-4" />
                </a>
              </div>
            )}
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4">
            {connectedGuilds.map((g) => {
              const roles = roleSummary(g.capabilities);
              return (
                <div
                  key={g.guild_id}
                  className="rounded-xl bg-gray-800 border border-gray-700 hover:border-indigo-500/60 p-5 flex flex-col justify-between gap-4 shadow-md transition"
                >
                  <div className="space-y-3">
                    <div className="flex items-start gap-3">
                      <GuildIcon guild={g} />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <h4 className="text-base font-bold text-white truncate">{g.name}</h4>
                          {g.is_primary && (
                            <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-indigo-600/30 text-indigo-200 border border-indigo-500/40">
                              Primary
                            </span>
                          )}
                        </div>
                        <p className="text-[11px] font-mono text-gray-500 mt-0.5">{g.guild_id}</p>
                      </div>
                    </div>

                    <div className="flex flex-wrap gap-1.5">
                      {g.setup_completed ? (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-emerald-900/50 text-emerald-300 border border-emerald-700/60">
                          <CheckCircleIcon className="h-3.5 w-3.5" />
                          Ready
                        </span>
                      ) : (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-amber-900/50 text-amber-200 border border-amber-600/60">
                          <SparklesIcon className="h-3.5 w-3.5" />
                          Needs Setup
                        </span>
                      )}

                      {g.network_name ? (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-indigo-900/50 text-indigo-200 border border-indigo-600/60">
                          <GlobeAltIcon className="h-3.5 w-3.5" />
                          {g.network_name}
                        </span>
                      ) : (
                        <span className="inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-medium bg-gray-900 text-gray-400 border border-gray-700">
                          Isolated Server
                        </span>
                      )}

                      {g.bot_nickname && (
                        <span
                          className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-indigo-950/70 text-indigo-200 border border-indigo-500/40"
                          title="Custom bot nickname in this server (default: WLMNOP)"
                        >
                          Bot: {g.bot_nickname}
                        </span>
                      )}

                      {roles.map((r) => (
                        <span
                          key={r}
                          className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-gray-900/80 text-gray-300 border border-gray-700"
                        >
                          {r}
                        </span>
                      ))}
                    </div>

                    {g.network_name && (
                      <div className="text-[11px] text-gray-400 flex flex-wrap gap-x-3 gap-y-1">
                        {g.share_tomato_economy && <span>🍅 Shared Tomato</span>}
                        {g.share_privacy_preferences && <span>🔒 Shared Privacy</span>}
                        {g.share_givebutter_supporters && <span>💖 Shared Supporters</span>}
                      </div>
                    )}
                  </div>

                  <div className="flex items-center gap-2 pt-2 border-t border-gray-700/70">
                    <Link
                      to={`/g/${g.guild_id}`}
                      className="flex-1 text-center px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white transition"
                    >
                      Open Dashboard
                    </Link>
                    {g.capabilities?.is_admin && (
                      <Link
                        to={`/g/${g.guild_id}/configuration`}
                        className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 transition"
                        title="Configure server roles, channels, and features"
                      >
                        <Cog6ToothIcon className="h-3.5 w-3.5" />
                        {g.setup_completed ? 'Settings' : 'Setup'}
                      </Link>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Add Bot to Another Server */}
      <section className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-lg font-semibold text-white">
              Add Bot to Another Server ({invitableGuilds.length})
            </h3>
            <p className="text-xs text-gray-400 mt-0.5">
              Discord servers where you hold Manage Server or Administrator permission and the bot
              hasn&apos;t joined yet. After inviting the bot, click{' '}
              <span className="text-gray-200">Refresh Server List</span> above.
            </p>
          </div>
          {genericInviteUrl && (
            <a
              href={genericInviteUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1.5 text-xs font-medium text-indigo-300 hover:text-indigo-200"
            >
              Open Discord Invite Link
              <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" />
            </a>
          )}
        </div>

        {invitableGuilds.length === 0 ? (
          <div className="rounded-xl bg-gray-800/60 border border-gray-700/80 p-5 text-xs text-gray-400">
            No additional manageable Discord servers were returned from your last sign-in. If you
            recently created or gained Admin access to a server, sign out and back in or use the
            Discord invite link above.
          </div>
        ) : (
          <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-4">
            {invitableGuilds.map((g) => (
              <div
                key={g.guild_id}
                className="rounded-xl bg-gray-800/70 border border-gray-700/80 p-4 flex items-center justify-between gap-3"
              >
                <div className="flex items-center gap-3 min-w-0">
                  <GuildIcon guild={g} />
                  <div className="min-w-0">
                    <p className="text-sm font-semibold text-white truncate">{g.name}</p>
                    <p className="text-[11px] text-gray-400">Bot not installed yet</p>
                  </div>
                </div>
                {g.invite_url ? (
                  <a
                    href={g.invite_url}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="shrink-0 inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white transition"
                  >
                    <PlusCircleIcon className="h-4 w-4" />
                    Add Bot
                  </a>
                ) : (
                  <span className="text-[11px] text-gray-500 shrink-0">Set Client ID</span>
                )}
              </div>
            ))}
          </div>
        )}
      </section>
    </div>
  );
}
