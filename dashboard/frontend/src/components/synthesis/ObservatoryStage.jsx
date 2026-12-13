import React, { useEffect, useState } from 'react';
import { ChevronDownIcon } from '@heroicons/react/24/outline';
import RadialHealthGauge from '../RadialHealthGauge';

function useIsDesktopLg() {
  const [isDesktop, setIsDesktop] = useState(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return true;
    }
    const mq = window.matchMedia('(max-width: 1023px)');
    return mq ? !mq.matches : true;
  });

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
      return undefined;
    }
    const mq = window.matchMedia('(max-width: 1023px)');
    if (!mq) return undefined;
    const sync = () => setIsDesktop(!mq.matches);
    sync();
    if (typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', sync);
      return () => mq.removeEventListener('change', sync);
    }
    mq.addListener?.(sync);
    return () => mq.removeListener?.(sync);
  }, []);

  return isDesktop;
}

/**
 * Channel Health sticky detail panel:
 * Deep Lagoon Slate diagnostic panel paired with the scrolling channel list on the left.
 * Displays the category currently in view or pins a clicked channel with its trajectory and
 * checklist. Renders a single responsive branch so gauges and animations never double-mount.
 */
export function ObservatoryStage({
  eyebrow = 'CHANNEL HEALTH',
  modeLabel = 'Category Summary',
  isLocked = false,
  onUnlock,
  title,
  subtitle,
  score,
  deltaText = null,
  deltaPositive = null,
  stats = [],
  trajectory = [],
  trajectoryLabel = 'Health Trajectory',
  trajectoryLoading = false,
  trajectoryError = null,
  checklist = [],
  checklistTitle = 'What Needs Tuning',
  primaryAction = null,
  footerText = null,
  className = '',
}) {
  const [mobileExpanded, setMobileExpanded] = useState(false);
  const isDesktopLg = useIsDesktopLg();
  const displayEyebrow =
    isLocked && eyebrow === 'LOCKED CHANNEL INSPECTOR' ? 'SELECTED CHANNEL' : eyebrow;

  const renderSparkline = () => {
    if (trajectoryLoading) {
      return (
        <div className="h-24 flex items-center justify-center text-xs text-band-lagoon-muted border border-band-lagoon-line/60 rounded-lg">
          Loading channel trajectory...
        </div>
      );
    }
    if (trajectoryError) {
      return (
        <div className="py-3 px-3 text-xs text-band-lagoon-warm border border-band-lagoon-line/80 rounded-lg bg-band-lagoon-surface">
          Could not load earlier checks: {trajectoryError}
        </div>
      );
    }
    if (!trajectory || trajectory.length < 2) {
      return (
        <div className="h-20 flex items-center justify-center text-xs text-band-lagoon-muted border border-band-lagoon-line/60 rounded-lg px-3 text-center">
          Run at least two health checks to plot the trajectory line.
        </div>
      );
    }

    const width = 320;
    const height = 90;
    const padL = 30;
    const padR = 10;
    const padT = 14;
    const padB = 16;
    const usableW = width - padL - padR;
    const usableH = height - padT - padB;

    const pts = trajectory.map((pt, idx) => {
      const val = Math.max(0, Math.min(100, Number(pt.value) || 0));
      const x = padL + (idx / (trajectory.length - 1)) * usableW;
      const y = padT + ((100 - val) / 100) * usableH;
      return { x, y, val, label: pt.label || '' };
    });

    const line = pts
      .map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x.toFixed(1)} ${p.y.toFixed(1)}`)
      .join(' ');
    const baseY = (height - padB).toFixed(1);
    const area = `${line} L ${pts[pts.length - 1].x.toFixed(1)} ${baseY} L ${pts[0].x.toFixed(1)} ${baseY} Z`;

    return (
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="w-full h-24 overflow-visible"
        role="img"
        aria-label={trajectoryLabel}
      >
        {[0, 50, 100].map((tick) => {
          const y = padT + ((100 - tick) / 100) * usableH;
          return (
            <g key={tick}>
              <line
                x1={padL}
                x2={width - padR}
                y1={y}
                y2={y}
                stroke="var(--band-lagoon-border)"
                strokeDasharray="3 3"
                strokeWidth="1"
              />
              <text
                x={0}
                y={y + 4}
                fill="var(--band-lagoon-muted)"
                fontSize="11"
                fontFamily="var(--font-mono)"
              >
                {tick}
              </text>
            </g>
          );
        })}
        <path d={area} fill="var(--band-lagoon-accent)" fillOpacity="0.16" />
        <path
          d={line}
          fill="none"
          stroke="var(--band-lagoon-accent)"
          strokeWidth="2.25"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        {pts.map((p, idx) => (
          <circle
            key={`${p.x}-${idx}`}
            cx={p.x}
            cy={p.y}
            r={idx === pts.length - 1 ? 4 : 2.6}
            fill={idx === pts.length - 1 ? 'var(--band-lagoon-ink)' : 'var(--band-lagoon-bg)'}
            stroke="var(--band-lagoon-accent)"
            strokeWidth="2"
          >
            {p.label && <title>{p.label}</title>}
          </circle>
        ))}
      </svg>
    );
  };

  const stageBody = (
    <div className="space-y-6">
      {/* Header & Pinned State */}
      <div className="space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-band-lagoon-muted">
            {displayEyebrow}
          </span>
          {isLocked && onUnlock ? (
            <button
              type="button"
              onClick={onUnlock}
              className="text-xs font-semibold text-band-lagoon-accent hover:underline"
            >
              Back to category view
            </button>
          ) : (
            <span className="text-[11px] font-medium text-band-lagoon-accent">{modeLabel}</span>
          )}
        </div>
        <h2 className="font-display text-xl font-bold tracking-tight text-band-lagoon-ink break-words">
          {title}
        </h2>
        {subtitle && <p className="text-xs text-band-lagoon-muted leading-relaxed">{subtitle}</p>}
      </div>

      {/* Centerpiece Radial Gauge */}
      <div className="flex flex-col items-center justify-center py-2 gap-2 border-y border-band-lagoon-line/75">
        <RadialHealthGauge score={score} size={136} strokeWidth={11} variant="lagoon" />
        {deltaText && (
          <span
            className={`font-mono text-xs font-semibold ${
              deltaPositive === true
                ? 'text-band-lagoon-accent'
                : deltaPositive === false
                  ? 'text-band-lagoon-warm'
                  : 'text-band-lagoon-muted'
            }`}
          >
            {deltaText}
          </span>
        )}
      </div>

      {/* Inline Hairline Metrics */}
      {stats.length > 0 && (
        <dl className="grid grid-cols-2 gap-x-4 gap-y-3 text-xs">
          {stats.map((s) => (
            <div key={s.label} className="space-y-0.5">
              <dt className="text-band-lagoon-muted">{s.label}</dt>
              <dd className="font-mono text-sm font-bold text-band-lagoon-ink tabular-nums">
                {s.value}
              </dd>
            </div>
          ))}
        </dl>
      )}

      {/* Trajectory Sparkline */}
      <div className="space-y-2 pt-2 border-t border-band-lagoon-line/75">
        <div className="flex items-center justify-between text-xs">
          <span className="font-semibold text-band-lagoon-ink">{trajectoryLabel}</span>
          {trajectory.length >= 2 && (
            <span className="font-mono text-[11px] text-band-lagoon-muted">
              {trajectory.length} checks
            </span>
          )}
        </div>
        {renderSparkline()}
      </div>

      {/* Actionable Checklist */}
      <div className="space-y-2.5 pt-2 border-t border-band-lagoon-line/75">
        <h3 className="font-display text-sm font-bold text-band-lagoon-ink">{checklistTitle}</h3>
        <ul className="space-y-2 text-xs">
          {checklist.map((item, idx) => (
            <li key={idx} className="flex items-start gap-2.5 leading-relaxed">
              <span
                aria-hidden="true"
                className={`mt-0.5 inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-sm border text-[10px] font-bold ${
                  item.ok
                    ? 'border-band-lagoon-accent text-band-lagoon-accent'
                    : 'border-band-lagoon-warm text-band-lagoon-warm'
                }`}
              >
                {item.ok ? '✓' : '!'}
              </span>
              <span className="text-band-lagoon-ink/92">{item.text}</span>
            </li>
          ))}
        </ul>
      </div>

      {primaryAction && <div className="pt-1">{primaryAction}</div>}

      {footerText && (
        <p className="pt-3 border-t border-band-lagoon-line/60 text-[11px] text-band-lagoon-muted">
          {footerText}
        </p>
      )}
    </div>
  );

  return (
    <div className={`w-full h-full ${className}`}>
      {isDesktopLg ? (
        /* Desktop Full-Bleed Sticky Channel Health Column (lg+) */
        <aside
          aria-label="Channel Health details"
          className="h-full wlm-band-lagoon border-l border-band-lagoon-line"
        >
          <div className="sticky top-0 p-6 xl:p-7 max-h-[calc(100vh-56px)] overflow-y-auto wlm-no-scrollbar">
            {stageBody}
          </div>
        </aside>
      ) : (
        /* Compact Pinned Mobile Strip (< lg) */
        <div data-section-bar="" className="sticky top-0 z-20 wlm-band-lagoon border-b border-band-lagoon-line">
          <button
            type="button"
            aria-expanded={mobileExpanded}
            onClick={() => setMobileExpanded((v) => !v)}
            className="w-full px-4 py-3 flex items-center justify-between gap-3 text-left"
          >
            <div className="min-w-0">
              <span className="font-mono text-[11px] uppercase tracking-[0.1em] text-band-lagoon-muted block">
                {isLocked ? 'Pinned Channel' : 'Category Summary'}
              </span>
              <span className="font-display text-sm font-bold text-band-lagoon-ink truncate block">
                {title}
              </span>
            </div>
            <div className="flex items-center gap-2.5 shrink-0">
              <span className="font-mono text-sm font-bold text-band-lagoon-accent tabular-nums">
                {score !== null && score !== undefined ? `${score}/100` : 'N/A'}
              </span>
              <ChevronDownIcon
                className={`h-4 w-4 text-band-lagoon-muted transition-transform duration-200 ${
                  mobileExpanded ? 'rotate-180' : ''
                }`}
                aria-hidden="true"
              />
            </div>
          </button>
          <div
            className="wlm-accordion"
            data-open={mobileExpanded ? 'true' : 'false'}
            aria-hidden={!mobileExpanded}
            inert={!mobileExpanded}
          >
            <div>
              {mobileExpanded && (
                <div className="px-4 pb-5 pt-2 border-t border-band-lagoon-line/70">
                  {stageBody}
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

export default ObservatoryStage;
