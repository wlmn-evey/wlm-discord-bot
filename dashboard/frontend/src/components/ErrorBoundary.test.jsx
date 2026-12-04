import React, { useState } from 'react';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ErrorBoundary from './ErrorBoundary';

function FaultyChild({ shouldThrow, label = 'Healthy content' }) {
  if (shouldThrow) {
    throw new Error('Synthetic render failure');
  }
  return <div data-testid="healthy-child">{label}</div>;
}

describe('ErrorBoundary', () => {
  let consoleErrorSpy;

  beforeEach(() => {
    consoleErrorSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
  });

  afterEach(() => {
    consoleErrorSpy.mockRestore();
  });

  it('catches child render throws, renders fallback UI with Retry button, and recovers on Retry', async () => {
    const user = userEvent.setup();

    function Harness() {
      const [broken, setBroken] = useState(true);
      return (
        <div>
          <button type="button" onClick={() => setBroken(false)}>
            Fix fault
          </button>
          <ErrorBoundary title="Section crashed">
            <FaultyChild shouldThrow={broken} />
          </ErrorBoundary>
        </div>
      );
    }

    render(<Harness />);

    expect(screen.getByRole('alert')).toBeInTheDocument();
    expect(screen.getByText('Section crashed')).toBeInTheDocument();
    expect(screen.getByText('Synthetic render failure')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /try again/i })).toBeInTheDocument();

    // Fix the underlying fault, then click Try Again
    await user.click(screen.getByRole('button', { name: 'Fix fault' }));
    await user.click(screen.getByRole('button', { name: /try again/i }));

    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.getByTestId('healthy-child')).toHaveTextContent('Healthy content');
  });

  it('resets error state automatically when resetKey changes without remounting via React key', async () => {
    const user = userEvent.setup();

    function DrawerHarness() {
      const [targetId, setTargetId] = useState('member-bad');
      return (
        <div>
          <button type="button" onClick={() => setTargetId('member-good')}>
            Switch member
          </button>
          <ErrorBoundary resetKey={targetId} variant="drawer" title="Dossier failed">
            <FaultyChild
              shouldThrow={targetId === 'member-bad'}
              label={`Dossier for ${targetId}`}
            />
          </ErrorBoundary>
        </div>
      );
    }

    render(<DrawerHarness />);
    expect(screen.getByRole('alert')).toBeInTheDocument();
    expect(screen.getByText('Dossier failed')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Switch member' }));

    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.getByTestId('healthy-child')).toHaveTextContent('Dossier for member-good');
  });

  it('dismisses drawer variant on Escape and calls onReset', async () => {
    const user = userEvent.setup();
    const onReset = vi.fn();

    render(
      <ErrorBoundary variant="drawer" title="Drawer error" onReset={onReset}>
        <FaultyChild shouldThrow />
      </ErrorBoundary>
    );

    expect(screen.getByRole('dialog', { name: 'Drawer error' })).toBeInTheDocument();
    await user.keyboard('{Escape}');
    expect(onReset).toHaveBeenCalledTimes(1);
  });
});
