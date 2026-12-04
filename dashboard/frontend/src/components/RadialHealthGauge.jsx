import React from 'react';
import { motion } from 'motion/react';
import AnimatedNumber from './AnimatedNumber';

function healthLabel(score) {
  if (score === null || score === undefined) return { text: 'Not run yet', color: 'var(--ink-muted)' };
  if (score >= 85) return { text: 'Thriving', color: 'var(--accent)' };
  if (score >= 65) return { text: 'Steady', color: 'var(--success-fill)' };
  if (score >= 45) return { text: 'Needs review', color: 'var(--warning-fill)' };
  return { text: 'Needs care', color: 'var(--danger-fill)' };
}

/**
 * Animated radial SVG progress ring for Channel Health (SAM) scores.
 */
export default function RadialHealthGauge({ score, size = 104, strokeWidth = 8 }) {
  const clamped =
    score !== null && score !== undefined
      ? Math.max(0, Math.min(100, Number(score)))
      : null;

  const radius = (size - strokeWidth) / 2;
  const circumference = 2 * Math.PI * radius;
  const offset = clamped !== null ? circumference * (1 - clamped / 100) : circumference;
  const meta = healthLabel(clamped);

  return (
    <div
      className="relative inline-flex items-center justify-center shrink-0"
      style={{ width: size, height: size }}
      role="progressbar"
      aria-valuenow={clamped ?? 0}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-label={
        clamped !== null
          ? `Average channel health score ${clamped} out of 100 (${meta.text})`
          : 'No channel health score recorded yet'
      }
    >
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} className="-rotate-90">
        <circle
          cx={size / 2}
          cy={size / 2}
          r={radius}
          fill="none"
          stroke="var(--surface-inset)"
          strokeWidth={strokeWidth}
        />
        {clamped !== null && (
          <motion.circle
            cx={size / 2}
            cy={size / 2}
            r={radius}
            fill="none"
            stroke={meta.color}
            strokeWidth={strokeWidth}
            strokeLinecap="round"
            strokeDasharray={circumference}
            initial={{ strokeDashoffset: circumference }}
            animate={{ strokeDashoffset: offset }}
            transition={{ duration: 0.85, ease: [0.16, 1, 0.3, 1] }}
          />
        )}
      </svg>

      <div className="absolute inset-0 flex flex-col items-center justify-center text-center">
        <span className="font-display text-2xl font-extrabold text-ink leading-none tracking-tight">
          {clamped !== null ? <AnimatedNumber value={clamped} duration={650} /> : 'N/A'}
        </span>
        <span className="text-[10px] font-semibold uppercase tracking-wider text-ink-muted mt-1">
          {meta.text}
        </span>
      </div>
    </div>
  );
}
