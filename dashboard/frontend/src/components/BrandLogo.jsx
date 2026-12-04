import React from 'react';
import { usePreferences } from '../context/PreferencesContext';

const LOGO_SRC = {
  full: {
    light: '/wlmn-logo-white.png',
    dark: '/wlmn-logo-dark.png',
  },
  mark: {
    light: '/wlmn-mark-white.png',
    dark: '/wlmn-mark-dark.png',
  },
};

const BADGE_SIZES = {
  sm: 'h-8 w-8 rounded-lg p-1.5',
  md: 'h-9 w-9 rounded-xl p-1.5',
  lg: 'h-12 w-12 rounded-xl p-2',
};

/**
 * Theme-aware WLMN wordmark/logo.
 * `tone="auto"` automatically picks dark ink mark on Warm Light mode and light mark on Calm Dark mode.
 */
export function BrandLogo({
  variant = 'full',
  tone = 'auto',
  alt = 'Wanna Learn More Network',
  className = 'h-16 w-auto',
}) {
  const { resolvedTheme } = usePreferences();
  const effectiveTone =
    tone === 'auto' ? (resolvedTheme === 'light' ? 'dark' : 'light') : tone;
  const src = LOGO_SRC[variant]?.[effectiveTone] || LOGO_SRC.full.light;

  return (
    <img
      src={src}
      alt={alt}
      className={`object-contain select-none transition-opacity duration-200 ${className}`.trim()}
      decoding="async"
    />
  );
}

export function BrandBadge({ size = 'md', alt = '', className = '' }) {
  const { resolvedTheme } = usePreferences();
  const sizeClass = BADGE_SIZES[size] || BADGE_SIZES.md;
  const markSrc = resolvedTheme === 'light' ? '/wlmn-mark-dark.png' : '/wlmn-mark-white.png';

  return (
    <span
      className={`inline-flex items-center justify-center shrink-0 bg-accent-soft border border-accent-border ${sizeClass} ${className}`.trim()}
      aria-hidden={alt === '' ? 'true' : undefined}
    >
      <img
        src={markSrc}
        alt={alt}
        className="w-full h-auto object-contain select-none"
        decoding="async"
      />
    </span>
  );
}

export default BrandLogo;
