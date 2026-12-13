import React from 'react';
import { Link } from 'react-router-dom';
import { motion } from 'motion/react';
import {
  HeartIcon,
  HomeIcon,
  IdentificationIcon,
  LockClosedIcon,
  ScaleIcon,
  TrophyIcon,
} from '@heroicons/react/24/outline';
import { BrandBadge } from './BrandLogo';
import ComfortControls from './ComfortControls';
import { usePreferences } from '../context/PreferencesContext';
import { withGuildQuery } from '../api';

const PORTAL_TABS = [
  { id: 'portal', label: 'My Hub', path: '/portal', icon: HomeIcon },
  { id: 'leaderboard', label: 'Leaderboards', path: '/leaderboard', icon: TrophyIcon },
  { id: 'profile', label: 'Profile', path: '/profile', icon: IdentificationIcon },
  { id: 'privacy', label: 'Privacy', path: '/privacy', icon: LockClosedIcon },
  { id: 'appeals', label: 'Appeals', path: '/appeals', icon: ScaleIcon },
  { id: 'donate', label: 'Supporter', path: '/donate', icon: HeartIcon },
];

const TAB_TRANSITION = { duration: 0.18, ease: [0.22, 1, 0.36, 1] };

/**
 * Flat WLMN Synthesis hairline header bar for all Member Hub & Public pages.
 * Keeps Display & Comfort popovers unclipped (no overflow-hidden on <header>).
 */
export default function MemberPortalHeader({ activePortal, selectedGuildId = null }) {
  const { isCalmMotion, density } = usePreferences();

  return (
    <header className="bg-card border border-line rounded-2xl relative z-30 p-3 sm:p-5 flex flex-col gap-3 sm:gap-4">
      <div className="relative z-20 flex flex-wrap items-center justify-between gap-2 pb-2.5 sm:pb-3.5 border-b border-line">
        <Link
          to={withGuildQuery('/portal', selectedGuildId)}
          className="inline-flex min-w-0 items-center gap-2.5 text-ink hover:text-accent-ink transition-colors"
        >
          <BrandBadge size="sm" />
          <div className="leading-tight">
            <span className="font-atlas text-sm font-extrabold tracking-tight block">
              Wanna Learn More Network
            </span>
            <span className="text-[11px] text-ink-muted block">Member Hub</span>
          </div>
        </Link>

        <div className="flex items-center justify-between gap-2 w-full min-[550px]:w-auto">
          <ComfortControls />
          <Link
            to="/"
            className="wlm-pressable text-xs font-medium rounded-lg border border-line bg-canvas hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5"
          >
            Staff Console
          </Link>
        </div>
      </div>

      <div className="relative z-10 flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
        <nav
          aria-label="Member portals"
          className="grid w-full min-w-0 grid-cols-2 min-[430px]:grid-cols-3 sm:flex sm:w-auto sm:flex-wrap items-stretch gap-1 rounded-xl bg-inset/80 border border-line p-1"
        >
          {PORTAL_TABS.map((tab) => {
            const Icon = tab.icon;
            const active = activePortal === tab.id;
            return (
              <Link
                key={tab.id}
                to={withGuildQuery(tab.path, selectedGuildId)}
                aria-current={active ? 'page' : undefined}
                className={`relative inline-flex min-w-0 items-center justify-center gap-1.5 px-1 sm:px-3 py-1.5 rounded-lg text-xs font-semibold transition-colors ${density === 'compact' ? 'min-h-8' : 'min-h-11'} ${
                  active ? 'text-accent-ink' : 'text-ink-secondary hover:text-ink'
                }`}
              >
                {active &&
                  (isCalmMotion ? (
                    <span
                      className="absolute inset-0 rounded-lg bg-card border border-accent-border"
                      aria-hidden="true"
                    />
                  ) : (
                    <motion.span
                      layoutId="wlm-member-portal-tab"
                      transition={TAB_TRANSITION}
                      className="absolute inset-0 rounded-lg bg-card border border-accent-border"
                      aria-hidden="true"
                    />
                  ))}
                <span className="relative z-10 inline-flex items-center gap-1.5">
                  <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>{tab.label}</span>
                </span>
              </Link>
            );
          })}
        </nav>

        <div className="flex flex-wrap items-center gap-1.5 sm:gap-3 text-xs text-ink-muted [&>a]:inline-flex [&>a]:items-center [&>a]:min-h-8">
          <Link
            to={withGuildQuery('/legal/privacy', selectedGuildId)}
            aria-current={activePortal === 'policy' ? 'page' : undefined}
            className={
              activePortal === 'policy'
                ? 'font-semibold text-accent-ink'
                : 'hover:text-accent-ink transition-colors'
            }
          >
            Privacy Policy
          </Link>
          <span aria-hidden="true">·</span>
          <Link
            to={withGuildQuery('/privacy/request', selectedGuildId)}
            aria-current={activePortal === 'request' ? 'page' : undefined}
            className={
              activePortal === 'request'
                ? 'font-semibold text-accent-ink'
                : 'hover:text-accent-ink transition-colors'
            }
          >
            No-Login Data Request
          </Link>
        </div>
      </div>
    </header>
  );
}
