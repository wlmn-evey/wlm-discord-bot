import React, { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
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
import { handleRovingKeyDown } from '../utils/a11y';
import { useModalEscape } from './modalStack';

const THEME_OPTIONS = [
  { id: 'light', label: 'Light', icon: SunIcon },
  { id: 'dark', label: 'Dark', icon: MoonIcon },
  { id: 'system', label: 'Auto', icon: ComputerDesktopIcon },
];

const DENSITY_OPTIONS = [
  { id: 'comfortable', label: 'Comfortable', hint: 'More breathing room' },
  { id: 'compact', label: 'Compact', hint: 'Fit more rows' },
];

const SPRING_SNAPPY = { type: 'spring', stiffness: 460, damping: 34, mass: 0.7 };

/**
 * Compact sensory comfort and appearance controls:
 * - 1-click circular View-Transition Light / Dark switch with animated icon swap
 * - Spring popover for Theme (Light/Dark/Auto), Calm Motion, and Spacing Density
 */
export default function ComfortControls({ compact = false, align = 'right', hideQuickThemeOnMobile = false }) {
  const {
    themePreference,
    resolvedTheme,
    transitionTheme,
    isCalmMotion,
    systemPrefersReducedMotion,
    toggleCalmMotion,
    density,
    setDensity,
  } = usePreferences();

  const [open, setOpen] = useState(false);
  const rootRef = useRef(null);
  const triggerRef = useRef(null);
  const popoverRef = useRef(null);
  const themeRadioRefs = useRef([]);
  const densityRadioRefs = useRef([]);

  const closeAndRestoreFocus = () => {
    setOpen(false);
    window.requestAnimationFrame(() => {
      triggerRef.current?.focus();
    });
  };

  useModalEscape(open, closeAndRestoreFocus, false);

  // The trigger can sit well away from the viewport edge in both headers.
  useLayoutEffect(() => {
    if (!open) return undefined;
    const positionPanel = () => {
      const panel = popoverRef.current;
      const anchor = rootRef.current?.getBoundingClientRect();
      if (!panel || !anchor) return;
      const gutter = 12;
      const gap = 8;
      const width = document.documentElement.clientWidth || window.innerWidth;
      const x = align === 'left' ? anchor.left : anchor.right - panel.offsetWidth;
      const left = Math.max(gutter, Math.min(x, width - gutter - panel.offsetWidth));
      const below = window.innerHeight - anchor.bottom - gap - gutter;
      const above = anchor.top - gap - gutter;
      const flip = above > below && below < panel.scrollHeight;
      panel.style.left = (left - anchor.left) + 'px';
      panel.style.maxHeight = Math.max(0, flip ? above : below) + 'px';
      panel.style.top = flip ? 'auto' : 'calc(100% + 8px)';
      panel.style.bottom = flip ? 'calc(100% + 8px)' : 'auto';
    };
    positionPanel();
    window.addEventListener('resize', positionPanel);
    window.addEventListener('scroll', positionPanel, true);
    return () => {
      window.removeEventListener('resize', positionPanel);
      window.removeEventListener('scroll', positionPanel, true);
    };
  }, [open, align, density]);

  useEffect(() => {
    if (!open) return undefined;
    const onPointerDown = (e) => {
      if (rootRef.current && !rootRef.current.contains(e.target)) {
        setOpen(false);
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    const activeThemeIdx = Math.max(
      0,
      THEME_OPTIONS.findIndex((opt) => opt.id === themePreference)
    );
    const frameId = window.requestAnimationFrame(() => {
      const targetEl = themeRadioRefs.current[activeThemeIdx] || popoverRef.current;
      targetEl?.focus();
    });
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      window.cancelAnimationFrame(frameId);
    };
  }, [open, themePreference]);

  const handleContainerBlur = (e) => {
    if (!open) return;
    if (e.relatedTarget instanceof Node && rootRef.current?.contains(e.relatedTarget)) {
      return;
    }
    if (e.relatedTarget !== null) {
      setOpen(false);
    }
  };

  const quickFlipTheme = (e) => {
    transitionTheme(resolvedTheme === 'dark' ? 'light' : 'dark', e);
  };

  return (
    <div
      ref={rootRef}
      onBlur={handleContainerBlur}
      className="relative inline-flex items-center gap-1.5"
    >
      {/* Direct 1-click circular View-Transition Light / Dark toggle */}
      <button
        type="button"
        onClick={quickFlipTheme}
        className={(hideQuickThemeOnMobile ? 'hidden sm:inline-flex ' : 'inline-flex ') +
          'wlm-pressable min-h-10 min-w-10 items-center justify-center gap-1.5 rounded-xl border border-line bg-card hover:bg-hover text-ink-secondary hover:text-ink px-2.5 py-1.5 text-xs font-medium shadow-2xs'}
        title={
          resolvedTheme === 'dark'
            ? 'Switch to Light mode'
            : 'Switch to Dark mode'
        }
        aria-label={
          resolvedTheme === 'dark'
            ? 'Switch to Light mode'
            : 'Switch to Dark mode'
        }
      >
        <span className="relative h-4 w-4 inline-flex items-center justify-center">
          <AnimatePresence mode="wait" initial={false}>
            {resolvedTheme === 'dark' ? (
              <motion.span
                key="sun"
                initial={{ opacity: 0, rotate: -45, scale: 0.7 }}
                animate={{ opacity: 1, rotate: 0, scale: 1 }}
                exit={{ opacity: 0, rotate: 45, scale: 0.7 }}
                transition={{ duration: isCalmMotion ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
                className="inline-flex"
              >
                <SunIcon className="h-4 w-4 text-ochre-ink" aria-hidden="true" />
              </motion.span>
            ) : (
              <motion.span
                key="moon"
                initial={{ opacity: 0, rotate: 45, scale: 0.7 }}
                animate={{ opacity: 1, rotate: 0, scale: 1 }}
                exit={{ opacity: 0, rotate: -45, scale: 0.7 }}
                transition={{ duration: isCalmMotion ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
                className="inline-flex"
              >
                <MoonIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
              </motion.span>
            )}
          </AnimatePresence>
        </span>
        {!compact && (
          <span className="hidden lg:inline">
            {resolvedTheme === 'dark' ? 'Light' : 'Dark'}
          </span>
        )}
      </button>

      {/* Sensory Comfort popover trigger */}
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label="Display and sensory comfort settings"
        title="Display, motion, and spacing comfort"
        className={`wlm-pressable inline-flex min-h-10 min-w-10 items-center justify-center gap-1.5 rounded-xl border px-2.5 py-1.5 text-xs font-medium shadow-2xs ${
          open || isCalmMotion || density === 'compact'
            ? 'border-accent-border bg-accent-soft text-accent-ink'
            : 'border-line bg-card hover:bg-hover text-ink-secondary hover:text-ink'
        }`}
      >
        <AdjustmentsHorizontalIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
        {!compact && <span className="hidden sm:inline">Comfort</span>}
      </button>

      <AnimatePresence>
        {open && (
          <motion.div
            ref={popoverRef}
            tabIndex={-1}
            role="dialog"
            aria-label="Display and sensory comfort settings"
            initial={isCalmMotion ? false : { opacity: 0, y: -6, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: -4, scale: 0.98 }}
            transition={{ duration: isCalmMotion ? 0 : 0.2, ease: [0.22, 1, 0.36, 1] }}
            className={`wlm-popover absolute overflow-y-auto overscroll-contain z-50 w-76 max-w-[calc(100vw-2rem)] rounded-2xl p-4 space-y-4 focus:outline-none ${
              align === 'left' ? 'origin-top-left' : 'origin-top-right'
            }`}
          >
            <div>
              <p className="font-display text-sm font-bold text-ink">Display &amp; Comfort</p>
              <p className="text-xs text-ink-muted mt-0.5 leading-snug">
                Saved on this device for both staff pages and member portals.
              </p>
            </div>

            {/* Appearance segmented control with spring-gliding pill */}
            <div className="space-y-1.5">
              <span className="text-xs font-semibold text-ink-secondary">Appearance</span>
              <div
                role="radiogroup"
                aria-label="Color theme"
                className="grid grid-cols-3 gap-0.5 rounded-xl bg-inset border border-line p-1"
              >
                {THEME_OPTIONS.map((opt, idx) => {
                  const Icon = opt.icon;
                  const active = themePreference === opt.id;
                  return (
                    <button
                      key={opt.id}
                      ref={(el) => {
                        themeRadioRefs.current[idx] = el;
                      }}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      tabIndex={active ? 0 : -1}
                      onKeyDown={(e) =>
                        handleRovingKeyDown(
                          e,
                          THEME_OPTIONS,
                          idx,
                          (nextOpt, ev) => transitionTheme(nextOpt.id, ev),
                          themeRadioRefs,
                          { vertical: true }
                        )
                      }
                      onClick={(e) => transitionTheme(opt.id, e)}
                      className={`relative inline-flex items-center justify-center gap-1.5 py-2 rounded-lg text-xs font-medium transition-colors ${
                        active ? 'text-ink' : 'text-ink-muted hover:text-ink'
                      }`}
                    >
                      {active && (
                        <motion.span
                          layoutId="wlm-comfort-theme-pill"
                          transition={isCalmMotion ? { duration: 0 } : SPRING_SNAPPY}
                          className="absolute inset-0 rounded-lg bg-card border border-line shadow-xs"
                          aria-hidden="true"
                        />
                      )}
                      <span className="relative z-10 inline-flex items-center gap-1.5">
                        <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>{opt.label}</span>
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Calm Motion toggle with spring switch */}
            <div className="flex items-start justify-between gap-3 pt-2 border-t border-line">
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
                  Turns off background motion and page transitions while keeping clear focus rings
                  and loading indicators.
                  {systemPrefersReducedMotion ? ' (Matches system setting.)' : ''}
                </p>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={isCalmMotion}
                onClick={toggleCalmMotion}
                className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full border p-0.5 transition-colors mt-0.5 ${
                  isCalmMotion
                    ? 'bg-accent border-accent justify-end'
                    : 'bg-inset border-line-strong justify-start'
                }`}
              >
                <span className="sr-only">Toggle Calm Motion</span>
                <motion.span
                  layout
                  transition={isCalmMotion ? { duration: 0 } : SPRING_SNAPPY}
                  aria-hidden="true"
                  className={`inline-block h-4 w-4 rounded-full ${
                    isCalmMotion ? 'bg-on-accent' : 'bg-ink-secondary'
                  }`}
                />
              </button>
            </div>

            {/* Spacing density toggle */}
            <div className="space-y-1.5 pt-2 border-t border-line">
              <div className="flex items-center gap-1.5">
                <ViewColumnsIcon className="h-4 w-4 text-ink-muted shrink-0" aria-hidden="true" />
                <span className="text-xs font-semibold text-ink-secondary">Spacing Density</span>
              </div>
              <div
                role="radiogroup"
                aria-label="Spacing density"
                className="grid grid-cols-2 gap-1.5"
              >
                {DENSITY_OPTIONS.map((opt, idx) => {
                  const active = density === opt.id;
                  return (
                    <button
                      key={opt.id}
                      ref={(el) => {
                        densityRadioRefs.current[idx] = el;
                      }}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      tabIndex={active ? 0 : -1}
                      onKeyDown={(e) =>
                        handleRovingKeyDown(
                          e,
                          DENSITY_OPTIONS,
                          idx,
                          (nextOpt) => setDensity(nextOpt.id),
                          densityRadioRefs,
                          { vertical: true }
                        )
                      }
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
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
