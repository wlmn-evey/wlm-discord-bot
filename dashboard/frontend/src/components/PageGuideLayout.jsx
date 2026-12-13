import React, { useEffect, useId, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  BookOpenIcon,
  ClipboardDocumentIcon,
  CommandLineIcon,
  LightBulbIcon,
  ShieldCheckIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { usePreferences } from '../context/PreferencesContext';
import { PAGE_GUIDES } from '../guides/pageGuides';

function readGuidePref(pageKey, defaultOpen = false) {
  if (!pageKey) return Boolean(defaultOpen);
  try {
    const stored = window.localStorage.getItem(`wlm_guide_v2_open_${pageKey}`);
    if (stored === 'true') return true;
    if (stored === 'false') return false;
    return Boolean(defaultOpen);
  } catch {
    return Boolean(defaultOpen);
  }
}

function CommandChip({ cmd, desc }) {
  const [copyStatus, setCopyStatus] = useState('idle');
  const copied = copyStatus === 'copied';
  const copyTimerRef = useRef(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  const handleCopy = async () => {
    window.clearTimeout(copyTimerRef.current);
    try {
      await navigator.clipboard.writeText(cmd);
      setCopyStatus('copied');
      copyTimerRef.current = window.setTimeout(() => setCopyStatus('idle'), 1800);
    } catch {
      setCopyStatus('manual');
    }
  };

  return (
    <div className="wlm-inset px-3 py-2.5 flex items-start justify-between gap-2">
      <div className="min-w-0">
        <code className="text-xs font-semibold text-accent-ink break-all select-all">{cmd}</code>
        <p className="text-xs text-ink-muted mt-0.5 leading-relaxed">{desc}</p>
        <p role="status" className={copied ? 'sr-only' : 'text-xs text-clay-ink'}>
          {copied && 'Command copied.'}
          {copyStatus === 'manual' && 'Couldn’t copy. Select the command and copy it manually.'}
        </p>
      </div>
      <button
        type="button"
        onClick={handleCopy}
        className="wlm-pressable shrink-0 p-2.5 rounded-lg text-ink-muted hover:text-ink hover:bg-hover"
        title={copied ? 'Copied command' : `Copy ${cmd}`}
        aria-label={copied ? `Copied ${cmd}` : `Copy ${cmd}`}
      >
        {copied ? (
          <svg
            viewBox="0 0 16 16"
            className="h-3.5 w-3.5 text-sage-ink"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <motion.path
              d="M3 8.5l3.2 3.2L13 4.5"
              initial={{ pathLength: 0 }}
              animate={{ pathLength: 1 }}
              transition={{ duration: 0.24, ease: [0.16, 1, 0.3, 1] }}
            />
          </svg>
        ) : (
          <ClipboardDocumentIcon className="h-3.5 w-3.5" aria-hidden="true" />
        )}
      </button>
    </div>
  );
}

/**
 * Reusable workspace + optional on-demand "Page Guide" rail.
 * Collapsed by default; animates smoothly in and out when requested.
 * Supports an optional `renderHeader({ guideButton })` override for bespoke hero headers.
 */
function PageGuideLayout({
  pageKey,
  title,
  subtitle,
  actions = null,
  renderHeader = null,
  topSlot = null,
  flush = false,
  customRightPane = null,
  rightPaneTitle = null,
  defaultOpen = false,
  children,
}) {
  const { isCalmMotion } = usePreferences();
  const guideId = useId();
  const buttonRef = useRef(null);
  const guideRef = useRef(null);
  const focusOnOpen = useRef(false);
  const [guideOpen, setGuideOpen] = useState(() => readGuidePref(pageKey, defaultOpen));
  const guide = pageKey ? PAGE_GUIDES[pageKey] : undefined;
  const hasGuidePane = Boolean(customRightPane || guide);

  useEffect(() => {
    setGuideOpen(readGuidePref(pageKey, defaultOpen));
  }, [pageKey, defaultOpen]);

  useEffect(() => {
    if (!guideOpen || !focusOnOpen.current) return;
    focusOnOpen.current = false;
    guideRef.current?.focus({ preventScroll: true });
    guideRef.current?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [guideOpen]);

  const toggleGuide = () => {
    if (!hasGuidePane) return;
    focusOnOpen.current = !guideOpen;
    if (guideOpen) buttonRef.current?.focus();
    setGuideOpen(!guideOpen);
    if (pageKey) {
      try {
        window.localStorage.setItem('wlm_guide_v2_open_' + pageKey, String(!guideOpen));
      } catch {
        // The guide still works when preferences cannot be stored.
      }
    }
  };

  const guideButton = hasGuidePane ? (
    <button
      type="button"
      onClick={toggleGuide}
      ref={buttonRef}
      aria-controls={guideOpen ? guideId : undefined}
      aria-expanded={guideOpen}
      className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold border ${
        guideOpen
          ? 'bg-accent-soft text-accent-ink border-accent-border hover:bg-accent-soft-hover'
          : 'bg-canvas text-ink-secondary border-line hover:bg-hover hover:text-ink'
      }`}
    >
      <BookOpenIcon className="h-3.5 w-3.5" aria-hidden="true" />
      {guideOpen ? 'Hide Guide' : 'Page Guide'}
    </button>
  ) : null;

  return (
    <div className={flush ? 'w-full' : ''}>
      {typeof topSlot === 'function'
        ? topSlot({ guideButton, guideOpen, toggleGuide })
        : topSlot}
      <div
        className={flush ? 'w-full' : 'max-w-[1520px] mx-auto'}
        style={flush ? undefined : { padding: 'var(--wlm-page-pad)' }}
      >
        {renderHeader ? (
          <div className={flush ? '' : 'mb-6'}>
            {renderHeader({ guideButton, guideOpen, toggleGuide })}
          </div>
        ) : title ? (
          <div
            className={`flex flex-wrap items-start justify-between gap-4 ${
              flush ? 'px-5 lg:px-7 py-5 border-b border-line' : 'mb-6'
            }`}
          >
            <div className="min-w-0">
              <h1 className="font-display text-2xl font-extrabold text-ink tracking-tight">
                {title}
              </h1>
              {subtitle && (
                <p className="text-sm text-ink-muted mt-1 max-w-[68ch] leading-relaxed">
                  {subtitle}
                </p>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-2 max-w-full">
              {actions}
              {guideButton}
            </div>
          </div>
        ) : null}

        <div className={`flex flex-col xl:flex-row items-start ${flush ? '' : 'gap-6'}`}>
          <AnimatePresence initial={false}>
            {guideOpen && hasGuidePane && (
              <motion.aside
                key="page-guide-rail"
                ref={guideRef}
                id={guideId}
                tabIndex={-1}
                onKeyDown={(e) => {
                  if (e.key === 'Escape' && !e.defaultPrevented && guideOpen) {
                    e.preventDefault();
                    e.stopPropagation();
                    toggleGuide();
                  }
                }}
                initial={isCalmMotion ? false : { opacity: 0, x: 18 }}
                animate={{ opacity: 1, x: 0 }}
                exit={{ opacity: 0, x: isCalmMotion ? 0 : 14 }}
                transition={{ duration: isCalmMotion ? 0 : 0.24, ease: [0.22, 1, 0.36, 1] }}
                aria-label={rightPaneTitle || guide?.title || 'Page guide'}
                className={`w-full xl:w-[360px] 2xl:w-[390px] shrink-0 xl:sticky xl:top-6 space-y-4 ${
                  flush ? 'p-4 border-l border-line bg-canvas' : ''
                }`}
              >
              {customRightPane ? (
                customRightPane
              ) : (
                <div className="wlm-ledger rounded-xl overflow-hidden">
                  <div className="flex items-start justify-between gap-2 px-5 py-4 bg-accent-soft border-b border-line">
                    <div className="flex items-start gap-2.5">
                      <LightBulbIcon
                        className="h-5 w-5 text-accent-ink shrink-0 mt-0.5"
                        aria-hidden="true"
                      />
                      <div>
                        <h3 className="font-display text-sm font-bold text-ink">{guide.title}</h3>
                        <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
                          {guide.tagline}
                        </p>
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={toggleGuide}
                      className="wlm-pressable text-ink-muted hover:text-ink p-2 rounded-lg hover:bg-hover"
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
              </motion.aside>
            )}
          </AnimatePresence>
          <div className="w-full flex-1 min-w-0 xl:order-first">{children}</div>
        </div>
      </div>
    </div>
  );
}

export default PageGuideLayout;
