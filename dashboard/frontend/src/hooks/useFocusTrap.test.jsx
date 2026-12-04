import React, { useRef, useState } from 'react';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it } from 'vitest';
import { useFocusTrap } from './useFocusTrap';
import { useModalEscape } from '../components/modalStack';

function TestModal({ open, onClose, title, busy = false, children }) {
  const containerRef = useRef(null);
  useFocusTrap(containerRef, open);
  useModalEscape(open, onClose, busy);

  if (!open) return null;
  return (
    <div ref={containerRef} role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}>
      {children}
    </div>
  );
}

describe('useFocusTrap & modalStack LIFO Escape', () => {
  it('cycles Tab and Shift+Tab inside an open modal and restores focus to trigger on close', async () => {
    const user = userEvent.setup();

    function SingleModalHarness() {
      const [open, setOpen] = useState(false);
      return (
        <div>
          <button type="button" onClick={() => setOpen(true)}>
            Open Dialog
          </button>
          <button type="button">Outside Button</button>
          <TestModal open={open} onClose={() => setOpen(false)} title="Settings Modal">
            <button type="button">First Control</button>
            <input type="text" aria-label="Middle Input" />
            <button type="button" onClick={() => setOpen(false)}>
              Close Modal
            </button>
          </TestModal>
        </div>
      );
    }

    render(<SingleModalHarness />);

    const trigger = screen.getByRole('button', { name: 'Open Dialog' });
    await user.click(trigger);

    const first = screen.getByRole('button', { name: 'First Control' });
    const middle = screen.getByRole('textbox', { name: 'Middle Input' });
    const last = screen.getByRole('button', { name: 'Close Modal' });

    // Initial focus moves to first focusable control inside the modal
    await waitFor(() => expect(first).toHaveFocus());

    // Shift+Tab from first wraps cleanly to last
    await user.tab({ shift: true });
    expect(last).toHaveFocus();

    // Tab from last wraps cleanly back to first
    await user.tab();
    expect(first).toHaveFocus();

    // Normal Tab moves forward within the modal
    await user.tab();
    expect(middle).toHaveFocus();

    // Closing restores focus to the trigger element
    await user.click(last);
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it('closes nested modals in strict LIFO order on Escape and respects busy lock', async () => {
    const user = userEvent.setup();

    function NestedModalsHarness() {
      const [outerOpen, setOuterOpen] = useState(false);
      const [innerOpen, setInnerOpen] = useState(false);
      const [innerBusy, setInnerBusy] = useState(false);

      return (
        <div>
          <button type="button" onClick={() => setOuterOpen(true)}>
            Open Outer
          </button>

          <TestModal open={outerOpen} onClose={() => setOuterOpen(false)} title="Outer Modal">
            <button type="button" onClick={() => setInnerOpen(true)}>
              Open Inner
            </button>
            <button type="button" onClick={() => setOuterOpen(false)}>
              Close Outer
            </button>
          </TestModal>

          <TestModal
            open={innerOpen}
            onClose={() => setInnerOpen(false)}
            title="Inner Modal"
            busy={innerBusy}
          >
            <button type="button" onClick={() => setInnerBusy((b) => !b)}>
              Toggle Busy
            </button>
            <button type="button" onClick={() => setInnerOpen(false)}>
              Close Inner
            </button>
          </TestModal>
        </div>
      );
    }

    render(<NestedModalsHarness />);

    const openOuterBtn = screen.getByRole('button', { name: 'Open Outer' });
    await user.click(openOuterBtn);
    const openInnerBtn = screen.getByRole('button', { name: 'Open Inner' });
    await waitFor(() => expect(openInnerBtn).toHaveFocus());

    await user.click(openInnerBtn);
    expect(screen.getByRole('dialog', { name: 'Outer Modal' })).toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Inner Modal' })).toBeInTheDocument();

    const toggleBusyBtn = screen.getByRole('button', { name: 'Toggle Busy' });
    await waitFor(() => expect(toggleBusyBtn).toHaveFocus());

    // While top modal is busy, Escape must not close inner OR leak to outer
    await user.click(toggleBusyBtn);
    await user.keyboard('{Escape}');
    expect(screen.getByRole('dialog', { name: 'Inner Modal' })).toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Outer Modal' })).toBeInTheDocument();

    // Unblock busy: first Escape closes ONLY Inner Modal and restores focus to Open Inner button
    await user.click(toggleBusyBtn);
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog', { name: 'Inner Modal' })).not.toBeInTheDocument();
    expect(screen.getByRole('dialog', { name: 'Outer Modal' })).toBeInTheDocument();
    expect(openInnerBtn).toHaveFocus();

    // Second Escape closes Outer Modal and restores focus to Open Outer button
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog', { name: 'Outer Modal' })).not.toBeInTheDocument();
    expect(openOuterBtn).toHaveFocus();
  });
});
