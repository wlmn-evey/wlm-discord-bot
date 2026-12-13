import React from 'react';
import MemberPortalHeader from './MemberPortalHeader';

/**
 * Unified 1320px flat WLMN Synthesis shell for all Member Hub & Public pages.
 * Keeps top navigation locked at max-w-[1320px] across every portal tab
 * while centering long-form forms and reading views inside an inner column.
 */
export default function MemberAtlasShell({
  activePortal,
  selectedGuildId = null,
  contentClassName = 'max-w-4xl mx-auto',
  children,
}) {
  return (
    <div className="min-h-screen bg-canvas text-ink py-3 sm:py-8 px-3 sm:px-6">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-[80] focus:px-4 focus:py-3 focus:rounded-xl focus:bg-accent focus:text-on-accent"
      >
        Skip to main content
      </a>
      <div className="max-w-[1320px] mx-auto space-y-5">
        <MemberPortalHeader activePortal={activePortal} selectedGuildId={selectedGuildId} />
        <main id="main-content" tabIndex={-1} className={`space-y-5 ${contentClassName}`.trim()}>
          {children}
        </main>
      </div>
    </div>
  );
}
