import React from 'react';
import { motion } from 'motion/react';
import AnimatedNumber from './AnimatedNumber';

function healthLabel(score, variant = 'default') {
  const isLagoon = variant === 'lagoon';
  if (score === null || score === undefined) {
    return {
      text: 'Not run yet',
      color: isLagoon ? 'var(--band-lagoon-muted)' : 'var(--ink-muted)',
    };
  }
  if (score >= 85) {
    return {
      text: 'Thriving',
      color: isLagoon ? 'var(--band-lagoon-accent)' : 'var(--accent)',
    };
  }
  if (score >= 65) {
    return {
      text: 'Steady',
      color: isLagoon ? 'var(--band-lagoon-accent)' : 'var(--success-fill)',
    };
  }
  if (score >= 45) {
    return {
      text: 'Needs review',
      color: isLagoon ? 'var(--band-lagoon-warm)' : 'var(--warning-fill)',
    };
  }
  return {
    text: 'Needs care',
    color: isLagoon ? 'var(--band-lagoon-warm)' : 'var(--danger-fill)',
  };
}

/**
 * Animated radial SVG progress ring for Channel Health (SAM) scores.
 * Supports `variant="lagoon"` for high-contrast rendering inside Deep Lagoon Observatory bands.
 */
export default function RadialHealthGauge({
  score,
  size = 104,
  strokeWidth = 8,
  variant = 'default',
}) {
  const clamped =
    score !== null && score !== undefined
      ? Math.max(0, Math.min(100, Number(score)))
      : null;

  const radius = (size - strokeWidth) / 2;
  const circumference = 2 * Math.PI * radius;
  const offset = clamped !== null ? circumference * (1 - clamped / 100) : circumference;
  const meta = healthLabel(clamped, variant);
  const isLagoon = variant === 'lagoon';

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
          stroke={isLagoon ? 'var(--band-lagoon-surface)' : 'var(--surface-inset)'}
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
        <span
          className={`font-display ${size >= 120 ? 'text-3xl' : 'text-2xl'} font-extrabold leading-none tracking-tight ${
            isLagoon ? 'text-band-lagoon-ink' : 'text-ink'
          }`}
        >
          {clamped !== null ? <AnimatedNumber value={clamped} duration={550} /> : 'N/A'}
        </span>
        <span
          className={`text-[11px] font-semibold uppercase tracking-wider mt-1 ${
            isLagoon ? 'text-band-lagoon-muted' : 'text-ink-muted'
          }`}
        >
          {meta.text}
        </span>
      </div>
    </div>
  );
}
