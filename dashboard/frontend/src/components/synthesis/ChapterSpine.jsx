import React from 'react';
import { motion } from 'motion/react';
import { usePreferences } from '../../context/PreferencesContext';

const SPINE_SPRING = { type: 'spring', stiffness: 440, damping: 36, mass: 0.75 };

/**
 * Sticky Member Hub Section Navigation Rail:
 * - Desktop (`lg:`): persistent left section index with teal progress track and quick section jumps.
 * - Mobile / Tablet (`< lg:`): compact sticky horizontal pill strip so zero vertical height is wasted.
 */
export function ChapterSpine({
  brandEyebrow = 'WLMN',
  brandTitle = 'MY HUB',
  chapters = [],
  activeId,
  onSelect,
  footer = null,
  className = '',
}) {
  const { isCalmMotion } = usePreferences();
  const activeIndex = Math.max(
    0,
    chapters.findIndex((c) => c.id === activeId)
  );
  const progressPct =
    chapters.length > 1 ? Math.round(((activeIndex + 1) / chapters.length) * 100) : 100;

  return (
    <>
      {/* Mobile & Tablet Sticky Horizontal Section Bar */}
      <nav
        aria-label="Page sections"
        data-section-bar=""
        className={`lg:hidden sticky top-0 z-20 bg-rail/95 backdrop-blur-xs border-b border-line px-3 py-2.5 ${className}`}
      >
        <div className="flex items-center gap-1.5 overflow-x-auto wlm-no-scrollbar">
          {chapters.map((chapter) => {
            const active = chapter.id === activeId;
            return (
              <button
                key={chapter.id}
                type="button"
                aria-current={active ? 'location' : undefined}
                onClick={() => onSelect?.(chapter.id)}
                className={`relative shrink-0 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                  active
                    ? 'bg-accent text-on-accent border-accent'
                    : 'bg-card text-ink-secondary border-line hover:text-ink hover:border-line-strong'
                }`}
              >
                <span className="font-mono text-[11px] opacity-85">{chapter.numeral}</span>
                <span>{chapter.shortLabel || chapter.label}</span>
              </button>
            );
          })}
        </div>
        <div className="mt-2 h-0.5 w-full bg-line overflow-hidden rounded-full">
          <div
            className={`h-full bg-accent ${isCalmMotion ? '' : 'transition-[width] duration-200'}`}
            style={{ width: `${progressPct}%` }}
          />
        </div>
      </nav>

      {/* Desktop Sticky Vertical Section Rail */}
      <aside
        aria-label="Page sections"
        className={`hidden lg:flex lg:flex-col justify-between sticky top-6 self-start w-[212px] shrink-0 border-r border-line pr-5 py-1 ${className}`}
      >
        <div className="space-y-6">
          <div className="space-y-0.5 pl-1">
            <span className="font-display text-xs font-extrabold tracking-[0.14em] text-ink-muted block uppercase">
              {brandEyebrow}
            </span>
            <span className="font-atlas text-xl font-extrabold tracking-tight text-ink block leading-none">
              / {brandTitle}
            </span>
          </div>

          <div className="relative pl-4">
            {/* Continuous vertical hairline track */}
            <div
              aria-hidden="true"
              className="absolute left-1 top-1 bottom-1 w-[2px] rounded-full bg-line"
            />
            <div
              aria-hidden="true"
              className={`absolute left-1 top-1 w-[2px] rounded-full bg-accent ${
                isCalmMotion ? '' : 'transition-[height] duration-300'
              }`}
              style={{
                height: `calc(${progressPct}% - 4px)`,
              }}
            />

            <ol className="space-y-1.5">
              {chapters.map((chapter) => {
                const active = chapter.id === activeId;
                return (
                  <li key={chapter.id} className="relative">
                    {active &&
                      (isCalmMotion ? (
                        <span
                          aria-hidden="true"
                          className="absolute -left-[15px] top-2.5 bottom-2.5 w-[4px] rounded-full bg-accent"
                        />
                      ) : (
                        <motion.span
                          layoutId="wlm-atlas-spine-pill"
                          transition={SPINE_SPRING}
                          aria-hidden="true"
                          className="absolute -left-[15px] top-2.5 bottom-2.5 w-[4px] rounded-full bg-accent"
                        />
                      ))}
                    <button
                      type="button"
                      aria-current={active ? 'location' : undefined}
                      onClick={() => onSelect?.(chapter.id)}
                      className={`w-full text-left px-2.5 py-2 rounded-lg transition-colors ${
                        active
                          ? 'text-accent-ink bg-accent-soft/65 font-semibold'
                          : 'text-ink-secondary hover:text-ink hover:bg-hover/70'
                      }`}
                    >
                      <span className="flex items-baseline gap-2">
                        <span className="font-mono text-xs text-ink-muted shrink-0">
                          {chapter.numeral}.
                        </span>
                        <span className="font-atlas text-sm leading-snug">{chapter.label}</span>
                      </span>
                      {chapter.meta && (
                        <span className="block pl-6 mt-0.5 text-xs text-ink-muted tabular-nums">
                          {chapter.meta}
                        </span>
                      )}
                    </button>
                  </li>
                );
              })}
            </ol>
          </div>
        </div>

        {footer && (
          <div className="mt-8 pt-4 border-t border-line pl-1 text-xs text-ink-muted">
            {footer}
          </div>
        )}
      </aside>
    </>
  );
}

export default ChapterSpine;
