import React, { useEffect, useRef, useState } from 'react';
import {
  AdjustmentsHorizontalIcon,
  ComputerDesktopIcon,
  MoonIcon,
  PauseCircleIcon,
  SparklesIcon,
  SunIcon,
  ViewColumnsIcon,
} from '@heroicons/react/24/outline';
import { usePreferences } from '../context/PreferencesContext';

const THEME_OPTIONS = [
  { id: 'system', label: 'Auto', icon: ComputerDesktopIcon },
  { id: 'light', label: 'Light', icon: SunIcon },
  { id: 'dark', label: 'Dark', icon: MoonIcon },
];

/**
 * Compact sensory comfort and appearance controls:
 * - Quick Warm Light / Calm Dark toggle button
 * - Display Comfort popover for Theme (Auto/Light/Dark), Calm Motion, and Spacing Density
 */
export default function ComfortControls({ compact = false, align = 'right' }) {
  const {
    themePreference,
    resolvedTheme,
    setThemePreference,
    isCalmMotion,
    systemPrefersReducedMotion,
    toggleCalmMotion,
    density,
    setDensity,
  } = usePreferences();

  const [open, setOpen] = useState(false);
  const rootRef = useRef(null);

  useEffect(() => {
    if (!open) return undefined;
    const onPointerDown = (e) => {
      if (rootRef.current && !rootRef.current.contains(e.target)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  const activeThemeIdx = Math.max(
    0,
    THEME_OPTIONS.findIndex((opt) => opt.id === themePreference)
  );

  const quickFlipTheme = () => {
    setThemePreference(resolvedTheme === 'dark' ? 'light' : 'dark');
  };

  return (
    <div ref={rootRef} className="relative inline-flex items-center gap-1.5">
      {/* Direct 1-click Warm Light / Calm Dark switch */}
      <button
        type="button"
        onClick={quickFlipTheme}
        className="wlm-pressable inline-flex items-center justify-center gap-1.5 rounded-lg border border-line bg-inset hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5 text-xs font-medium"
        title={
          resolvedTheme === 'dark'
            ? 'Switch to Warm Light mode'
            : 'Switch to Calm Dark mode'
        }
        aria-label={
          resolvedTheme === 'dark'
            ? 'Switch to Warm Light mode'
            : 'Switch to Calm Dark mode'
        }
      >
        {resolvedTheme === 'dark' ? (
          <SunIcon className="h-4 w-4 shrink-0 text-ochre-ink" aria-hidden="true" />
        ) : (
          <MoonIcon className="h-4 w-4 shrink-0 text-accent-ink" aria-hidden="true" />
        )}
        {!compact && (
          <span className="hidden lg:inline">
            {resolvedTheme === 'dark' ? 'Light' : 'Dark'}
          </span>
        )}
      </button>

      {/* Sensory Comfort popover trigger */}
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label="Display and sensory comfort settings"
        title="Display, motion, and spacing comfort"
        className={`wlm-pressable inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium ${
          open || isCalmMotion || density === 'compact'
            ? 'border-accent-border bg-accent-soft text-accent-ink'
            : 'border-line bg-inset hover:bg-hover text-ink-secondary hover:text-ink'
        }`}
      >
        <AdjustmentsHorizontalIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
        {!compact && <span className="hidden sm:inline">Comfort</span>}
      </button>

      {open && (
        <div
          role="dialog"
          aria-label="Display and sensory comfort settings"
          className={`wlm-popover wlm-popover-enter absolute top-full mt-2 z-50 w-76 max-w-[calc(100vw-2rem)] rounded-2xl p-4 space-y-4 ${
            align === 'left' ? 'left-0' : 'right-0'
          }`}
        >
          <div>
            <p className="text-sm font-semibold text-ink">Display &amp; Comfort</p>
            <p className="text-xs text-ink-muted mt-0.5 leading-snug">
              Saved on this device for both staff pages and member portals.
            </p>
          </div>

          {/* Theme segmented control with sliding pill */}
          <div className="space-y-1.5">
            <span className="text-xs font-semibold text-ink-secondary">Appearance</span>
            <div
              role="radiogroup"
              aria-label="Color theme"
              className="relative grid grid-cols-3 rounded-xl bg-inset border border-line p-1"
            >
              <span
                aria-hidden="true"
                className="pointer-events-none absolute top-1 bottom-1 left-1 w-[calc((100%-0.5rem)/3)] rounded-lg bg-card border border-line shadow-xs transition-transform duration-200"
                style={{
                  transform: `translateX(${activeThemeIdx * 100}%)`,
                  transitionTimingFunction: 'var(--ease-out-quart)',
                }}
              />
              {THEME_OPTIONS.map((opt) => {
                const Icon = opt.icon;
                const active = themePreference === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    onClick={() => setThemePreference(opt.id)}
                    className={`relative z-10 inline-flex items-center justify-center gap-1.5 py-1.5 rounded-lg text-xs font-medium transition-colors ${
                      active ? 'text-ink' : 'text-ink-muted hover:text-ink'
                    }`}
                  >
                    <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                    <span>{opt.label}</span>
                  </button>
                );
              })}
            </div>
          </div>

          {/* Calm Motion toggle */}
          <div className="flex items-start justify-between gap-3 pt-1 border-t border-line">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5">
                {isCalmMotion ? (
                  <PauseCircleIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                ) : (
                  <SparklesIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                )}
                <span className="text-xs font-semibold text-ink">Calm Motion</span>
              </div>
              <p className="text-[11px] text-ink-muted mt-0.5 leading-snug">
                Replaces sliding movement with quiet fades while keeping focus and loading cues.
                {systemPrefersReducedMotion ? ' (Matches your system setting.)' : ''}
              </p>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={isCalmMotion}
              onClick={toggleCalmMotion}
              className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full border transition-colors mt-0.5 ${
                isCalmMotion
                  ? 'bg-accent border-accent'
                  : 'bg-inset border-line-strong'
              }`}
            >
              <span className="sr-only">Toggle Calm Motion</span>
              <span
                aria-hidden="true"
                className={`inline-block h-4 w-4 rounded-full transition-transform duration-200 ${
                  isCalmMotion
                    ? 'translate-x-5.5 bg-on-accent'
                    : 'translate-x-1 bg-ink-secondary'
                }`}
                style={{ transitionTimingFunction: 'var(--ease-out-quart)' }}
              />
            </button>
          </div>

          {/* Spacing density toggle */}
          <div className="space-y-1.5 pt-1 border-t border-line">
            <div className="flex items-center gap-1.5">
              <ViewColumnsIcon className="h-4 w-4 text-ink-muted shrink-0" aria-hidden="true" />
              <span className="text-xs font-semibold text-ink-secondary">Spacing Density</span>
            </div>
            <div
              role="radiogroup"
              aria-label="Spacing density"
              className="grid grid-cols-2 gap-1.5"
            >
              {[
                { id: 'comfortable', label: 'Comfortable', hint: 'More breathing room' },
                { id: 'compact', label: 'Compact', hint: 'Fit more rows' },
              ].map((opt) => {
                const active = density === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    onClick={() => setDensity(opt.id)}
                    className={`wlm-pressable rounded-xl border px-2.5 py-2 text-left ${
                      active
                        ? 'border-accent-border bg-accent-soft text-accent-ink'
                        : 'border-line bg-inset hover:bg-hover text-ink-secondary'
                    }`}
                  >
                    <p className="text-xs font-semibold">{opt.label}</p>
                    <p className="text-[11px] opacity-80 mt-0.5">{opt.hint}</p>
                  </button>
                );
              })}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
