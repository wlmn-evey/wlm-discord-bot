import React from 'react';
import TimeDisplay from '../TimeDisplay';

/**
 * Lightweight, zero-dependency inline SVG trend chart for server-wide Channel Health scores.
 */
function SamTrendChart({ runs }) {
  if (!runs || runs.length < 2) {
    return (
      <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 text-xs text-gray-400">
        Run at least two channel health checks to see your server&apos;s score trend over time.
      </div>
    );
  }

  const ordered = [...runs].slice(0, 20).reverse();
  const width = 560;
  const height = 140;
  const padX = 28;
  const padY = 16;
  const usableW = width - padX * 2;
  const usableH = height - padY * 2;

  const points = ordered.map((run, idx) => {
    const x = padX + (idx / (ordered.length - 1)) * usableW;
    const clamped = Math.max(0, Math.min(100, Number(run.avg_score) || 0));
    const y = padY + ((100 - clamped) / 100) * usableH;
    return { x, y, run };
  });

  const linePath = points.map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x.toFixed(1)} ${p.y.toFixed(1)}`).join(' ');
  const areaPath = `${linePath} L ${points[points.length - 1].x.toFixed(1)} ${(height - padY).toFixed(1)} L ${points[0].x.toFixed(1)} ${(height - padY).toFixed(1)} Z`;

  const latest = ordered[ordered.length - 1];
  const oldest = ordered[0];
  const diff = Number((latest.avg_score - oldest.avg_score).toFixed(1));

  return (
    <div className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h3 className="text-sm font-semibold text-white">Server Health Trend</h3>
          <p className="text-xs text-gray-400">
            Last {ordered.length} health checks (latest <TimeDisplay value={latest.created_at} />)
          </p>
        </div>
        <span
          className={`px-2.5 py-0.5 rounded-full text-xs font-semibold ${
            diff > 0
              ? 'bg-emerald-900/60 text-emerald-300 border border-emerald-700'
              : diff < 0
                ? 'bg-red-900/60 text-red-300 border border-red-700'
                : 'bg-gray-700 text-gray-300'
          }`}
        >
          {diff > 0 ? `+${diff}` : diff} pts over {ordered.length} checks
        </span>
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="w-full h-36 overflow-visible"
        role="img"
        aria-label="Channel health average score trend chart"
      >
        {[0, 50, 80, 100].map((val) => {
          const y = padY + ((100 - val) / 100) * usableH;
          return (
            <g key={val}>
              <line
                x1={padX}
                x2={width - padX}
                y1={y}
                y2={y}
                stroke="var(--border-subtle)"
                strokeDasharray="3 3"
                strokeWidth="1"
              />
              <text x={2} y={y + 3} fill="var(--ink-muted)" fontSize="9">
                {val}
              </text>
            </g>
          );
        })}
        <path d={areaPath} fill="var(--accent)" fillOpacity="0.14" />
        <path
          d={linePath}
          fill="none"
          stroke="var(--accent)"
          strokeWidth="2.5"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        {points.map((p) => (
          <circle
            key={p.run.id}
            cx={p.x}
            cy={p.y}
            r="3.5"
            fill="var(--accent)"
            stroke="var(--surface-card)"
            strokeWidth="1.5"
          >
            <title>{`Check #${p.run.id}: ${p.run.avg_score}/100 (${p.run.channel_count} channels)`}</title>
          </circle>
        ))}
      </svg>
    </div>
  );
}

export default SamTrendChart;
