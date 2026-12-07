import { useCallback, useEffect, useState } from 'react';
import { usePreferences } from '../context/PreferencesContext';

/**
 * Lightweight IntersectionObserver + scroll-position spy for ChapterSpine,
 * TelescopingRibbon, and ObservatoryStage category synchronization.
 * Works cleanly on either `window` or an overflow container (`scrollContainerId`).
 */
export function useScrollSpy(sectionIds, { scrollContainerId = null, offsetPx = 120 } = {}) {
  const { isCalmMotion } = usePreferences();
  const [activeId, setActiveId] = useState(sectionIds[0] || null);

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
      const containerTop = container ? container.getBoundingClientRect().top : 0;
      let current = ids[0];
      for (const id of ids) {
        const el = document.getElementById(id);
        if (!el) continue;
        const relTop = el.getBoundingClientRect().top - containerTop;
        if (relTop <= offsetPx) {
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
    };
  }, [idsKey, scrollContainerId, offsetPx]);

  const jumpTo = useCallback(
    (id) => {
      const el = document.getElementById(id);
      if (!el) return;
      setActiveId(id);
      const container = scrollContainerId ? document.getElementById(scrollContainerId) : null;
      if (container) {
        const containerTop = container.getBoundingClientRect().top;
        const targetTop = el.getBoundingClientRect().top - containerTop + container.scrollTop - 64;
        container.scrollTo({
          top: Math.max(0, targetTop),
          behavior: isCalmMotion ? 'auto' : 'smooth',
        });
      } else {
        const y = el.getBoundingClientRect().top + window.scrollY - 72;
        window.scrollTo({
          top: Math.max(0, y),
          behavior: isCalmMotion ? 'auto' : 'smooth',
        });
      }
    },
    [scrollContainerId, isCalmMotion]
  );

  return { activeId, setActiveId, jumpTo };
}

export default useScrollSpy;
