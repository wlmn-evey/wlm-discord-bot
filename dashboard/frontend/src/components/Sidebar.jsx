import React from 'react';
import { NavLink } from 'react-router-dom';
import {
  CogIcon,
  UsersIcon,
  ChartBarIcon,
  ShieldCheckIcon,
  FlagIcon,
  TrophyIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';

const navigation = [
  { name: 'Dashboard', href: '/', icon: ChartBarIcon, allowed: () => true },
  {
    name: 'Welcome Wagon',
    href: '/welcome-wagon',
    icon: UsersIcon,
    allowed: (c) => !c || c.is_admin || c.is_welcome_wagon,
  },
  {
    name: 'Flags & Moderation',
    href: '/moderation',
    icon: FlagIcon,
    allowed: (c) => !c || c.is_admin || c.is_moderator,
  },
  { name: 'SAM Reports', href: '/sam-reports', icon: ShieldCheckIcon, allowed: () => true },
  { name: 'Community & Games', href: '/community', icon: TrophyIcon, allowed: () => true },
  {
    name: 'Configuration',
    href: '/configuration',
    icon: CogIcon,
    allowed: (c) => !c || c.is_admin,
  },
];

function classNames(...classes) {
  return classes.filter(Boolean).join(' ');
}

function SidebarContent({ user, onNavigate }) {
  const caps = user?.capabilities;
  const visibleNav = navigation.filter((item) => item.allowed(caps));
  return (
    <div className="flex flex-col h-full bg-gray-900 border-r border-gray-800 text-gray-300 w-64 p-4">
      <div className="flex items-center justify-between mb-8 px-2">
        <div>
          <h1 className="text-xl font-bold text-white tracking-tight">WLM Network</h1>
          <p className="text-xs text-gray-500">Staff Control Panel</p>
        </div>
        {onNavigate && (
          <button
            onClick={onNavigate}
            className="md:hidden text-gray-400 hover:text-white p-1"
            aria-label="Close navigation"
          >
            <XMarkIcon className="h-6 w-6" />
          </button>
        )}
      </div>
      <nav className="flex-1">
        <ul role="list" className="space-y-1.5">
          {visibleNav.map((item) => (
            <li key={item.name}>
              <NavLink
                to={item.href}
                end={item.href === '/'}
                onClick={onNavigate}
                className={({ isActive }) =>
                  classNames(
                    isActive
                      ? 'bg-indigo-600/20 text-indigo-300 border border-indigo-500/40'
                      : 'text-gray-400 hover:text-white hover:bg-gray-800 border border-transparent',
                    'group flex items-center gap-x-3 rounded-lg px-3 py-2 text-sm font-medium transition'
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
      <div className="pt-4 border-t border-gray-800 px-2 text-xs text-gray-500">
        Powered by Rust · Poise + Axum
      </div>
    </div>
  );
}

function Sidebar({ user, mobileOpen, onClose }) {
  return (
    <>
      <div className="hidden md:flex md:shrink-0">
        <SidebarContent user={user} />
      </div>
      {mobileOpen && (
        <div className="fixed inset-0 z-40 flex md:hidden">
          <div
            className="fixed inset-0 bg-black/60"
            onClick={onClose}
            aria-hidden="true"
          />
          <div className="relative z-50 flex">
            <SidebarContent user={user} onNavigate={onClose} />
          </div>
        </div>
      )}
    </>
  );
}

export default Sidebar;
