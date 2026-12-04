import React, { useEffect, useMemo, useRef, useState } from 'react';
import { NavLink, useLocation, useNavigate } from 'react-router-dom';
import { BrandBadge } from './BrandLogo';
import { NAV_GROUPS, findNavMeta } from '../navigation';
import {
  CheckIcon,
  ChevronDownIcon,
  ChevronUpDownIcon,
  GlobeAltIcon,
  MagnifyingGlassIcon,
  PlusCircleIcon,
  ServerStackIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';

const GROUP_PREF_KEY = 'wlm_nav_groups_open';

function readOpenGroups() {
  try {
    const raw = window.localStorage.getItem(GROUP_PREF_KEY);
    if (!raw) return { now: true, safety: true, community: false, admin: false };
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === 'object') return parsed;
  } catch {
    // ignore storage errors
  }
  return { now: true, safety: true, community: false, admin: false };
}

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
        className={`${dim} rounded-lg object-cover shrink-0 border border-line`}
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
      className={`${dim} rounded-lg bg-accent-soft border border-accent-border text-accent-ink font-bold inline-flex items-center justify-center shrink-0`}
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
    <div ref={menuRef} className="relative mb-3 shrink-0">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-haspopup="listbox"
        className="wlm-pressable w-full flex items-center justify-between gap-2 rounded-xl bg-card hover:bg-hover border border-line hover:border-line-strong px-2.5 py-2 text-left"
      >
        <div className="flex items-center gap-2.5 min-w-0">
          <GuildAvatar guild={activeGuild || { name: displayName }} />
          <div className="min-w-0">
            <p className="text-sm font-semibold text-ink truncate leading-tight">{displayName}</p>
            <p className="text-[11px] text-ink-muted truncate mt-0.5 flex items-center gap-1">
              {activeGuild?.network_name && (
                <GlobeAltIcon className="h-3 w-3 text-accent-ink shrink-0" />
              )}
              <span className="truncate">{subtitle}</span>
            </p>
          </div>
        </div>
        <ChevronUpDownIcon className="h-4 w-4 text-ink-muted shrink-0" aria-hidden="true" />
      </button>

      {open && (
        <div
          role="listbox"
          aria-label="Switch Discord server"
          className="wlm-popover wlm-popover-enter absolute left-0 right-0 mt-1.5 z-50 rounded-xl py-1.5 max-h-80 overflow-y-auto"
        >
          {connectedGuilds.length > 0 && (
            <div className="px-3 py-1 text-[10px] font-semibold uppercase tracking-wider text-ink-muted">
              Your Servers
            </div>
          )}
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
                    ? 'bg-accent-soft text-accent-ink'
                    : 'text-ink-secondary hover:bg-hover hover:text-ink',
                  'w-full flex items-center justify-between gap-2 px-3 py-2 text-left transition-colors'
                )}
              >
                <div className="flex items-center gap-2.5 min-w-0">
                  <GuildAvatar guild={g} size="sm" />
                  <div className="min-w-0">
                    <p className="text-xs font-semibold truncate">{g.name}</p>
                    <p className="text-[11px] text-ink-muted truncate">
                      {g.network_name
                        ? g.network_name
                        : g.is_primary
                          ? 'Primary'
                          : 'Standalone'}
                      {!g.setup_completed ? ' · Needs setup' : ''}
                    </p>
                  </div>
                </div>
                {isSelected && <CheckIcon className="h-4 w-4 text-accent-ink shrink-0" />}
              </button>
            );
          })}

          <div className="my-1.5 border-t border-line" />
          <button
            type="button"
            onClick={() => goTo('/servers')}
            className="w-full flex items-center gap-2 px-3 py-2 text-xs font-medium text-accent-ink hover:bg-hover transition-colors"
          >
            <PlusCircleIcon className="h-4 w-4 shrink-0" />
            All Servers &amp; Add Bot
          </button>
          {isBotOwner && (
            <button
              type="button"
              onClick={() => goTo('/owner/networks')}
              className="w-full flex items-center gap-2 px-3 py-2 text-xs font-medium text-ochre-ink hover:bg-hover transition-colors"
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
  onOpenQuickJump,
}) {
  const location = useLocation();
  const [openGroups, setOpenGroups] = useState(readOpenGroups);

  const activeSubPath = useMemo(() => {
    if (!guildId) return '/';
    const prefix = `/g/${guildId}`;
    if (!location.pathname.startsWith(prefix)) return '/';
    const rest = location.pathname.slice(prefix.length);
    return rest === '' ? '/' : rest.replace(/\/+$/, '') || '/';
  }, [guildId, location.pathname]);

  const activeGroupId = useMemo(() => findNavMeta(activeSubPath).groupId, [activeSubPath]);

  // Always keep the group containing the active route expanded so users never lose orientation.
  useEffect(() => {
    if (!guildId || !activeGroupId) return;
    setOpenGroups((prev) => {
      if (prev[activeGroupId]) return prev;
      const next = { ...prev, [activeGroupId]: true };
      try {
        window.localStorage.setItem(GROUP_PREF_KEY, JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, [guildId, activeGroupId]);

  const toggleGroup = (groupId) => {
    setOpenGroups((prev) => {
      const next = { ...prev, [groupId]: !prev[groupId] };
      try {
        window.localStorage.setItem(GROUP_PREF_KEY, JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  };

  const caps = activeGuild?.capabilities || user?.capabilities;
  const visibleGroups = useMemo(() => {
    if (!guildId) return [];
    return NAV_GROUPS.map((group) => ({
      ...group,
      items: group.items.filter((item) => item.allowed(caps, activeGuild)),
    })).filter((group) => group.items.length > 0);
  }, [guildId, caps, activeGuild]);

  const basePrefix = guildId ? `/g/${guildId}` : '';

  return (
    <div className="flex flex-col h-full overflow-hidden bg-rail border-r border-line text-ink-secondary w-68 p-3.5">
      {/* Brand Header */}
      <div className="flex items-center justify-between gap-2 mb-3.5 px-1 shrink-0">
        <div className="flex items-center gap-2.5 min-w-0">
          <BrandBadge size="md" />
          <div className="min-w-0">
            <p className="text-sm font-bold text-ink tracking-tight truncate">WLM Staff</p>
            <p className="text-[11px] text-ink-muted truncate">Community Console</p>
          </div>
        </div>
        {onNavigate && (
          <button
            type="button"
            onClick={onNavigate}
            className="md:hidden text-ink-muted hover:text-ink p-1.5 rounded-lg hover:bg-hover transition-colors"
            aria-label="Close navigation menu"
          >
            <XMarkIcon className="h-5 w-5" />
          </button>
        )}
      </div>

      {/* Server Switcher */}
      <ServerSwitcher
        guildId={guildId}
        guildName={guildName}
        activeGuild={activeGuild}
        connectedGuilds={connectedGuilds}
        isBotOwner={isBotOwner}
        onNavigate={onNavigate}
        onBeforeNavigate={onBeforeNavigate}
      />

      {/* Quick Jump Button */}
      {onOpenQuickJump && (
        <button
          type="button"
          onClick={() => {
            onNavigate?.();
            onOpenQuickJump();
          }}
          className="wlm-pressable mb-4 shrink-0 w-full flex items-center justify-between gap-2 rounded-xl bg-inset hover:bg-hover border border-line px-3 py-2 text-xs text-ink-muted hover:text-ink"
        >
          <span className="inline-flex items-center gap-2 min-w-0">
            <MagnifyingGlassIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
            <span className="truncate">Jump to a page...</span>
          </span>
          <kbd className="hidden sm:inline-flex items-center rounded-md border border-line bg-card px-1.5 py-0.5 font-mono text-[10px] font-medium text-ink-muted">
            ⌘K
          </kbd>
        </button>
      )}

      {/* Grouped Collapsible Navigation */}
      <nav aria-label="Main navigation" className="flex-1 min-h-0 overflow-y-auto pr-0.5 space-y-3">
        {guildId ? (
          visibleGroups.map((group) => {
            const isOpen = Boolean(openGroups[group.id]);
            const hasActiveChild = group.id === activeGroupId;
            return (
              <div key={group.id}>
                <button
                  type="button"
                  onClick={() => toggleGroup(group.id)}
                  aria-expanded={isOpen}
                  className="w-full flex items-center justify-between gap-2 px-2 py-1.5 rounded-lg text-[11px] font-semibold uppercase tracking-wider text-ink-muted hover:text-ink hover:bg-hover/60 transition-colors"
                >
                  <span className="inline-flex items-center gap-1.5">
                    <span>{group.label}</span>
                    {!isOpen && hasActiveChild && (
                      <span
                        className="h-1.5 w-1.5 rounded-full bg-accent"
                        aria-label="Contains active page"
                      />
                    )}
                  </span>
                  <ChevronDownIcon
                    className={`h-3.5 w-3.5 shrink-0 transition-transform duration-200 ${
                      isOpen ? 'rotate-0' : '-rotate-90'
                    }`}
                    style={{ transitionTimingFunction: 'var(--ease-out-quart)' }}
                    aria-hidden="true"
                  />
                </button>

                <div className="wlm-accordion" data-open={isOpen ? 'true' : 'false'}>
                  <div>
                    <ul role="list" className="space-y-1 pt-1">
                      {group.items.map((item) => {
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
                                    ? 'bg-accent-soft text-accent-ink border-accent-border font-semibold'
                                    : 'text-ink-secondary hover:text-ink hover:bg-hover border-transparent font-medium',
                                  'wlm-pressable group flex items-center gap-x-2.5 rounded-xl border px-3 text-sm'
                                )
                              }
                              style={{
                                paddingTop: 'var(--wlm-nav-py)',
                                paddingBottom: 'var(--wlm-nav-py)',
                              }}
                            >
                              <item.icon className="h-[18px] w-[18px] shrink-0" aria-hidden="true" />
                              <span className="truncate">{item.name}</span>
                            </NavLink>
                          </li>
                        );
                      })}
                    </ul>
                  </div>
                </div>
              </div>
            );
          })
        ) : (
          <ul role="list" className="space-y-1">
            <li>
              <NavLink
                to="/servers"
                onClick={() => onNavigate?.()}
                className={({ isActive }) =>
                  classNames(
                    isActive
                      ? 'bg-accent-soft text-accent-ink border-accent-border font-semibold'
                      : 'text-ink-secondary hover:text-ink hover:bg-hover border-transparent font-medium',
                    'wlm-pressable group flex items-center gap-x-2.5 rounded-xl border px-3 py-2.5 text-sm'
                  )
                }
              >
                <ServerStackIcon className="h-[18px] w-[18px] shrink-0" aria-hidden="true" />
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
                        ? 'bg-ochre-bg text-ochre-ink border-ochre-border font-semibold'
                        : 'text-ink-secondary hover:text-ink hover:bg-hover border-transparent font-medium',
                      'wlm-pressable group flex items-center gap-x-2.5 rounded-xl border px-3 py-2.5 text-sm'
                    )
                  }
                >
                  <GlobeAltIcon className="h-[18px] w-[18px] shrink-0" aria-hidden="true" />
                  Networks &amp; Servers
                </NavLink>
              </li>
            )}
          </ul>
        )}
      </nav>

      {/* Quiet Footer */}
      <div className="pt-3 mt-2 border-t border-line space-y-1 shrink-0">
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
              className="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-ink-muted hover:text-ink hover:bg-hover transition-colors"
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
                className="flex items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-ochre-ink hover:bg-hover transition-colors"
              >
                <GlobeAltIcon className="h-4 w-4 shrink-0" />
                Owner: Networks
              </NavLink>
            )}
          </div>
        )}
        <p className="px-2.5 pt-1 text-[11px] text-ink-muted leading-snug">
          Each page has an optional <span className="text-accent-ink font-medium">Page Guide</span> button when you want tips.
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
  onOpenQuickJump,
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
          onOpenQuickJump={onOpenQuickJump}
        />
      </div>
      {mobileOpen && (
        <div
          className="fixed inset-0 z-50 flex md:hidden"
          role="dialog"
          aria-modal="true"
          aria-label="Navigation menu"
        >
          <div
            className="wlm-scrim-enter fixed inset-0"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={onClose}
            aria-hidden="true"
          />
          <div className="wlm-drawer-left relative z-50 flex">
            <SidebarContent
              user={user}
              guildId={guildId}
              guildName={guildName}
              activeGuild={activeGuild}
              connectedGuilds={connectedGuilds}
              isBotOwner={isBotOwner}
              onNavigate={onClose}
              onBeforeNavigate={onBeforeNavigate}
              onOpenQuickJump={onOpenQuickJump}
            />
          </div>
        </div>
      )}
    </>
  );
}

export default Sidebar;
