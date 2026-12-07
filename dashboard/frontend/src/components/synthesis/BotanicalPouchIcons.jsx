import React from 'react';

/**
 * Bespoke monochrome botanical/printshop inline SVG illustrations for the 7 real
 * Tomato Game 2.0 inventory items returned by `/api/member/portal`.
 * Inherits `currentColor` for crisp contrast on both Sunlit Apricot and Twilight Dark bands.
 */
export function BotanicalItemIcon({ name, className = 'h-9 w-9' }) {
  const key = String(name || '').toLowerCase();
  const baseProps = {
    viewBox: '0 0 40 40',
    fill: 'none',
    stroke: 'currentColor',
    strokeWidth: '1.65',
    strokeLinecap: 'round',
    strokeLinejoin: 'round',
    className,
    'aria-hidden': 'true',
  };

  if (key.includes('basil')) {
    return (
      <svg {...baseProps}>
        <path d="M20 34V16" />
        <path d="M20 17C14 14 11 8 15 5c4-1 8 3 5 12Z" />
        <path d="M20 17c6-3 9-9 5-12-4-1-8 3-5 12Z" />
        <path d="M20 25c-7 1-12-3-11-7 1-3 6-4 11 2" />
        <path d="M20 25c7 1 12-3 11-7-1-3-6-4-11 2" />
        <path d="M16 11l3 3M24 11l-3 3M13 21l5 2M27 21l-5 2" strokeWidth="1.2" />
      </svg>
    );
  }

  if (key.includes('umbrella')) {
    return (
      <svg {...baseProps}>
        <path d="M6 21c0-7.5 6.3-13 14-13s14 5.5 14 13H6Z" />
        <path d="M20 8V5" />
        <path d="M20 21v10a3 3 0 0 1-6 0" />
        <path d="M13 21c1-6.5 3.5-11 7-13M27 21c-1-6.5-3.5-11-7-13" strokeWidth="1.25" />
        <path d="M20 8v13" strokeWidth="1.25" />
      </svg>
    );
  }

  if (key.includes('rotten')) {
    return (
      <svg {...baseProps}>
        <path d="M10 22c-1 7 3.5 12 10 12s11-4.5 10-11c-.6-4-3.5-7-7-7.5-1.6-.2-2.2.8-3 .8s-1.4-1-3-.8c-3.5.5-6.4 3-7 6.5Z" />
        <path d="M16 15l2.5-3.5M20 15V10.5M24 15l-2-3.5" />
        <path d="M14 23l3 2.5-2 3M23 21.5c1.5 1 2.5 2.5 2 4.5" strokeWidth="1.35" />
        <path d="M14 7c0-1.5 1.5-1.5 1.5-3M20 6c0-1.5 1.5-1.5 1.5-3M26 7c0-1.5 1.5-1.5 1.5-3" strokeWidth="1.25" />
      </svg>
    );
  }

  if (key.includes('spicy')) {
    return (
      <svg {...baseProps}>
        <path d="M20 14c-6.5 0-11 4.5-11 10.5S13.5 35 20 35s11-4.5 11-10.5S26.5 14 20 14Z" />
        <path d="M20 14c-1-3.5-4-5-6.5-4.5M20 14c1-3.5 4-5 6.5-4.5M20 14V9" />
        <path d="M20 19.5c2 2 3.5 3.8 3.5 6.2a3.5 3.5 0 0 1-7 0c0-1.4.8-2.6 1.7-3.6.3 1.1 1.1 1.6 1.8 1.6 0-1.6 0-3 0-4.2Z" strokeWidth="1.45" />
      </svg>
    );
  }

  if (key.includes('mystery')) {
    return (
      <svg {...baseProps}>
        <rect x="8" y="6" width="24" height="28" rx="3" />
        <path d="M16.5 15.5a3.7 3.7 0 0 1 7.2 1.2c0 2.3-2.7 2.8-3.4 4.3-.2.4-.3.9-.3 1.5" />
        <circle cx="20" cy="26.5" r="1.1" fill="currentColor" stroke="none" />
        <path d="M12 10h2M26 10h2M12 30h2M26 30h2" strokeWidth="1.3" />
      </svg>
    );
  }

  if (key.includes('golden')) {
    return (
      <svg {...baseProps}>
        <path d="M20 14c-6.5 0-11 4.5-11 10.5S13.5 35 20 35s11-4.5 11-10.5S26.5 14 20 14Z" />
        <path d="M20 14c-1.5-2.5-4.5-3.5-6.5-2.5M20 14c1.5-2.5 4.5-3.5 6.5-2.5M20 14V9.5" />
        <path d="M20 19v9M15.5 23.5h9" strokeWidth="1.35" />
        <path d="M32 7v4M30 9h4M8 8v3M6.5 9.5h3" strokeWidth="1.35" />
      </svg>
    );
  }

  // Regular Tomato (heirloom ribbed botanical line drawing)
  return (
    <svg {...baseProps}>
      <path d="M20 14c-6.8 0-11.5 4.4-11.5 10.5S13.2 35 20 35s11.5-4.4 11.5-10.5S26.8 14 20 14Z" />
      <path d="M20 14c-2.5 2.5-3.8 6.2-3.8 10.5S17.5 32.5 20 35" strokeWidth="1.2" />
      <path d="M20 14c2.5 2.5 3.8 6.2 3.8 10.5S22.5 32.5 20 35" strokeWidth="1.2" />
      <path d="M20 14c-1.5-3-4.5-4.5-7-4M20 14c1.5-3 4.5-4.5 7-4M20 14V8.5M17 15.5l-3.5 1M23 15.5l3.5 1" />
    </svg>
  );
}

export default BotanicalItemIcon;
