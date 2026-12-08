import React from 'react';

export function SkeletonLine({ className = 'h-4 w-full' }) {
  return <div aria-hidden="true" className={`wlm-skeleton ${className}`} />;
}

export function SkeletonCard({ lines = 2, className = '' }) {
  return (
    <div
      aria-hidden="true"
      className={`wlm-ledger rounded-xl p-5 space-y-3 ${className}`}
    >
      <div className="flex items-center justify-between gap-3">
        <SkeletonLine className="h-3.5 w-28" />
        <SkeletonLine className="h-5 w-5 rounded-md" />
      </div>
      <SkeletonLine className="h-7 w-24" />
      {lines > 1 && <SkeletonLine className="h-3.5 w-3/4" />}
    </div>
  );
}

export function LedgerSkeleton({ rows = 5, className = '', label = 'Loading...' }) {
  return (
    <div
      role="status"
      aria-label={label}
      className={`wlm-ledger rounded-xl divide-y divide-line overflow-hidden ${className}`.trim()}
    >
      {Array.from({ length: Math.max(1, rows) }, (_, idx) => (
        <div key={idx} className="px-5 py-3.5 flex items-center justify-between gap-4">
          <div className="space-y-2 flex-1 min-w-0">
            <SkeletonLine className="h-4 w-48 max-w-full" />
            <SkeletonLine className="h-3 w-72 max-w-full" />
          </div>
          <SkeletonLine className="h-6 w-20 rounded-lg shrink-0" />
        </div>
      ))}
    </div>
  );
}

export function OverviewSkeleton() {
  return (
    <div role="status" aria-label="Loading server overview" className="space-y-6">
      <div className="wlm-ledger rounded-xl p-5 space-y-3">
        <SkeletonLine className="h-4 w-44" />
        <SkeletonLine className="h-3.5 w-72 max-w-full" />
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3 pt-1">
          <SkeletonLine className="h-16 w-full rounded-xl" />
          <SkeletonLine className="h-16 w-full rounded-xl" />
        </div>
      </div>
      <div className="grid grid-cols-1 sm:grid-cols-3 gap-4">
        <SkeletonCard />
        <SkeletonCard />
        <SkeletonCard />
      </div>
      <div className="wlm-ledger rounded-xl p-5 space-y-3">
        <SkeletonLine className="h-4 w-48" />
        <SkeletonLine className="h-12 w-full rounded-xl" />
        <SkeletonLine className="h-12 w-full rounded-xl" />
      </div>
    </div>
  );
}
