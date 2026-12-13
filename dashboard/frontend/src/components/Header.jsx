import React, { Suspense, lazy, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  Bars3Icon,
  ChevronRightIcon,
  ComputerDesktopIcon,
  ExclamationCircleIcon,
  GlobeAltIcon,
  MagnifyingGlassIcon,
} from '@heroicons/react/24/outline';
import { BrandBadge } from './BrandLogo';
import ComfortControls from './ComfortControls';

const MySessionsModal = lazy(() => import('./MySessionsModal'));

function primaryRoleBadge(capabilities, isBotOwner) {
  if (isBotOwner) {
    return {
      label: 'Bot Owner',
      cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (!capabilities) return null;
  if (capabilities.is_admin) {
    return {
      label: 'Admin',
      cls: 'bg-accent-soft text-accent-ink border-accent-border',
    };
  }
  if (capabilities.is_moderator) {
    return {
      label: 'Moderator',
      cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (capabilities.is_welcome_wagon) {
    return {
      label: 'Welcome Team',
      cls: 'bg-sage-bg text-sage-ink border-sage-border',
    };
  }
  return null;
}

function Header({
  status,
  user,
  activeGuild,
  currentSection,
  currentGroup,
  onLogout,
  onSignedOutEverywhere,
  onOpenMenu,
  onOpenQuickJump,
  onOpenSessions,
}) {
  const [localSessionsOpen, setLocalSessionsOpen] = useState(false);
  const handleOpenSessions = onOpenSessions || (() => setLocalSessionsOpen(true));
  const isOnline = Boolean(status?.logged_in);
  const badge = primaryRoleBadge(
    activeGuild?.capabilities || user?.capabilities,
    user?.is_bot_owner
  );

  return (
    <>
      <header className="bg-card/88 backdrop-blur-md border-b border-line text-ink px-2 sm:px-4 md:px-6 py-2 flex items-center justify-between gap-1.5 sm:gap-3 shrink-0 z-40">
        {/* Left: Orientation breadcrumb + breathing bot status */}
        <div className="flex items-center gap-1 sm:gap-2.5 min-w-0">
          <button
            type="button"
            onClick={onOpenMenu}
            className="wlm-pressable md:hidden min-h-10 min-w-10 grid place-items-center text-ink-secondary hover:text-ink p-1.5 rounded-lg hover:bg-hover"
            aria-label="Open navigation menu"
          >
            <Bars3Icon className="h-5 w-5" />
          </button>
          <BrandBadge size="sm" className="max-sm:!hidden md:hidden" />

          <nav aria-label="Current location" className="flex items-center gap-1.5 min-w-0">
            <span className="font-display text-sm font-bold text-ink truncate max-w-[125px] sm:max-w-[220px]">
              {activeGuild ? activeGuild.name : 'Staff Console'}
            </span>
            {currentSection && (
              <>
                <ChevronRightIcon
                  className="h-3.5 w-3.5 text-ink-muted shrink-0 hidden sm:block"
                  aria-hidden="true"
                />
                {currentGroup && (
                  <span className="hidden xl:inline text-xs text-ink-muted shrink-0">
                    {currentGroup} /
                  </span>
                )}
                <AnimatePresence mode="wait" initial={false}>
                  <motion.span
                    key={currentSection}
                    initial={{ opacity: 0, y: 4 }}
                    animate={{ opacity: 1, y: 0 }}
                    exit={{ opacity: 0, y: -4 }}
                    transition={{ duration: 0.16, ease: [0.22, 1, 0.36, 1] }}
                    className="hidden sm:inline text-sm font-semibold text-accent-ink truncate"
                  >
                    {currentSection}
                  </motion.span>
                </AnimatePresence>
              </>
            )}
          </nav>

          {activeGuild?.network_name && (
            <span className="hidden 2xl:inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium bg-accent-soft text-accent-ink border border-accent-border shrink-0">
              <GlobeAltIcon className="h-3 w-3" aria-hidden="true" />
              {activeGuild.network_name}
            </span>
          )}

          <span
            className={`hidden lg:inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs font-medium border shrink-0 max-w-44 ${
              isOnline
                ? 'bg-sage-bg text-sage-ink border-sage-border'
                : 'bg-clay-bg text-clay-ink border-clay-border'
            }`}
            title={isOnline ? `Connected as ${status?.bot_tag || 'Bot'}` : 'Bot offline'}
          >
            {isOnline ? (
              <span
                className="wlm-status-dot h-2 w-2 rounded-full bg-sage-fill shrink-0"
                aria-hidden="true"
              />
            ) : (
              <ExclamationCircleIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            )}
            <span className="truncate">{isOnline ? status?.bot_tag || 'Online' : 'Offline'}</span>
          </span>
        </div>

        {/* Right: Quick Jump, Comfort Controls, and Account */}
        <div className="flex items-center gap-1 sm:gap-2 shrink-0">
          {onOpenQuickJump && (
            <button
              type="button"
              onClick={onOpenQuickJump}
              className="wlm-pressable md:hidden inline-flex items-center justify-center min-h-[40px] min-w-[40px] rounded-xl border border-line bg-card hover:bg-hover text-ink-secondary hover:text-ink p-2"
              aria-label="Quick jump to page"
              title="Quick jump"
            >
              <MagnifyingGlassIcon className="h-4 w-4" aria-hidden="true" />
            </button>
          )}

          <ComfortControls hideQuickThemeOnMobile />

          {user && (
            <div className="flex items-center gap-1 sm:gap-2 sm:pl-2 sm:border-l border-line">
              {badge && (
                <span
                  className={`hidden xl:inline-flex px-2 py-0.5 rounded-full text-[11px] font-medium border ${badge.cls}`}
                >
                  {badge.label}
                </span>
              )}
              {user.avatar_url && (
                <img
                  src={user.avatar_url}
                  alt={user.display_name}
                  className="hidden sm:block h-7 w-7 rounded-full border border-line object-cover"
                />
              )}
              <span className="hidden lg:inline text-xs text-ink font-medium max-w-[120px] truncate">
                {user.display_name}
              </span>
              {status?.auth_required && (
                <>
                  <button
                    type="button"
                    onClick={handleOpenSessions}
                    className="wlm-pressable inline-flex min-h-10 min-w-10 justify-center items-center gap-1 text-xs rounded-xl border border-line bg-card hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5 font-medium"
                    title="Manage your signed-in browsers"
                    aria-label="Manage your signed-in browsers"
                  >
                    <ComputerDesktopIcon className="h-4 w-4" aria-hidden="true" />
                    <span className="hidden xl:inline">Sessions</span>
                  </button>
                  <button
                    type="button"
                    onClick={onLogout}
                    className="wlm-pressable min-h-10 text-xs rounded-xl border border-line bg-card hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5 font-medium whitespace-nowrap"
                  >
                    Sign Out
                  </button>
                </>
              )}
            </div>
          )}
        </div>
      </header>

      {!onOpenSessions && (
        <Suspense fallback={null}>
          <MySessionsModal
            open={localSessionsOpen}
            onClose={() => setLocalSessionsOpen(false)}
            onSignedOutEverywhere={onSignedOutEverywhere}
          />
        </Suspense>
      )}
    </>
  );
}

export default Header;
