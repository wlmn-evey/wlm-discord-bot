import React, { useCallback, useEffect, useMemo, useState } from 'react';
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
  if (typeof window === 'undefined' || !window.matchMedia) return true;
  return window.matchMedia('(prefers-color-scheme: dark)').matches;
}

function getSystemReducedMotion() {
  if (typeof window === 'undefined' || !window.matchMedia) return false;
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

export function PreferencesProvider({ children }) {
  const [themePreference, setThemePreferenceState] = useState(() =>
    readStored(THEME_KEY, ['system', 'light', 'dark'], 'system')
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
    const root = document.documentElement;
    root.dataset.theme = resolvedTheme;
    root.style.colorScheme = resolvedTheme;
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      meta.setAttribute('content', resolvedTheme === 'light' ? '#f6f4ef' : '#161b1d');
    }
  }, [resolvedTheme]);

  useEffect(() => {
    document.documentElement.dataset.motion = resolvedMotion;
  }, [resolvedMotion]);

  useEffect(() => {
    document.documentElement.dataset.density = density;
  }, [density]);

  const setThemePreference = useCallback((next) => {
    const safe = ['system', 'light', 'dark'].includes(next) ? next : 'system';
    setThemePreferenceState(safe);
    writeStored(THEME_KEY, safe);
  }, []);

  const cycleTheme = useCallback(() => {
    setThemePreferenceState((prev) => {
      const next = prev === 'light' ? 'dark' : prev === 'dark' ? 'system' : 'light';
      writeStored(THEME_KEY, next);
      return next;
    });
  }, []);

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

  return <PreferencesContext.Provider value={value}>{children}</PreferencesContext.Provider>;
}
