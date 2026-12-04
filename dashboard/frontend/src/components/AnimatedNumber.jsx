import React, { useEffect, useRef, useState } from 'react';
import { usePreferences } from '../context/PreferencesContext';

/**
 * Smoothly rolls tabular numeric metrics into place on an ease-out-expo curve.
 * Snaps immediately to the final value in Calm Motion mode.
 */
export default function AnimatedNumber({
  value,
  duration = 560,
  className = '',
  formatter = (n) => Math.round(n).toLocaleString(),
}) {
  const { isCalmMotion } = usePreferences();
  const target = Number.isFinite(Number(value)) ? Number(value) : 0;
  const [display, setDisplay] = useState(isCalmMotion ? target : 0);
  const prevRef = useRef(isCalmMotion ? target : 0);

  useEffect(() => {
    if (isCalmMotion) {
      prevRef.current = target;
      setDisplay(target);
      return undefined;
    }

    const from = prevRef.current;
    if (from === target) {
      setDisplay(target);
      return undefined;
    }

    let rafId = null;
    const start = performance.now();

    const step = (now) => {
      const elapsed = now - start;
      const t = Math.min(1, elapsed / duration);
      // Ease-out-expo: fast initial glide, ultra-smooth settle
      const eased = t === 1 ? 1 : 1 - Math.pow(2, -10 * t);
      const current = from + (target - from) * eased;
      setDisplay(current);
      if (t < 1) {
        rafId = window.requestAnimationFrame(step);
      } else {
        prevRef.current = target;
      }
    };

    rafId = window.requestAnimationFrame(step);
    return () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      prevRef.current = target;
    };
  }, [target, duration, isCalmMotion]);

  return <span className={`tabular-nums ${className}`.trim()}>{formatter(display)}</span>;
}
