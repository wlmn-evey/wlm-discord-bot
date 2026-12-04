import React from 'react';
import { render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import TimeDisplay from './TimeDisplay';

describe('TimeDisplay', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-06-15T12:00:00Z'));
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('renders a semantic <time> element with relative label and UTC tooltip for valid ISO timestamps', () => {
    render(<TimeDisplay value="2026-06-15T11:50:00Z" />);

    const timeEl = screen.getByText('10m ago');
    expect(timeEl.tagName).toBe('TIME');
    expect(timeEl).toHaveAttribute('datetime', '2026-06-15T11:50:00Z');
    expect(timeEl.getAttribute('title')).toContain('UTC: 2026-06-15 11:50:00');
  });

  it('supports SQLite UTC timestamps and local display mode', () => {
    render(<TimeDisplay value="2026-06-15 10:00:00" mode="local" />);

    const timeEl = document.querySelector('time');
    expect(timeEl).not.toBeNull();
    expect(timeEl.textContent).not.toBe('Never');
    expect(timeEl.textContent).not.toBe('Unknown');
    expect(timeEl.getAttribute('title')).toContain('UTC: 2026-06-15 10:00:00');
  });

  it('renders "Never" for null, undefined, or empty string values', () => {
    const { rerender } = render(<TimeDisplay value={null} />);
    expect(screen.getByText('Never')).toBeInTheDocument();

    rerender(<TimeDisplay value={undefined} />);
    expect(screen.getByText('Never')).toBeInTheDocument();

    rerender(<TimeDisplay value="" fallback="Not scheduled" />);
    expect(screen.getByText('Not scheduled')).toBeInTheDocument();
  });

  it('guards against the iso= prop typo bug (requires value=, not iso=)', () => {
    const { rerender } = render(<TimeDisplay iso="2026-06-15T11:55:00Z" />);
    // Passing the wrong `iso` prop leaves `value` undefined and degrades to "Never"
    expect(screen.getByText('Never')).toBeInTheDocument();
    expect(document.querySelector('time')).toBeNull();

    // Passing the correct `value` prop renders the live timestamp
    rerender(<TimeDisplay value="2026-06-15T11:55:00Z" />);
    expect(screen.getByText('5m ago')).toBeInTheDocument();
    expect(document.querySelector('time')).toHaveAttribute('datetime', '2026-06-15T11:55:00Z');
  });
});
