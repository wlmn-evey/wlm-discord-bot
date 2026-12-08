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
  const safeDuration = Number.isFinite(Number(duration)) ? Number(duration) : 0;
  const shouldSnap = isCalmMotion || safeDuration <= 0;
  const [display, setDisplay] = useState(shouldSnap ? target : 0);
  const prevRef = useRef(shouldSnap ? target : 0);
  const currentRef = useRef(shouldSnap ? target : 0);

  useEffect(() => {
    if (shouldSnap) {
      prevRef.current = target;
      currentRef.current = target;
      setDisplay(target);
      return undefined;
    }

    const from = prevRef.current;
    if (from === target) {
      currentRef.current = target;
      setDisplay(target);
      return undefined;
    }

    let rafId = null;
    const start = performance.now();

    const step = (now) => {
      const elapsed = Math.max(0, now - start);
      const t = Math.min(1, elapsed / safeDuration);
      // Ease-out-expo: fast initial glide, ultra-smooth settle
      const eased = t === 1 ? 1 : 1 - Math.pow(2, -10 * t);
      const current = from + (target - from) * eased;
      currentRef.current = current;
      setDisplay(current);
      if (t < 1) {
        rafId = window.requestAnimationFrame(step);
      } else {
        prevRef.current = target;
        currentRef.current = target;
      }
    };

    rafId = window.requestAnimationFrame(step);
    return () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      prevRef.current = currentRef.current;
    };
  }, [target, safeDuration, shouldSnap]);

  return <span className={`tabular-nums ${className}`.trim()}>{formatter(display)}</span>;
}
