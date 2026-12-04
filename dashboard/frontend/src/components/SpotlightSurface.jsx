import React, { useRef } from 'react';
import { usePreferences } from '../context/PreferencesContext';

/**
 * Lightweight pointer-tracking daylight sheen wrapper.
 * Updates CSS variables directly on the DOM node (zero React re-renders)
 * and disables automatically under Calm Motion.
 */
export default function SpotlightSurface({
  as = 'div',
  className = '',
  children,
  ...rest
}) {
  const Tag = as;
  const ref = useRef(null);
  const { isCalmMotion } = usePreferences();

  const handlePointerMove = (e) => {
    if (isCalmMotion || !ref.current) return;
    const rect = ref.current.getBoundingClientRect();
    ref.current.style.setProperty('--mx', `${e.clientX - rect.left}px`);
    ref.current.style.setProperty('--my', `${e.clientY - rect.top}px`);
  };

  return (
    <Tag
      ref={ref}
      onPointerMove={handlePointerMove}
      className={`wlm-spotlight ${className}`.trim()}
      {...rest}
    >
      {children}
    </Tag>
  );
}
