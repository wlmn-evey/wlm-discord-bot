import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { flushSync } from 'react-dom';
import { MotionConfig } from 'motion/react';
import { PreferencesContext } from './PreferencesContext';

const THEME_KEY = 'wlm_theme';
const MOTION_KEY = 'wlm_motion';
const DENSITY_KEY = 'wlm_density';

function readStored(key, allowed, fallback) {
  try {
    const val = window.localStorage.getItem(key);
    return val && allowed.includes(val) ? val : fallback;
  } catch {
    return fallback;
  }
}

function writeStored(key, value) {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Ignore private browsing quota errors
  }
}

function getSystemDark() {
  if (typeof window === 'undefined' || !window.matchMedia) return false;
  return window.matchMedia('(prefers-color-scheme: dark)').matches;
}

function getSystemReducedMotion() {
  if (typeof window === 'undefined' || !window.matchMedia) return false;
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

function applyThemeToDom(resolvedTheme) {
  const root = document.documentElement;
  root.dataset.theme = resolvedTheme;
  root.style.colorScheme = resolvedTheme;
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) {
    meta.setAttribute('content', resolvedTheme === 'light' ? '#fafaf7' : '#12181b');
  }
}

export function PreferencesProvider({ children }) {
  // Default first-time visitors to airy Sunlit Light Mode.
  const [themePreference, setThemePreferenceState] = useState(() =>
    readStored(THEME_KEY, ['system', 'light', 'dark'], 'light')
  );
  const [motionPreference, setMotionPreferenceState] = useState(() =>
    readStored(MOTION_KEY, ['system', 'full', 'calm'], 'system')
  );
  const [density, setDensityState] = useState(() =>
    readStored(DENSITY_KEY, ['comfortable', 'compact'], 'comfortable')
  );

  const [systemDark, setSystemDark] = useState(getSystemDark);
  const [systemPrefersReducedMotion, setSystemPrefersReducedMotion] = useState(
    getSystemReducedMotion
  );

  useEffect(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return undefined;
    const darkMedia = window.matchMedia('(prefers-color-scheme: dark)');
    const motionMedia = window.matchMedia('(prefers-reduced-motion: reduce)');

    const onDarkChange = (e) => setSystemDark(e.matches);
    const onMotionChange = (e) => setSystemPrefersReducedMotion(e.matches);

    darkMedia.addEventListener?.('change', onDarkChange);
    motionMedia.addEventListener?.('change', onMotionChange);
    return () => {
      darkMedia.removeEventListener?.('change', onDarkChange);
      motionMedia.removeEventListener?.('change', onMotionChange);
    };
  }, []);

  const resolvedTheme =
    themePreference === 'light' || themePreference === 'dark'
      ? themePreference
      : systemDark
        ? 'dark'
        : 'light';

  const resolvedMotion =
    motionPreference === 'calm' || motionPreference === 'full'
      ? motionPreference
      : systemPrefersReducedMotion
        ? 'calm'
        : 'full';

  const isCalmMotion = resolvedMotion === 'calm';

  useEffect(() => {
    applyThemeToDom(resolvedTheme);
  }, [resolvedTheme]);

  useEffect(() => {
    document.documentElement.dataset.motion = resolvedMotion;
  }, [resolvedMotion]);

  useEffect(() => {
    document.documentElement.dataset.density = density;
  }, [density]);

  const setThemePreference = useCallback((next) => {
    const safe = ['system', 'light', 'dark'].includes(next) ? next : 'light';
    setThemePreferenceState(safe);
    writeStored(THEME_KEY, safe);
  }, []);

  /**
   * Circular View-Transition sunlight/moonlight wipe radiating from the clicked control.
   * Degrades cleanly to an instant switch under Calm Motion or browsers without View Transitions.
   */
  const transitionTheme = useCallback(
    (next, event = null) => {
      const safe = ['system', 'light', 'dark'].includes(next) ? next : 'light';
      const nextResolved =
        safe === 'light' || safe === 'dark' ? safe : systemDark ? 'dark' : 'light';

      const canAnimate =
        !isCalmMotion &&
        typeof document !== 'undefined' &&
        typeof document.startViewTransition === 'function' &&
        nextResolved !== resolvedTheme;

      if (!canAnimate) {
        setThemePreferenceState(safe);
        writeStored(THEME_KEY, safe);
        return;
      }

      let x = window.innerWidth - 80;
      let y = 28;
      if (event) {
        if (typeof event.clientX === 'number' && event.clientX > 0) {
          x = event.clientX;
          y = event.clientY;
        } else if (event.currentTarget && typeof event.currentTarget.getBoundingClientRect === 'function') {
          const rect = event.currentTarget.getBoundingClientRect();
          x = rect.left + rect.width / 2;
          y = rect.top + rect.height / 2;
        }
      }

      const endRadius = Math.hypot(
        Math.max(x, window.innerWidth - x),
        Math.max(y, window.innerHeight - y)
      );

      document.documentElement.classList.add('wlm-theme-transitioning');
      const vt = document.startViewTransition(() => {
        flushSync(() => {
          setThemePreferenceState(safe);
          writeStored(THEME_KEY, safe);
        });
        applyThemeToDom(nextResolved);
      });

      vt.ready
        .then(() => {
          document.documentElement.animate(
            {
              clipPath: [
                `circle(0px at ${x}px ${y}px)`,
                `circle(${endRadius}px at ${x}px ${y}px)`,
              ],
            },
            {
              duration: 460,
              easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
              pseudoElement: '::view-transition-new(root)',
            }
          );
        })
        .catch(() => {
          // Ignore aborted transitions when rapidly toggled
        });

      vt.finished
        .catch(() => {
          // Ignore aborted transitions when rapidly toggled
        })
        .finally(() => {
          document.documentElement.classList.remove('wlm-theme-transitioning');
        });
    },
    [isCalmMotion, resolvedTheme, systemDark]
  );

  const cycleTheme = useCallback(
    (event = null) => {
      const next = resolvedTheme === 'light' ? 'dark' : 'light';
      transitionTheme(next, event);
    },
    [resolvedTheme, transitionTheme]
  );

  const setMotionPreference = useCallback((next) => {
    const safe = ['system', 'full', 'calm'].includes(next) ? next : 'system';
    setMotionPreferenceState(safe);
    writeStored(MOTION_KEY, safe);
  }, []);

  const toggleCalmMotion = useCallback(() => {
    setMotionPreferenceState((prev) => {
      const currentlyCalm =
        prev === 'calm' || (prev === 'system' && systemPrefersReducedMotion);
      const next = currentlyCalm ? 'full' : 'calm';
      writeStored(MOTION_KEY, next);
      return next;
    });
  }, [systemPrefersReducedMotion]);

  const setDensity = useCallback((next) => {
    const safe = next === 'compact' ? 'compact' : 'comfortable';
    setDensityState(safe);
    writeStored(DENSITY_KEY, safe);
  }, []);

  const toggleDensity = useCallback(() => {
    setDensityState((prev) => {
      const next = prev === 'compact' ? 'comfortable' : 'compact';
      writeStored(DENSITY_KEY, next);
      return next;
    });
  }, []);

  const value = useMemo(
    () => ({
      themePreference,
      resolvedTheme,
      setThemePreference,
      transitionTheme,
      cycleTheme,
      motionPreference,
      resolvedMotion,
      isCalmMotion,
      systemPrefersReducedMotion,
      setMotionPreference,
      toggleCalmMotion,
      density,
      setDensity,
      toggleDensity,
    }),
    [
      themePreference,
      resolvedTheme,
      setThemePreference,
      transitionTheme,
      cycleTheme,
      motionPreference,
      resolvedMotion,
      isCalmMotion,
      systemPrefersReducedMotion,
      setMotionPreference,
      toggleCalmMotion,
      density,
      setDensity,
      toggleDensity,
    ]
  );

  return (
    <PreferencesContext.Provider value={value}>
      <MotionConfig reducedMotion={isCalmMotion ? 'always' : 'never'}>
        {children}
      </MotionConfig>
    </PreferencesContext.Provider>
  );
}
