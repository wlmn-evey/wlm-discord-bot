import { createContext, useContext } from 'react';

export const PreferencesContext = createContext({
  themePreference: 'light',
  resolvedTheme: 'light',
  setThemePreference: () => {},
  transitionTheme: () => {},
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
