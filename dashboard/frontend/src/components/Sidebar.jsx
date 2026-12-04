import React, { useEffect, useRef, useState } from 'react';
import { NavLink, useNavigate } from 'react-router-dom';
import { BrandBadge } from './BrandLogo';
import {
  ChatBubbleLeftRightIcon,
  CheckIcon,
  ChevronUpDownIcon,
  Cog6ToothIcon,
  GlobeAltIcon,
  InboxStackIcon,
  LightBulbIcon,
  LockClosedIcon,
  MegaphoneIcon,
  PlusCircleIcon,
  ServerStackIcon,
  UserGroupIcon,
  UsersIcon,
  ChartBarIcon,
  ShieldCheckIcon,
  ShieldExclamationIcon,
  FlagIcon,
  FireIcon,
  HeartIcon,
  TrophyIcon,
  TableCellsIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';

const navigation = [
  { name: 'Overview', href: '', icon: ChartBarIcon, allowed: () => true },
  { name: 'Members', href: '/members', icon: UserGroupIcon, allowed: () => true },
  {
    name: 'Welcome Wagon',
    href: '/welcome-wagon',
    icon: UsersIcon,
    allowed: (c) => Boolean(c && (c.is_admin || c.is_welcome_wagon)),
  },
  {
    name: 'Flags & Moderation',
    href: '/moderation',
    icon: FlagIcon,
    allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
  },
  {
    name: 'Automod & Raid Shield',
    href: '/automod',
    icon: ShieldExclamationIcon,
    allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
  },
  { name: 'Channel Health', href: '/sam-reports', icon: ShieldCheckIcon, allowed: () => true },
  { name: 'Community Q&A', href: '/qa', icon: ChatBubbleLeftRightIcon, allowed: () => true },
  { name: 'Suggestion Box', href: '/suggestions', icon: LightBulbIcon, allowed: () => true },
  {
    name: 'Ask a Mod',
    href: '/ask-a-mod',
    icon: InboxStackIcon,
    allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
  },
  { name: 'Community & Games', href: '/community', icon: TrophyIcon, allowed: () => true },
  { name: 'Goose Events', href: '/goose', icon: FireIcon, allowed: () => true },
  {
    name: 'Roles & Permissions',
    href: '/roles-permissions',
    icon: TableCellsIcon,
    allowed: () => true,
  },
  {
    name: 'Announcements & Profiles',
    href: '/announcements',
    icon: MegaphoneIcon,
    allowed: (c) => Boolean(c && (c.is_admin || c.is_moderator)),
  },
  {
    name: 'Supporters & Donations',
    href: '/donations',
    icon: HeartIcon,
    allowed: (c, guild) => Boolean(c && c.is_admin && (!guild || guild.share_givebutter_supporters)),
  },
  {
    name: 'Privacy & Data Requests',
    href: '/privacy-admin',
    icon: LockClosedIcon,
    allowed: (c) => Boolean(c && c.is_admin),
  },
  {
    name: 'Setup & Settings',
    href: '/configuration',
    icon: Cog6ToothIcon,
    allowed: (c) => Boolean(c && c.is_admin),
  },
];

function classNames(...classes) {
  return classes.filter(Boolean).join(' ');
}

function GuildAvatar({ guild, size = 'sm' }) {
  const dim = size === 'sm' ? 'h-7 w-7 text-xs' : 'h-8 w-8 text-xs';
  if (guild?.icon_url) {
    return (
      <img
        src={guild.icon_url}
        alt=""
        className={`${dim} rounded-lg object-cover shrink-0 border border-gray-700`}
      />
    );
  }
  const initials = (guild?.name || 'S')
    .split(/\s+/)
    .filter(Boolean)
    .slice(0, 2)
    .map((w) => w[0]?.toUpperCase() || '')
    .join('');
  return (
    <span
      className={`${dim} rounded-lg bg-indigo-600/30 border border-indigo-500/40 text-indigo-200 font-bold inline-flex items-center justify-center shrink-0`}
    >
      {initials || 'S'}
    </span>
  );
}

function ServerSwitcher({
  guildId,
  guildName,
  activeGuild,
  connectedGuilds,
  isBotOwner,
  onNavigate,
  onBeforeNavigate,
}) {
  const [open, setOpen] = useState(false);
  const menuRef = useRef(null);
  const navigate = useNavigate();

  useEffect(() => {
    if (!open) return undefined;
    const handleClick = (e) => {
      if (menuRef.current && !menuRef.current.contains(e.target)) {
        setOpen(false);
      }
    };
    const handleKey = (e) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', handleClick);
    document.addEventListener('keydown', handleKey);
    return () => {
      document.removeEventListener('mousedown', handleClick);
      document.removeEventListener('keydown', handleKey);
    };
  }, [open]);

  const goTo = (dest) => {
    if (onBeforeNavigate && !onBeforeNavigate(dest)) {
      setOpen(false);
      return;
    }
    setOpen(false);
    navigate(dest);
    onNavigate?.();
  };

  const displayName = activeGuild?.name || guildName || 'Select a Server';
  const subtitle = activeGuild?.network_name
    ? activeGuild.network_name
    : activeGuild?.is_primary
      ? 'Primary Server'
      : activeGuild
        ? 'Standalone Server'
        : `${connectedGuilds.length} connected`;

  return (
    <div ref={menuRef} className="relative mb-5 shrink-0">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-haspopup="true"
        className="w-full flex items-center justify-between gap-2 rounded-xl bg-gray-800/90 hover:bg-gray-800 border border-gray-700 hover:border-gray-600 px-2.5 py-2 text-left transition"
      >
        <div className="flex items-center gap-2.5 min-w-0">
          <GuildAvatar guild={activeGuild || { name: displayName }} />
          <div className="min-w-0">
            <p className="text-sm font-semibold text-white truncate leading-tight">{displayName}</p>
            <p className="text-[11px] text-gray-400 truncate mt-0.5 flex items-center gap-1">
              {activeGuild?.network_name && (
                <GlobeAltIcon className="h-3 w-3 text-indigo-300 shrink-0" />
              )}
              <span className="truncate">{subtitle}</span>
            </p>
          </div>
        </div>
        <ChevronUpDownIcon className="h-4 w-4 text-gray-400 shrink-0" aria-hidden="true" />
      </button>

      {open && (
        <div className="absolute left-0 right-0 mt-1.5 z-50 rounded-xl bg-gray-900 border border-gray-700 shadow-2xl py-1.5 max-h-80 overflow-y-auto">
          {connectedGuilds.length > 0 && (
            <div className="px-2.5 py-1 text-[10px] font-semibold uppercase tracking-wider text-gray-500">
              Your Servers
            </div>
          )}
          <div role="listbox" aria-label="Switch Discord server">
            {connectedGuilds.map((g) => {
              const isSelected = g.guild_id === guildId;
              return (
                <button
                  key={g.guild_id}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  onClick={() => goTo(`/g/${g.guild_id}`)}
                  className={classNames(
                    isSelected
                      ? 'bg-indigo-600/20 text-white'
                      : 'text-gray-300 hover:bg-gray-800 hover:text-white',
                    'w-full flex items-center justify-between gap-2 px-2.5 py-2 text-left transition'
                  )}
                >
                  <div className="flex items-center gap-2.5 min-w-0">
                    <GuildAvatar guild={g} size="sm" />
                    <div className="min-w-0">
                      <p className="text-xs font-semibold truncate">{g.name}</p>
                      <p className="text-[10px] text-gray-400 truncate">
                        {g.network_name
                          ? g.network_name
                          : g.is_primary
                            ? 'Primary'
                            : 'Standalone'}
                        {!g.setup_completed ? ' · Needs setup' : ''}
                      </p>
                    </div>
                  </div>
                  {isSelected && <CheckIcon className="h-4 w-4 text-indigo-400 shrink-0" />}
                </button>
              );
            })}
          </div>

          <div className="my-1.5 border-t border-gray-800" />
          <button
            type="button"
            onClick={() => goTo('/servers')}
            className="w-full flex items-center gap-2 px-2.5 py-2 text-xs font-medium text-indigo-300 hover:bg-gray-800 hover:text-indigo-200 transition"
          >
            <PlusCircleIcon className="h-4 w-4 shrink-0" />
            All Servers &amp; Add Bot
          </button>
          {isBotOwner && (
            <button
              type="button"
              onClick={() => goTo('/owner/networks')}
              className="w-full flex items-center gap-2 px-2.5 py-2 text-xs font-medium text-amber-300 hover:bg-gray-800 hover:text-amber-200 transition"
            >
              <GlobeAltIcon className="h-4 w-4 shrink-0" />
              Networks &amp; Servers (Owner)
            </button>
          )}
        </div>
      )}
    </div>
  );
}

function SidebarContent({
  user,
  guildId,
  guildName,
  activeGuild,
  connectedGuilds = [],
  isBotOwner = false,
  onNavigate,
  onBeforeNavigate,
}) {
  const caps = activeGuild?.capabilities || user?.capabilities;
  const visibleNav = guildId
    ? navigation.filter((item) => item.allowed(caps, activeGuild))
    : [];
  const basePrefix = guildId ? `/g/${guildId}` : '';

  return (
    <div className="flex flex-col h-full overflow-hidden bg-gray-900 border-r border-gray-800 text-gray-300 w-64 p-4">
      <div className="flex items-center justify-between gap-2 mb-4 px-1 shrink-0">
        <div className="flex items-center gap-2.5 min-w-0">
          <BrandBadge size="md" />
          <div className="min-w-0">
            <p className="text-base font-bold text-white tracking-tight truncate">WLM Staff</p>
            <p className="text-[11px] text-gray-400 truncate">WLMNOP Console</p>
          </div>
        </div>
        {onNavigate && (
          <button
            type="button"
            onClick={onNavigate}
            className="md:hidden text-gray-400 hover:text-white p-1 rounded"
            aria-label="Close navigation menu"
          >
            <XMarkIcon className="h-6 w-6" />
          </button>
        )}
      </div>

      <ServerSwitcher
        guildId={guildId}
        guildName={guildName}
        activeGuild={activeGuild}
        connectedGuilds={connectedGuilds}
        isBotOwner={isBotOwner}
        onNavigate={onNavigate}
        onBeforeNavigate={onBeforeNavigate}
      />

      <nav aria-label="Main navigation" className="flex-1 min-h-0 overflow-y-auto pr-1">
        {guildId ? (
          <ul role="list" className="space-y-1.5">
            {visibleNav.map((item) => {
              const target = `${basePrefix}${item.href || ''}`;
              return (
                <li key={item.name}>
                  <NavLink
                    to={target}
                    end={item.href === ''}
                    onClick={(e) => {
                      if (onBeforeNavigate && !onBeforeNavigate(target)) {
                        e.preventDefault();
                        return;
                      }
                      onNavigate?.();
                    }}
                    className={({ isActive }) =>
                      classNames(
                        isActive
                          ? 'bg-indigo-600/20 text-indigo-200 border border-indigo-500/40'
                          : 'text-gray-400 hover:text-white hover:bg-gray-800 border border-transparent',
                        'group flex items-center gap-x-3 rounded-lg px-3 py-2.5 text-sm font-medium transition'
                      )
                    }
                  >
                    <item.icon className="h-5 w-5 shrink-0" aria-hidden="true" />
                    <span className="truncate">{item.name}</span>
                  </NavLink>
                </li>
              );
            })}
          </ul>
        ) : (
          <ul role="list" className="space-y-1.5">
            <li>
              <NavLink
                to="/servers"
                onClick={() => onNavigate?.()}
                className={({ isActive }) =>
                  classNames(
                    isActive
                      ? 'bg-indigo-600/20 text-indigo-200 border border-indigo-500/40'
                      : 'text-gray-400 hover:text-white hover:bg-gray-800 border border-transparent',
                    'group flex items-center gap-x-3 rounded-lg px-3 py-2.5 text-sm font-medium transition'
                  )
                }
              >
                <ServerStackIcon className="h-5 w-5 shrink-0" aria-hidden="true" />
                All Servers
              </NavLink>
            </li>
            {isBotOwner && (
              <li>
                <NavLink
                  to="/owner/networks"
                  onClick={() => onNavigate?.()}
                  className={({ isActive }) =>
                    classNames(
                      isActive
                        ? 'bg-amber-600/20 text-amber-200 border border-amber-500/40'
                        : 'text-gray-400 hover:text-white hover:bg-gray-800 border border-transparent',
                      'group flex items-center gap-x-3 rounded-lg px-3 py-2.5 text-sm font-medium transition'
                    )
                  }
                >
                  <GlobeAltIcon className="h-5 w-5 shrink-0" aria-hidden="true" />
                  Networks &amp; Servers
                </NavLink>
              </li>
            )}
          </ul>
        )}
      </nav>

      <div className="pt-3 mt-2 border-t border-gray-800 space-y-1.5 shrink-0">
        {guildId && (
          <div className="flex flex-col gap-1">
            <NavLink
              to="/servers"
              onClick={(e) => {
                if (onBeforeNavigate && !onBeforeNavigate('/servers')) {
                  e.preventDefault();
                  return;
                }
                onNavigate?.();
              }}
              className="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-gray-400 hover:text-white hover:bg-gray-800 transition"
            >
              <ServerStackIcon className="h-4 w-4 shrink-0" />
              All Servers / Add Bot
            </NavLink>
            {isBotOwner && (
              <NavLink
                to="/owner/networks"
                onClick={(e) => {
                  if (onBeforeNavigate && !onBeforeNavigate('/owner/networks')) {
                    e.preventDefault();
                    return;
                  }
                  onNavigate?.();
                }}
                className="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-amber-300/90 hover:text-amber-200 hover:bg-gray-800 transition"
              >
                <GlobeAltIcon className="h-4 w-4 shrink-0" />
                Owner: Networks
              </NavLink>
            )}
          </div>
        )}
        <p className="px-2 pt-1 text-[11px] text-gray-500">
          Need help? Open the <span className="text-indigo-300 font-medium">Guide</span> on any page.
        </p>
      </div>
    </div>
  );
}

function Sidebar({
  user,
  guildId,
  guildName,
  activeGuild,
  connectedGuilds,
  isBotOwner,
  mobileOpen,
  onClose,
  onBeforeNavigate,
}) {
  useEffect(() => {
    if (!mobileOpen) return undefined;
    const onKey = (e) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [mobileOpen, onClose]);

  return (
    <>
      <div className="hidden md:flex md:shrink-0">
        <SidebarContent
          user={user}
          guildId={guildId}
          guildName={guildName}
          activeGuild={activeGuild}
          connectedGuilds={connectedGuilds}
          isBotOwner={isBotOwner}
          onBeforeNavigate={onBeforeNavigate}
        />
      </div>
      {mobileOpen && (
        <div
          className="fixed inset-0 z-40 flex md:hidden"
          role="dialog"
          aria-modal="true"
          aria-label="Navigation menu"
        >
          <div className="fixed inset-0 bg-black/60" onClick={onClose} aria-hidden="true" />
          <div className="relative z-50 flex">
            <SidebarContent
              user={user}
              guildId={guildId}
              guildName={guildName}
              activeGuild={activeGuild}
              connectedGuilds={connectedGuilds}
              isBotOwner={isBotOwner}
              onNavigate={onClose}
              onBeforeNavigate={onBeforeNavigate}
            />
          </div>
        </div>
      )}
    </>
  );
}

export default Sidebar;
