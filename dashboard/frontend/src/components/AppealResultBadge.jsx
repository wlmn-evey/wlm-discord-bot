import React from 'react';
import { appealResult } from '../utils/appeals';

export default function AppealResultBadge({ result }) {
  const { label, tone } = appealResult(result);
  return (
    <span className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold ${tone}`}>
      {label}
    </span>
  );
}
