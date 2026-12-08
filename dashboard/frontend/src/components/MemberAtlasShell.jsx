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
    <div className="min-h-screen bg-canvas text-ink py-6 sm:py-8 px-4 sm:px-6">
      <div className="max-w-[1320px] mx-auto space-y-5">
        <MemberPortalHeader activePortal={activePortal} selectedGuildId={selectedGuildId} />
        <main id="main-content" className={`space-y-5 ${contentClassName}`.trim()}>
          {children}
        </main>
      </div>
    </div>
  );
}
