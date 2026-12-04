import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';
import { PreferencesProvider } from '../context/PreferencesProvider';
import MemberPortalHeader from './MemberPortalHeader';

describe('MemberPortalHeader & ComfortControls popover', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  function renderHeader(props = {}) {
    return render(
      <MemoryRouter>
        <PreferencesProvider>
          <MemberPortalHeader activePortal="portal" {...props} />
        </PreferencesProvider>
      </MemoryRouter>
    );
  }

  it('does not apply overflow-hidden to <header> so ComfortControls popover is never clipped', () => {
    renderHeader();

    const header = screen.getByRole('banner');
    expect(header.className).not.toMatch(/\boverflow-hidden\b/);

    // Decorative ambient backdrop isolates its own overflow-hidden clip layer
    const backdrop = header.querySelector('[aria-hidden="true"]');
    expect(backdrop).not.toBeNull();
    expect(backdrop.className).toMatch(/\boverflow-hidden\b/);
  });

  it('opens and closes the ComfortControls popover cleanly and supports keyboard radiogroup navigation', async () => {
    const user = userEvent.setup();
    renderHeader({ selectedGuildId: '123456789012345678' });

    const comfortBtn = screen.getByRole('button', {
      name: /display and sensory comfort settings/i,
    });
    expect(comfortBtn).toHaveAttribute('aria-expanded', 'false');

    await user.click(comfortBtn);
    expect(comfortBtn).toHaveAttribute('aria-expanded', 'true');

    const dialog = screen.getByRole('dialog', {
      name: /display and sensory comfort settings/i,
    });
    expect(dialog).toBeInTheDocument();

    // Appearance radiogroup supports roving tabIndex + arrow keys
    const lightRadio = screen.getByRole('radio', { name: 'Light' });
    const darkRadio = screen.getByRole('radio', { name: 'Dark' });
    expect(lightRadio).toHaveAttribute('aria-checked', 'true');
    expect(lightRadio).toHaveAttribute('tabindex', '0');
    expect(darkRadio).toHaveAttribute('tabindex', '-1');

    lightRadio.focus();
    await user.keyboard('{ArrowRight}');
    expect(darkRadio).toHaveAttribute('aria-checked', 'true');
    expect(darkRadio).toHaveFocus();

    // Calm Motion switch & Spacing Density radiogroup are visible inside the popover
    expect(screen.getByRole('switch')).toBeInTheDocument();
    expect(screen.getByRole('radiogroup', { name: /spacing density/i })).toBeInTheDocument();

    // Escape closes the popover cleanly
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(
        screen.queryByRole('dialog', { name: /display and sensory comfort settings/i })
      ).not.toBeInTheDocument();
    });
    expect(comfortBtn).toHaveAttribute('aria-expanded', 'false');
  });
});
