import React from 'react';
import { formatLocalDateTime, formatRelativeTime, formatUtcTooltip } from '../utils/format';

function TimeDisplay({ value, mode = 'relative', fallback = 'Never', className = '' }) {
  if (!value) {
    return <span className={`text-gray-400 ${className}`}>{fallback}</span>;
  }
  const label = mode === 'local' ? formatLocalDateTime(value) : formatRelativeTime(value);
  const tooltip = formatUtcTooltip(value);

  return (
    <time dateTime={String(value)} title={tooltip} className={className}>
      {label}
    </time>
  );
}

export default TimeDisplay;
