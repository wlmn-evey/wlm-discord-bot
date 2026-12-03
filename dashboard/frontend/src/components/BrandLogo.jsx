import React from 'react';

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
  md: 'h-10 w-10 rounded-xl p-1.5',
  lg: 'h-12 w-12 rounded-xl p-2',
};

export function BrandLogo({
  variant = 'full',
  tone = 'light',
  alt = 'Wanna Learn More Network',
  className = 'h-16 w-auto',
}) {
  const src = LOGO_SRC[variant]?.[tone] || LOGO_SRC.full.light;
  return (
    <img
      src={src}
      alt={alt}
      className={`object-contain select-none ${className}`.trim()}
      decoding="async"
    />
  );
}

export function BrandBadge({ size = 'md', alt = '', className = '' }) {
  const sizeClass = BADGE_SIZES[size] || BADGE_SIZES.md;
  return (
    <span
      className={`inline-flex items-center justify-center shrink-0 bg-gradient-to-b from-indigo-950 to-gray-900 border border-indigo-500/40 shadow-sm shadow-indigo-950/60 ${sizeClass} ${className}`.trim()}
      aria-hidden={alt === '' ? 'true' : undefined}
    >
      <img
        src="/wlmn-mark-white.png"
        alt={alt}
        className="w-full h-auto object-contain select-none"
        decoding="async"
      />
    </span>
  );
}

export default BrandLogo;
