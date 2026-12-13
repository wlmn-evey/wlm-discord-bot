import React from 'react';

export function queueState(queue, label) {
  if (queue.data) return null;
  if (!queue.error) {
    return <p role="status" className="p-6 text-sm text-ink-muted">Loading {label}...</p>;
  }
  return (
    <div role="alert" className="bg-card p-6 text-sm space-y-3">
      <p className="text-clay-ink">Could not load {label}. {queue.error}</p>
      <button type="button" className="text-accent-ink font-semibold underline" onClick={queue.refresh}>
        Try again
      </button>
    </div>
  );
}
