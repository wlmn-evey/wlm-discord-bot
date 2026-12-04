import React from 'react';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { ToastProvider } from '../context/ToastProvider';
import { useToast } from '../context/ToastContext';

function ToastTriggers({ onUndo }) {
  const toast = useToast();
  return (
    <div>
      <button type="button" onClick={() => toast.error('Database write failed')}>
        Trigger Error
      </button>
      <button
        type="button"
        onClick={() =>
          toast.success('Marked member as engaged.', 8500, {
            label: 'Undo',
            onClick: onUndo,
          })
        }
      >
        Trigger Success
      </button>
    </div>
  );
}

describe('ToastProvider live region semantics', () => {
  it('uses role="region" without nested aria-live on the outer container, and renders error toasts as assertive alerts', async () => {
    const user = userEvent.setup();
    const onUndo = vi.fn();

    render(
      <ToastProvider>
        <ToastTriggers onUndo={onUndo} />
      </ToastProvider>
    );

    const outerRegion = screen.getByRole('region', { name: 'Notifications' });
    expect(outerRegion).not.toHaveAttribute('aria-live');

    // Error toast renders with role="alert" and aria-live="assertive"
    await user.click(screen.getByRole('button', { name: 'Trigger Error' }));
    const alertToast = screen.getByRole('alert');
    expect(alertToast).toHaveAttribute('aria-live', 'assertive');
    expect(alertToast).toHaveAttribute('aria-atomic', 'true');
    expect(alertToast).toHaveTextContent('Database write failed');
    expect(outerRegion).toContainElement(alertToast);

    // Success toast renders with role="status" and aria-live="polite"
    await user.click(screen.getByRole('button', { name: 'Trigger Success' }));
    const statusToast = screen.getByRole('status');
    expect(statusToast).toHaveAttribute('aria-live', 'polite');
    expect(statusToast).toHaveTextContent('Marked member as engaged.');

    // Clicking Undo invokes the callback and dismisses the success toast
    await user.click(screen.getByRole('button', { name: 'Undo' }));
    expect(onUndo).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(screen.queryByRole('status')).not.toBeInTheDocument();
    });

    // Error toast remains until dismissed
    expect(screen.getByRole('alert')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Dismiss notification' }));
    await waitFor(() => {
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    });
  });
});
