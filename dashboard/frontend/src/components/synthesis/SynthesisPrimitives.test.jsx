import React from 'react';
import { act, fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import { useScrollSpy } from '../../hooks/useScrollSpy';
import BotanicalItemIcon from './BotanicalPouchIcons';
import ChapterSpine from './ChapterSpine';
import ObservatoryStage from './ObservatoryStage';
import TelescopingRibbon from './TelescopingRibbon';

function renderWithPrefs(ui) {
  return render(<PreferencesProvider>{ui}</PreferencesProvider>);
}

describe('WLMN Synthesis primitives', () => {
  const originalMatchMedia = window.matchMedia;

  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    window.matchMedia = originalMatchMedia;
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

  it('tracks active section, uses plain default labels (COPY-01), and dispatches selection in ChapterSpine', async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();
    renderWithPrefs(
      <ChapterSpine
        chapters={[
          { id: 'act-1', numeral: 'I', label: 'Level & XP' },
          { id: 'act-2', numeral: 'II', label: 'Tomato & Goose' },
        ]}
        activeId="act-1"
        onSelect={onSelect}
      />
    );

    expect(screen.getByText('/ MY HUB')).toBeInTheDocument();
    expect(screen.queryByText(/ATLAS/i)).not.toBeInTheDocument();

    const buttons = screen.getAllByRole('button', { name: /Tomato & Goose/i });
    await user.click(buttons[0]);
    expect(onSelect).toHaveBeenCalledWith('act-2');
  });

  it('renders ObservatoryStage once on desktop with plain Channel Health terminology (COPY-02, FE-17)', async () => {
    const user = userEvent.setup();
    const onUnlock = vi.fn();
    renderWithPrefs(
      <ObservatoryStage
        isLocked
        onUnlock={onUnlock}
        eyebrow="LOCKED CHANNEL INSPECTOR"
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

    // Single responsive render: never double-mounts SVG sparklines or buttons
    expect(screen.getAllByText('#welcome-desk')).toHaveLength(1);
    expect(screen.getAllByRole('img', { name: /Welcome Desk Trajectory/i })).toHaveLength(1);
    expect(screen.getByText('SELECTED CHANNEL')).toBeInTheDocument();
    expect(screen.queryByText(/LOCKED CHANNEL/i)).not.toBeInTheDocument();
    expect(screen.queryByText(/Return to scroll-sync/i)).not.toBeInTheDocument();

    const unlockButton = screen.getByRole('button', { name: /Back to category view/i });
    await user.click(unlockButton);
    expect(onUnlock).toHaveBeenCalledTimes(1);
  });

  it('renders mobile ObservatoryStage strip with Pinned Channel label and lazy-mounts body on expand (FE-17)', async () => {
    const user = userEvent.setup();
    window.matchMedia = vi.fn().mockImplementation((query) => ({
      matches: query === '(max-width: 1023px)',
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));

    renderWithPrefs(
      <ObservatoryStage
        isLocked
        onUnlock={vi.fn()}
        title="#study-hall"
        score={88}
        trajectory={[
          { value: 80, label: 'Check #1' },
          { value: 88, label: 'Check #2' },
        ]}
        trajectoryLabel="Study Hall Trajectory"
        checklist={[{ ok: true, text: 'Pinned guidelines present' }]}
      />
    );

    expect(screen.getByText('Pinned Channel')).toBeInTheDocument();
    expect(screen.queryByText('Locked Channel')).not.toBeInTheDocument();
    // Collapsed on mobile -> stageBody is not mounted yet
    expect(screen.queryByRole('img', { name: /Study Hall Trajectory/i })).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /#study-hall/i }));
    expect(screen.getAllByRole('img', { name: /Study Hall Trajectory/i })).toHaveLength(1);
  });

  it('renders live counters, triggers chapter jumps, and updates scroll progress via CSS/transform ref in TelescopingRibbon (FE-15)', async () => {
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

  it('activates the short final section in useScrollSpy when scrolled to container bottom (FE-15)', () => {
    const rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((cb) => {
      cb(performance.now());
      return 1;
    });

    function SpyHarness() {
      const { activeId } = useScrollSpy(['sec-top', 'sec-short-bottom'], {
        scrollContainerId: 'spy-scroll-host',
        offsetPx: 120,
      });
      return (
        <div>
          <span data-testid="active-sec">{activeId}</span>
          <div id="spy-scroll-host">
            <section id="sec-top">Top</section>
            <section id="sec-short-bottom">Short bottom</section>
          </div>
        </div>
      );
    }

    renderWithPrefs(<SpyHarness />);
    const host = document.getElementById('spy-scroll-host');
    const topEl = document.getElementById('sec-top');
    const bottomEl = document.getElementById('sec-short-bottom');

    Object.defineProperty(host, 'scrollHeight', { value: 1000, configurable: true });
    Object.defineProperty(host, 'clientHeight', { value: 600, configurable: true });
    Object.defineProperty(host, 'scrollTop', { value: 400, writable: true, configurable: true });
    host.getBoundingClientRect = () => ({ top: 0 });
    topEl.getBoundingClientRect = () => ({ top: -400 });
    // Even though bottom section top is 520 (> offsetPx 120), scrollTop + clientHeight === scrollHeight!
    bottomEl.getBoundingClientRect = () => ({ top: 520 });

    act(() => {
      fireEvent.scroll(host);
    });

    expect(screen.getByTestId('active-sec')).toHaveTextContent('sec-short-bottom');
    rafSpy.mockRestore();
  });
});
