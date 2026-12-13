import { useCallback, useEffect, useRef, useState } from 'react';
import { usePreferences } from '../context/PreferencesContext';

// Measure the rendered bar, including wrapped actions on narrow screens.
// Desktop sidebars sit next to the content and should never count here.
function stickyHeight(container) {
  const bars = (container || document).querySelectorAll('[data-section-bar]');
  let height = 0;
  for (const bar of bars) {
    const rect = bar.getBoundingClientRect();
    if (rect.height && getComputedStyle(bar).position === 'sticky') {
      height = Math.max(height, rect.height);
    }
  }
  return height;
}

/**
 * Lightweight scroll-position spy for ChapterSpine,
 * TelescopingRibbon, and ObservatoryStage category synchronization.
 * Works cleanly on either `window` or an overflow container (`scrollContainerId`),
 * activates short final sections near scroll bottom, and settles smoothly after `jumpTo`.
 */
export function useScrollSpy(sectionIds, { scrollContainerId = null, offsetPx = 120 } = {}) {
  const { isCalmMotion } = usePreferences();
  const [activeId, setActiveId] = useState(sectionIds[0] || null);
  const lockUntilRef = useRef(0);
  const lockTimerRef = useRef(null);

  const idsKey = sectionIds.join('|');

  useEffect(() => {
    const ids = idsKey ? idsKey.split('|').filter(Boolean) : [];
    if (ids.length === 0) return undefined;

    setActiveId((prev) => (prev && ids.includes(prev) ? prev : ids[0]));

    const container = scrollContainerId ? document.getElementById(scrollContainerId) : null;
    const scrollTarget = container || window;

    let rafId = null;
    const evaluate = () => {
      rafId = null;
      if (Date.now() < lockUntilRef.current) return;

      const presentIds = [];
      for (const id of ids) {
        if (document.getElementById(id)) {
          presentIds.push(id);
        }
      }
      if (presentIds.length === 0) return;

      const atBottom = container
        ? container.scrollHeight > container.clientHeight &&
          container.scrollTop + container.clientHeight >= container.scrollHeight - 2
        : document.documentElement.scrollHeight > window.innerHeight &&
          window.scrollY + window.innerHeight >= document.documentElement.scrollHeight - 2;

      if (atBottom) {
        const lastId = presentIds[presentIds.length - 1];
        setActiveId((prev) => (prev === lastId ? prev : lastId));
        return;
      }

      const containerTop = container ? container.getBoundingClientRect().top : 0;
      const threshold = Math.max(offsetPx, stickyHeight(container) + 16);
      let current = presentIds[0];
      for (const id of presentIds) {
        const el = document.getElementById(id);
        if (!el) continue;
        const relTop = el.getBoundingClientRect().top - containerTop;
        if (relTop <= threshold) {
          current = id;
        }
      }
      setActiveId((prev) => (prev === current ? prev : current));
    };

    const schedule = () => {
      if (rafId === null) {
        rafId = window.requestAnimationFrame(evaluate);
      }
    };

    evaluate();
    scrollTarget.addEventListener('scroll', schedule, { passive: true });
    window.addEventListener('resize', schedule, { passive: true });
    return () => {
      scrollTarget.removeEventListener('scroll', schedule);
      window.removeEventListener('resize', schedule);
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      if (lockTimerRef.current) {
        window.clearTimeout(lockTimerRef.current);
        lockTimerRef.current = null;
      }
    };
  }, [idsKey, scrollContainerId, offsetPx]);

  const jumpTo = useCallback(
    (id) => {
      const el = document.getElementById(id);
      if (!el) return;
      setActiveId(id);

      if (lockTimerRef.current) {
        window.clearTimeout(lockTimerRef.current);
        lockTimerRef.current = null;
      }
      const lockMs = isCalmMotion ? 80 : 450;
      lockUntilRef.current = Date.now() + lockMs;
      lockTimerRef.current = window.setTimeout(() => {
        lockUntilRef.current = 0;
        lockTimerRef.current = null;
      }, lockMs);

      const container = scrollContainerId ? document.getElementById(scrollContainerId) : null;
      if (!el.hasAttribute('tabindex') && el.tabIndex < 0) el.tabIndex = -1;
      el.focus({ preventScroll: true });
      const offset = stickyHeight(container) + 12;
      const start = container ? container.getBoundingClientRect().top : 0;
      const scroll = container ? container.scrollTop : window.scrollY;
      (container || window).scrollTo({
        top: Math.max(0, el.getBoundingClientRect().top - start + scroll - offset),
        behavior: isCalmMotion ? 'auto' : 'smooth',
      });
    },
    [scrollContainerId, isCalmMotion]
  );

  return { activeId, setActiveId, jumpTo };
}

export default useScrollSpy;
