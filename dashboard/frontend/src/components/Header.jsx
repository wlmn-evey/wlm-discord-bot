import React, { useState } from 'react';
import { Bars3Icon, ComputerDesktopIcon, GlobeAltIcon } from '@heroicons/react/24/outline';
import { DEFAULT_BOT_NAME } from '../utils/format';
import { BrandBadge } from './BrandLogo';
import MySessionsModal from './MySessionsModal';

function roleBadges(capabilities, isBotOwner) {
  const badges = [];
  if (isBotOwner) {
    badges.push({ label: 'Bot Owner', cls: 'bg-amber-900/70 text-amber-200 border-amber-600/70' });
  }
  if (!capabilities) return badges;
  if (capabilities.is_admin) {
    badges.push({ label: 'Admin', cls: 'bg-indigo-900/70 text-indigo-200 border-indigo-600/70' });
  }
  if (capabilities.is_moderator && !capabilities.is_admin) {
    badges.push({ label: 'Moderator', cls: 'bg-amber-900/70 text-amber-200 border-amber-600/70' });
  }
  if (capabilities.is_welcome_wagon && !capabilities.is_admin) {
    badges.push({ label: 'Welcome Wagon', cls: 'bg-emerald-900/70 text-emerald-200 border-emerald-600/70' });
  }
  return badges;
}

function Header({
  status,
  user,
  activeGuild,
  botDisplayName,
  botNickname,
  onLogout,
  onSignedOutEverywhere,
  onOpenMenu,
}) {
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const isOnline = Boolean(status?.logged_in);
  const badges = roleBadges(activeGuild?.capabilities || user?.capabilities, user?.is_bot_owner);
  const activeBotLabel =
    botDisplayName || activeGuild?.bot_nickname || status?.bot_tag || DEFAULT_BOT_NAME;
  const statusTooltip = !isOnline
    ? 'Offline'
    : botNickname && status?.bot_tag
      ? `${botNickname} (${status.bot_tag})`
      : activeBotLabel;

  return (
    <>
      <header className="bg-gray-800 border-b border-gray-700 text-white px-4 md:px-6 py-3 shadow-md flex items-center justify-between gap-4">
        <div className="flex items-center gap-3 min-w-0">
          <button
            type="button"
            onClick={onOpenMenu}
            className="md:hidden text-gray-300 hover:text-white p-1.5 rounded hover:bg-gray-700"
            aria-label="Open navigation menu"
          >
            <Bars3Icon className="h-6 w-6" />
          </button>
          <BrandBadge size="sm" className="md:hidden" />
          <h1 className="text-lg md:text-xl font-semibold truncate">
            {activeGuild ? activeGuild.name : 'WLM Staff Dashboard'}
          </h1>
          {activeGuild?.network_name && (
            <span className="hidden sm:inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-medium bg-indigo-900/60 text-indigo-200 border border-indigo-600/60 shrink-0">
              <GlobeAltIcon className="h-3.5 w-3.5" />
              {activeGuild.network_name}
            </span>
          )}
          <span
            title={statusTooltip}
            className={`inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium shrink-0 ${
              isOnline
                ? 'bg-emerald-900/60 text-emerald-300 border border-emerald-700'
                : 'bg-red-900/60 text-red-300 border border-red-700'
            }`}
          >
            <span className={`h-2 w-2 rounded-full shrink-0 ${isOnline ? 'bg-emerald-400' : 'bg-red-400'}`} />
            <span className="sm:hidden">{isOnline ? 'Online' : 'Offline'}</span>
            <span className="hidden sm:inline max-w-[160px] truncate">
              {isOnline ? activeBotLabel : 'Offline'}
            </span>
          </span>
        </div>

        {user && (
          <div className="flex items-center gap-2.5 sm:gap-3 shrink-0">
            <div className="hidden lg:flex items-center gap-1.5">
              {badges.map((b) => (
                <span
                  key={b.label}
                  className={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${b.cls}`}
                >
                  {b.label}
                </span>
              ))}
            </div>
            {user.avatar_url && (
              <img
                src={user.avatar_url}
                alt={user.display_name}
                className="h-8 w-8 rounded-full border border-gray-600"
              />
            )}
            <span className="hidden sm:inline text-sm text-gray-200 font-medium max-w-[140px] truncate">
              {user.display_name}
            </span>
            {status?.auth_required && (
              <>
                <button
                  type="button"
                  onClick={() => setSessionsOpen(true)}
                  className="inline-flex items-center gap-1 text-xs bg-gray-700/80 hover:bg-gray-700 text-gray-200 px-2.5 py-1.5 rounded-md transition"
                  title="Manage your signed-in browsers"
                  aria-label="Manage your signed-in browsers"
                >
                  <ComputerDesktopIcon className="h-4 w-4" aria-hidden="true" />
                  <span className="hidden md:inline">Sessions</span>
                </button>
                <button
                  type="button"
                  onClick={onLogout}
                  className="text-xs bg-gray-700 hover:bg-gray-600 text-gray-200 px-3 py-1.5 rounded-md transition"
                >
                  Sign Out
                </button>
              </>
            )}
          </div>
        )}
      </header>

      <MySessionsModal
        open={sessionsOpen}
        onClose={() => setSessionsOpen(false)}
        onSignedOutEverywhere={onSignedOutEverywhere}
      />
    </>
  );
}

export default Header;
