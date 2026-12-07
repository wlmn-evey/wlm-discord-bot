import React, { useEffect, useState } from 'react';
import { usePreferences } from '../../context/PreferencesContext';

/**
 * Kinetic Departure Board Telescoping Telemetry Ribbon.
 * Tracks the active scroll container (`#main-content` inside the staff shell, or `window`)
 * and reveals compact live telemetry counters + a 2px Lagoon Teal scroll-progress hairline
 * as the opening Dispatch Header scrolls past `thresholdPx`.
 */
export function TelescopingRibbon({
  title,
  metrics = [],
  chapters = [],
  activeChapterId = null,
  onSelectChapter,
  scrollContainerId = 'main-content',
  thresholdPx = 110,
  actions = null,
}) {
  const { isCalmMotion } = usePreferences();
  const [compact, setCompact] = useState(false);
  const [progress, setProgress] = useState(0);

  useEffect(() => {
    const container = scrollContainerId ? document.getElementById(scrollContainerId) : null;
    const target = container || window;

    let rafId = null;
    const sync = () => {
      rafId = null;
      const scrollTop = container ? container.scrollTop : window.scrollY;
      const maxScroll = container
        ? Math.max(1, container.scrollHeight - container.clientHeight)
        : Math.max(1, document.documentElement.scrollHeight - window.innerHeight);

      setCompact(scrollTop >= thresholdPx);
      setProgress(Math.max(0, Math.min(100, Math.round((scrollTop / maxScroll) * 100))));
    };

    const onScroll = () => {
      if (rafId === null) {
        rafId = window.requestAnimationFrame(sync);
      }
    };

    sync();
    target.addEventListener('scroll', onScroll, { passive: true });
    window.addEventListener('resize', onScroll, { passive: true });
    return () => {
      target.removeEventListener('scroll', onScroll);
      window.removeEventListener('resize', onScroll);
      if (rafId !== null) window.cancelAnimationFrame(rafId);
    };
  }, [scrollContainerId, thresholdPx]);

  const toneDot = {
    warning: 'bg-ochre-fill',
    danger: 'bg-clay-fill',
    success: 'bg-sage-fill',
    accent: 'bg-accent',
    neutral: 'bg-ink-muted',
  };

  return (
    <div
      data-compact={compact ? 'true' : 'false'}
      className="sticky top-0 z-20 bg-card/96 backdrop-blur-xs border-b border-line"
    >
      <div className="max-w-[1520px] mx-auto px-4 sm:px-6 lg:px-7 py-2.5 flex flex-wrap items-center justify-between gap-3">
        {/* Left: Compact Dispatch Title + Telescoped Telemetry Counters */}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 min-w-0">
          <span className="font-display text-xs font-extrabold uppercase tracking-[0.09em] text-ink truncate max-w-[180px] sm:max-w-xs">
            {title}
          </span>

          {metrics.length > 0 && (
            <div
              className={`flex flex-wrap items-center gap-x-3.5 gap-y-1 text-xs tabular-nums ${
                isCalmMotion
                  ? compact
                    ? 'opacity-100'
                    : 'opacity-75'
                  : 'transition-opacity duration-200 ' + (compact ? 'opacity-100' : 'opacity-65')
              }`}
            >
              {metrics.map((m, idx) => (
                <React.Fragment key={m.id || m.label}>
                  {idx > 0 && (
                    <span aria-hidden="true" className="hidden sm:inline text-line-strong">
                      |
                    </span>
                  )}
                  <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
                    {m.tone && (
                      <span
                        aria-hidden="true"
                        className={`h-2 w-2 rounded-full shrink-0 ${toneDot[m.tone] || toneDot.neutral}`}
                      />
                    )}
                    <span className="font-mono font-bold text-ink">{m.value}</span>
                    <span className="text-ink-muted uppercase tracking-wide text-[11px]">
                      {m.label}
                    </span>
                  </span>
                </React.Fragment>
              ))}
            </div>
          )}
        </div>

        {/* Right: Chapter Jumps + Inline Controls */}
        <div className="flex items-center gap-3 shrink-0">
          {chapters.length > 0 && (
            <nav aria-label="Section quick jumps" className="flex items-center gap-1">
              {chapters.map((ch) => {
                const active = activeChapterId === ch.id;
                return (
                  <button
                    key={ch.id}
                    type="button"
                    aria-current={active ? 'location' : undefined}
                    onClick={() => onSelectChapter?.(ch.id)}
                    className={`px-2.5 py-1 text-xs font-semibold uppercase tracking-[0.06em] border-b-2 transition-colors ${
                      active
                        ? 'border-accent text-accent-ink'
                        : 'border-transparent text-ink-muted hover:text-ink'
                    }`}
                  >
                    {ch.label}
                  </button>
                );
              })}
            </nav>
          )}
          {actions}
        </div>
      </div>

      {/* 2px Lagoon Teal Scroll-Progress Hairline */}
      <div aria-hidden="true" className="h-[2px] w-full bg-line/70 overflow-hidden">
        <div
          className="h-full bg-accent origin-left"
          style={{
            transform: `scaleX(${progress / 100})`,
            transition: isCalmMotion ? 'none' : 'transform 110ms linear',
          }}
        />
      </div>
    </div>
  );
}

export default TelescopingRibbon;
