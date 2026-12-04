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
import MolecularField from './MolecularField';
import { withGuildQuery } from '../api';

const PORTAL_TABS = [
  { id: 'portal', label: 'My Hub', path: '/portal', icon: HomeIcon },
  { id: 'leaderboard', label: 'Leaderboards', path: '/leaderboard', icon: TrophyIcon },
  { id: 'profile', label: 'Profile', path: '/profile', icon: IdentificationIcon },
  { id: 'privacy', label: 'Privacy', path: '/privacy', icon: LockClosedIcon },
  { id: 'appeals', label: 'Appeals', path: '/appeals', icon: ScaleIcon },
  { id: 'donate', label: 'Supporter', path: '/donate', icon: HeartIcon },
];

const TAB_SPRING = { type: 'spring', stiffness: 450, damping: 35, mass: 0.7 };

/**
 * Luminous Sunlit Atelier header bar for all 6 Member Self-Service Portals.
 * Features an interactive WLMN molecular light backdrop, gliding spring tab bar,
 * and integrated Display & Sensory Comfort controls.
 */
export default function MemberPortalHeader({ activePortal, selectedGuildId = null }) {
  return (
    <header className="wlm-surface relative z-30 p-4 sm:p-5 flex flex-col gap-4">
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-0 overflow-hidden rounded-[inherit]"
      >
        <MolecularField density={14} />
        <div
          className="pointer-events-none absolute inset-0 bg-gradient-to-r from-card/85 via-card/45 to-transparent"
        />
      </div>

      <div className="relative z-20 flex flex-wrap items-center justify-between gap-3 pb-3.5 border-b border-line">
        <Link
          to="/"
          className="inline-flex items-center gap-2.5 text-ink hover:text-accent-ink transition-colors"
        >
          <BrandBadge size="sm" />
          <div className="leading-tight">
            <span className="font-display text-sm font-extrabold tracking-tight block">
              Wanna Learn More Network
            </span>
            <span className="text-[11px] text-ink-muted block">Member Self-Service</span>
          </div>
        </Link>

        <div className="flex items-center gap-2">
          <ComfortControls />
          <Link
            to="/"
            className="wlm-pressable text-xs font-medium rounded-xl border border-line bg-card/90 hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5 shadow-2xs"
          >
            Staff Console
          </Link>
        </div>
      </div>

      <div className="relative z-10 flex flex-wrap items-center justify-between gap-3">
        <nav
          aria-label="Member portals"
          className="flex flex-wrap items-center gap-1 rounded-xl bg-inset/80 border border-line p-1"
        >
          {PORTAL_TABS.map((tab) => {
            const Icon = tab.icon;
            const active = activePortal === tab.id;
            return (
              <Link
                key={tab.id}
                to={withGuildQuery(tab.path, selectedGuildId)}
                aria-current={active ? 'page' : undefined}
                className={`relative inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold transition-colors ${
                  active ? 'text-accent-ink' : 'text-ink-secondary hover:text-ink'
                }`}
              >
                {active && (
                  <motion.span
                    layoutId="wlm-member-portal-tab"
                    transition={TAB_SPRING}
                    className="absolute inset-0 rounded-lg bg-card border border-accent-border shadow-2xs"
                    aria-hidden="true"
                  />
                )}
                <span className="relative z-10 inline-flex items-center gap-1.5">
                  <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>{tab.label}</span>
                </span>
              </Link>
            );
          })}
        </nav>

        <div className="flex items-center gap-3 text-xs text-ink-muted">
          <Link
            to="/legal/privacy"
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
