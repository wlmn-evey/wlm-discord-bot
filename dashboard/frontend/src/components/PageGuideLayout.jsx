import React, { useEffect, useState } from 'react';
import {
  BookOpenIcon,
  CheckIcon,
  ClipboardDocumentIcon,
  CommandLineIcon,
  LightBulbIcon,
  ShieldCheckIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { PAGE_GUIDES } from '../guides/pageGuides';

function readGuidePref(pageKey) {
  if (!pageKey) return false;
  try {
    // Collapsed by default to prevent sensory overload on first visit.
    return window.localStorage.getItem(`wlm_guide_v2_open_${pageKey}`) === 'true';
  } catch {
    return false;
  }
}

function CommandChip({ cmd, desc }) {
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    try {
      await navigator.clipboard?.writeText(cmd);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts
    }
  };

  return (
    <div className="wlm-inset px-3 py-2.5 flex items-start justify-between gap-2">
      <div className="min-w-0">
        <code className="text-xs font-semibold text-accent-ink break-all">{cmd}</code>
        <p className="text-xs text-ink-muted mt-0.5 leading-relaxed">{desc}</p>
      </div>
      <button
        type="button"
        onClick={handleCopy}
        className="wlm-pressable shrink-0 p-1.5 rounded-lg text-ink-muted hover:text-ink hover:bg-hover"
        title={copied ? 'Copied command' : `Copy ${cmd}`}
        aria-label={copied ? `Copied ${cmd}` : `Copy ${cmd}`}
      >
        {copied ? (
          <CheckIcon className="h-3.5 w-3.5 text-sage-ink" aria-hidden="true" />
        ) : (
          <ClipboardDocumentIcon className="h-3.5 w-3.5" aria-hidden="true" />
        )}
      </button>
    </div>
  );
}

/**
 * Reusable workspace + optional on-demand "Page Guide" rail.
 * Stays quietly collapsed by default so staff see one focused workspace first,
 * and remembers open/closed preference per page.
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
          window.localStorage.setItem(`wlm_guide_v2_open_${pageKey}`, String(next));
        } catch {
          // Ignore storage quota errors in private browsing
        }
      }
      return next;
    });
  };

  return (
    <div
      className="max-w-[1520px] mx-auto"
      style={{ padding: 'var(--wlm-page-pad)' }}
    >
      <div className="flex flex-wrap items-start justify-between gap-4 mb-6">
        <div className="min-w-0">
          <h2 className="text-2xl font-bold text-ink tracking-tight">{title}</h2>
          {subtitle && (
            <p className="text-sm text-ink-muted mt-1 max-w-[68ch] leading-relaxed">{subtitle}</p>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-2 shrink-0">
          {actions}
          {hasGuidePane && (
            <button
              type="button"
              onClick={toggleGuide}
              aria-expanded={guideOpen}
              className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-2 rounded-xl text-sm font-medium border ${
                guideOpen
                  ? 'bg-accent-soft text-accent-ink border-accent-border hover:bg-accent-soft-hover'
                  : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
              }`}
            >
              <BookOpenIcon className="h-4 w-4" aria-hidden="true" />
              {guideOpen ? 'Hide Guide' : 'Page Guide'}
            </button>
          )}
        </div>
      </div>

      <div className="flex flex-col xl:flex-row items-start gap-6">
        <div className="w-full flex-1 min-w-0">{children}</div>

        {guideOpen && hasGuidePane && (
          <aside
            aria-label={rightPaneTitle || guide?.title || 'Page guide'}
            className="wlm-popover-enter w-full xl:w-[360px] 2xl:w-[390px] shrink-0 xl:sticky xl:top-6 space-y-4"
          >
            {customRightPane ? (
              customRightPane
            ) : (
              <div className="wlm-surface overflow-hidden">
                <div className="flex items-start justify-between gap-2 px-5 py-4 bg-accent-soft border-b border-line">
                  <div className="flex items-start gap-2.5">
                    <LightBulbIcon
                      className="h-5 w-5 text-accent-ink shrink-0 mt-0.5"
                      aria-hidden="true"
                    />
                    <div>
                      <h3 className="text-sm font-semibold text-ink">{guide.title}</h3>
                      <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
                        {guide.tagline}
                      </p>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={toggleGuide}
                    className="wlm-pressable text-ink-muted hover:text-ink p-1 rounded-lg hover:bg-hover"
                    aria-label="Hide guide panel"
                    title="Hide guide (reopen anytime with Page Guide)"
                  >
                    <XMarkIcon className="h-4 w-4" />
                  </button>
                </div>

                <div className="p-5 space-y-5 text-sm">
                  <div>
                    <h4 className="text-xs font-semibold uppercase tracking-wider text-ink-muted mb-2.5">
                      What you can do here
                    </h4>
                    <ul className="space-y-2 text-ink-secondary text-xs leading-relaxed">
                      {guide.whatYouCanDo.map((line) => (
                        <li key={line} className="flex items-start gap-2">
                          <span className="text-accent-ink font-bold mt-0.5" aria-hidden="true">
                            •
                          </span>
                          <span>{line}</span>
                        </li>
                      ))}
                    </ul>
                  </div>

                  <div className="rounded-xl bg-sage-bg border border-sage-border p-3.5">
                    <div className="flex items-center gap-1.5 text-xs font-semibold text-sage-ink mb-2">
                      <ShieldCheckIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                      Good to know before clicking
                    </div>
                    <ul className="space-y-1.5 text-xs text-ink-secondary leading-relaxed">
                      {guide.safetyNotes.map((note) => (
                        <li key={note} className="flex items-start gap-1.5">
                          <span className="text-sage-ink mt-0.5" aria-hidden="true">
                            ✓
                          </span>
                          <span>{note}</span>
                        </li>
                      ))}
                    </ul>
                  </div>

                  {guide.discordCommands?.length > 0 && (
                    <div>
                      <div className="flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wider text-ink-muted mb-2.5">
                        <CommandLineIcon className="h-4 w-4 text-ink-muted" aria-hidden="true" />
                        Matching Discord commands
                      </div>
                      <div className="space-y-2">
                        {guide.discordCommands.map((item) => (
                          <CommandChip key={item.cmd} cmd={item.cmd} desc={item.desc} />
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
