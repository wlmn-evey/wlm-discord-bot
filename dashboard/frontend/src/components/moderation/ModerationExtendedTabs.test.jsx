import React from 'react';
import { render, screen } from '@testing-library/react';
import { expect, it, vi } from 'vitest';
import { TempBansTab } from './ModerationExtendedTabs';

vi.mock('../../context/ToastContext', () => ({ useToast: () => ({}) }));
vi.mock('../TimeDisplay', () => ({ default: ({ value }) => <time>{value}</time> }));

it('keeps an uncertain ban visible without enabling early lift until confirmed', () => {
  const timer = {
    id: 11,
    user_id: '123',
    user_name: 'Casey',
    case_id: 7,
    reason: 'Test reason',
    expires_at: '2026-12-12T00:00:00Z',
    moderator_name: 'Moderator',
  };
  const { rerender } = render(<TempBansTab tempBans={[{ ...timer, confirmation_pending: true }]} />);
  expect(screen.getByText(/Awaiting verification/)).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Case #7' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Unban Early' }).disabled).toBe(true);
  rerender(<TempBansTab tempBans={[{ ...timer, confirmation_pending: false }]} />);
  expect(screen.queryByText(/Awaiting verification/)).toBeNull();
  expect(screen.getByRole('button', { name: 'Unban Early' }).disabled).toBe(false);
});
