import React from 'react';
import { Link } from 'react-router-dom';
import {
  HeartIcon,
  IdentificationIcon,
  LockClosedIcon,
  ScaleIcon,
} from '@heroicons/react/24/outline';
import { BrandBadge } from './BrandLogo';
import ComfortControls from './ComfortControls';
import { withGuildQuery } from '../api';

const PORTAL_TABS = [
  { id: 'profile', label: 'Profile', path: '/profile', icon: IdentificationIcon },
  { id: 'privacy', label: 'Privacy', path: '/privacy', icon: LockClosedIcon },
  { id: 'appeals', label: 'Appeals', path: '/appeals', icon: ScaleIcon },
  { id: 'donate', label: 'Supporter', path: '/donate', icon: HeartIcon },
];

/**
 * Unified top orientation bar for all Member Self-Service Portals.
 * Includes theme-aware branding, clear portal navigation, and Comfort Controls
 * (Warm Light / Calm Dark, Calm Motion, Spacing Density).
 */
export default function MemberPortalHeader({ activePortal, selectedGuildId = null }) {
  return (
    <header className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3 pb-3.5 border-b border-line">
        <Link
          to="/"
          className="inline-flex items-center gap-2.5 text-ink hover:text-accent-ink transition-colors"
        >
          <BrandBadge size="sm" />
          <div className="leading-tight">
            <span className="text-sm font-bold tracking-tight block">
              Wanna Learn More Network
            </span>
            <span className="text-[11px] text-ink-muted block">Member Self-Service</span>
          </div>
        </Link>

        <div className="flex items-center gap-2.5">
          <ComfortControls />
          <Link
            to="/"
            className="wlm-pressable text-xs font-medium rounded-lg border border-line bg-inset hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5"
          >
            Staff Console
          </Link>
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-3">
        <nav aria-label="Member portals" className="flex flex-wrap items-center gap-1.5">
          {PORTAL_TABS.map((tab) => {
            const Icon = tab.icon;
            const active = activePortal === tab.id;
            return (
              <Link
                key={tab.id}
                to={withGuildQuery(tab.path, selectedGuildId)}
                aria-current={active ? 'page' : undefined}
                className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold border ${
                  active
                    ? 'bg-accent-soft text-accent-ink border-accent-border'
                    : 'bg-card hover:bg-hover text-ink-secondary hover:text-ink border-line'
                }`}
              >
                <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{tab.label}</span>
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
