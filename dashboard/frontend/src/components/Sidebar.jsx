import React, { useEffect } from 'react';
import { NavLink } from 'react-router-dom';
import { BrandBadge } from './BrandLogo';
import {
  ChatBubbleLeftRightIcon,
  Cog6ToothIcon,
  InboxStackIcon,
  LightBulbIcon,
  LockClosedIcon,
  MegaphoneIcon,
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
  { name: 'Overview', href: '/', icon: ChartBarIcon, allowed: () => true },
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
    allowed: (c) => Boolean(c && c.is_admin),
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

function SidebarContent({ user, guildName, onNavigate, onBeforeNavigate }) {
  const caps = user?.capabilities;
  const visibleNav = navigation.filter((item) => item.allowed(caps));
  return (
    <div className="flex flex-col h-full overflow-hidden bg-gray-900 border-r border-gray-800 text-gray-300 w-64 p-4">
      <div className="flex items-center justify-between gap-2 mb-7 px-2 shrink-0">
        <div className="flex items-center gap-3 min-w-0">
          <BrandBadge size="md" />
          <div className="min-w-0">
            <p className="text-lg font-bold text-white tracking-tight truncate">WLM Staff</p>
            <p className="text-xs text-gray-400 truncate">{guildName || 'Wanna Learn More Network'}</p>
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
      <nav aria-label="Main navigation" className="flex-1 min-h-0 overflow-y-auto pr-1">
        <ul role="list" className="space-y-1.5">
          {visibleNav.map((item) => (
            <li key={item.name}>
              <NavLink
                to={item.href}
                end={item.href === '/'}
                onClick={(e) => {
                  if (onBeforeNavigate && !onBeforeNavigate(item.href)) {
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
                {item.name}
              </NavLink>
            </li>
          ))}
        </ul>
      </nav>
      <div className="pt-4 border-t border-gray-800 px-2 text-xs text-gray-400">
        Need help? Open the <span className="text-indigo-300 font-medium">Guide</span> on any page.
      </div>
    </div>
  );
}

function Sidebar({ user, guildName, mobileOpen, onClose, onBeforeNavigate }) {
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
        <SidebarContent user={user} guildName={guildName} onBeforeNavigate={onBeforeNavigate} />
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
              guildName={guildName}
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
