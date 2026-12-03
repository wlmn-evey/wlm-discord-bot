import React, { useEffect, useState } from 'react';
import {
  BookOpenIcon,
  CommandLineIcon,
  LightBulbIcon,
  ShieldCheckIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { PAGE_GUIDES } from '../guides/pageGuides';

function readGuidePref(pageKey) {
  if (!pageKey) return false;
  try {
    const raw = window.localStorage.getItem(`wlm_guide_open_${pageKey}`);
    // Default to OPEN automatically on a staff member's first visit to each page.
    if (raw === null) return true;
    return raw === 'true';
  } catch {
    return true;
  }
}

/**
 * Reusable side-by-side workspace + contextual "How This Page Works" guide rail.
 * Opens automatically on first visit per page and remembers Hide/Show preference in localStorage.
 */
function PageGuideLayout({
  pageKey,
  title,
  subtitle,
  actions = null,
  customRightPane = null,
  rightPaneTitle = null,
  children,
}) {
  const [guideOpen, setGuideOpen] = useState(() => readGuidePref(pageKey));
  const guide = pageKey ? PAGE_GUIDES[pageKey] : undefined;
  const hasGuidePane = Boolean(customRightPane || guide);

  useEffect(() => {
    setGuideOpen(readGuidePref(pageKey));
  }, [pageKey]);

  const toggleGuide = () => {
    if (!hasGuidePane) return;
    setGuideOpen((prev) => {
      const next = !prev;
      if (pageKey) {
        try {
          window.localStorage.setItem(`wlm_guide_open_${pageKey}`, String(next));
        } catch {
          // Ignore storage quota errors in private browsing
        }
      }
      return next;
    });
  };

  return (
    <div className="p-4 md:p-6 max-w-[1600px] mx-auto">
      <div className="flex flex-wrap items-start justify-between gap-4 mb-6">
        <div className="min-w-0">
          <h2 className="text-2xl font-bold text-white tracking-tight">{title}</h2>
          {subtitle && <p className="text-sm text-gray-400 mt-1">{subtitle}</p>}
        </div>
        <div className="flex flex-wrap items-center gap-2.5 shrink-0">
          {actions}
          {hasGuidePane && (
            <button
              type="button"
              onClick={toggleGuide}
              aria-expanded={guideOpen}
              className={`inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium border transition ${
                guideOpen
                  ? 'bg-indigo-600/20 text-indigo-200 border-indigo-500/50 hover:bg-indigo-600/30'
                  : 'bg-gray-800 text-gray-200 border-gray-700 hover:bg-gray-700'
              }`}
            >
              <BookOpenIcon className="h-4 w-4" aria-hidden="true" />
              {guideOpen ? 'Hide Guide' : 'Show Guide'}
            </button>
          )}
        </div>
      </div>

      <div className="flex flex-col xl:flex-row items-start gap-6">
        <div className="w-full flex-1 min-w-0">{children}</div>

        {guideOpen && hasGuidePane && (
          <aside
            aria-label={rightPaneTitle || guide?.title || 'Page guide'}
            className="w-full xl:w-[370px] 2xl:w-[410px] shrink-0 xl:sticky xl:top-6 space-y-4"
          >
            {customRightPane ? (
              customRightPane
            ) : (
              <div className="bg-gray-800/95 border border-indigo-500/30 rounded-xl shadow-lg overflow-hidden">
                <div className="flex items-start justify-between gap-2 px-5 py-4 bg-indigo-950/50 border-b border-indigo-500/20">
                  <div className="flex items-start gap-2.5">
                    <LightBulbIcon className="h-5 w-5 text-indigo-300 shrink-0 mt-0.5" aria-hidden="true" />
                    <div>
                      <h3 className="text-sm font-semibold text-white">{guide.title}</h3>
                      <p className="text-xs text-indigo-200/80 mt-0.5 leading-relaxed">
                        {guide.tagline}
                      </p>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={toggleGuide}
                    className="text-gray-400 hover:text-white p-1 rounded"
                    aria-label="Hide guide panel"
                    title="Hide guide (you can reopen anytime)"
                  >
                    <XMarkIcon className="h-4 w-4" />
                  </button>
                </div>

                <div className="p-5 space-y-5 text-sm">
                  <div>
                    <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2">
                      What you can do here
                    </h4>
                    <ul className="space-y-2 text-gray-200 text-xs leading-relaxed">
                      {guide.whatYouCanDo.map((line) => (
                        <li key={line} className="flex items-start gap-2">
                          <span className="text-indigo-400 font-bold mt-0.5">•</span>
                          <span>{line}</span>
                        </li>
                      ))}
                    </ul>
                  </div>

                  <div className="rounded-lg bg-emerald-950/40 border border-emerald-700/40 p-3.5">
                    <div className="flex items-center gap-1.5 text-xs font-semibold text-emerald-300 mb-2">
                      <ShieldCheckIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      Good to know before clicking
                    </div>
                    <ul className="space-y-1.5 text-xs text-emerald-100/90 leading-relaxed">
                      {guide.safetyNotes.map((note) => (
                        <li key={note} className="flex items-start gap-1.5">
                          <span className="text-emerald-400 mt-0.5">✓</span>
                          <span>{note}</span>
                        </li>
                      ))}
                    </ul>
                  </div>

                  {guide.discordCommands?.length > 0 && (
                    <div>
                      <div className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2">
                        <CommandLineIcon className="h-4 w-4 text-gray-400" aria-hidden="true" />
                        Matching Discord commands
                      </div>
                      <div className="space-y-2">
                        {guide.discordCommands.map((item) => (
                          <div
                            key={item.cmd}
                            className="rounded-lg bg-gray-900/70 border border-gray-700/70 px-3 py-2"
                          >
                            <code className="text-xs font-semibold text-indigo-300">{item.cmd}</code>
                            <p className="text-xs text-gray-400 mt-0.5">{item.desc}</p>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              </div>
            )}
          </aside>
        )}
      </div>
    </div>
  );
}

export default PageGuideLayout;
