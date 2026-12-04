import { createContext, useContext } from 'react';

export const PreferencesContext = createContext({
  themePreference: 'system',
  resolvedTheme: 'dark',
  setThemePreference: () => {},
  cycleTheme: () => {},
  motionPreference: 'system',
  resolvedMotion: 'full',
  isCalmMotion: false,
  systemPrefersReducedMotion: false,
  setMotionPreference: () => {},
  toggleCalmMotion: () => {},
  density: 'comfortable',
  setDensity: () => {},
  toggleDensity: () => {},
});

export function usePreferences() {
  return useContext(PreferencesContext);
}
