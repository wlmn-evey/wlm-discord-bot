import React from 'react';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import BotanicalItemIcon from './BotanicalPouchIcons';
import ChapterSpine from './ChapterSpine';
import ObservatoryStage from './ObservatoryStage';
import TelescopingRibbon from './TelescopingRibbon';

function renderWithPrefs(ui) {
  return render(<PreferencesProvider>{ui}</PreferencesProvider>);
}

describe('WLMN Synthesis primitives', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it('renders bespoke botanical inline SVG icons for all 7 Tomato Game items', () => {
    const items = [
      'Regular Tomato',
      'Rotten Tomato',
      'Spicy Tomato',
      'Mystery Tomato',
      'Golden Tomato',
      'Fresh Basil',
      'Tomato Umbrella',
    ];
    for (const name of items) {
      const { container, unmount } = render(<BotanicalItemIcon name={name} />);
      const svg = container.querySelector('svg');
      expect(svg).not.toBeNull();
      expect(svg).toHaveAttribute('aria-hidden', 'true');
      unmount();
    }
  });

  it('tracks active chapter and dispatches selection in ChapterSpine', async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();
    renderWithPrefs(
      <ChapterSpine
        chapters={[
          { id: 'act-1', numeral: 'I', label: 'Standing & XP' },
          { id: 'act-2', numeral: 'II', label: 'Tomato & Goose' },
        ]}
        activeId="act-1"
        onSelect={onSelect}
      />
    );

    const buttons = screen.getAllByRole('button', { name: /Tomato & Goose/i });
    await user.click(buttons[0]);
    expect(onSelect).toHaveBeenCalledWith('act-2');
  });

  it('renders ObservatoryStage in scroll-sync and locked modes with trajectory SVG', async () => {
    const user = userEvent.setup();
    const onUnlock = vi.fn();
    renderWithPrefs(
      <ObservatoryStage
        isLocked
        onUnlock={onUnlock}
        title="#welcome-desk"
        subtitle="Category: Welcome"
        score={92}
        trajectory={[
          { value: 84, label: 'Check #1' },
          { value: 92, label: 'Check #2' },
        ]}
        trajectoryLabel="Welcome Desk Trajectory"
        checklist={[{ ok: true, text: 'Channel topic is set' }]}
      />
    );

    expect(screen.getAllByText('#welcome-desk').length).toBeGreaterThan(0);
    expect(screen.getAllByRole('img', { name: /Welcome Desk Trajectory/i }).length).toBeGreaterThan(0);

    const unlockButtons = screen.getAllByRole('button', { name: /Return to scroll-sync/i });
    await user.click(unlockButtons[0]);
    expect(onUnlock).toHaveBeenCalledTimes(1);
  });

  it('renders live counters and triggers chapter jumps in TelescopingRibbon', async () => {
    const user = userEvent.setup();
    const onSelectChapter = vi.fn();
    renderWithPrefs(
      <TelescopingRibbon
        title="WLMN Main"
        metrics={[
          { id: 'flags', value: '3', label: 'Open Flags', tone: 'warning' },
          { id: 'sam', value: '84/100', label: 'SAM', tone: 'accent' },
        ]}
        chapters={[
          { id: 'dash-triage', label: 'Triage' },
          { id: 'dash-pulse', label: 'Pulse' },
        ]}
        activeChapterId="dash-triage"
        onSelectChapter={onSelectChapter}
      />
    );

    expect(screen.getByText('WLMN Main')).toBeInTheDocument();
    expect(screen.getByText('84/100')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Pulse' }));
    expect(onSelectChapter).toHaveBeenCalledWith('dash-pulse');
  });
});
