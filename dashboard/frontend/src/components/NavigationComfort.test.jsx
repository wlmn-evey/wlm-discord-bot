import React from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { useScrollSpy } from '../hooks/useScrollSpy';
import ComfortControls from './ComfortControls';
import MemberServerPicker from './MemberServerPicker';
import PageGuideLayout from './PageGuideLayout';

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  window.localStorage.clear();
});

it.each([null, { writeText: () => Promise.reject(new Error('Denied')) }])(
  'makes guide commands selectable when clipboard access fails (%s)',
  async clipboard => {
    vi.stubGlobal('navigator', { clipboard });
    render(<PageGuideLayout title="Channels" pageKey="channels"><p>Channels list</p></PageGuideLayout>);
    const trigger = screen.getByRole('button', { name: 'Page Guide' });
    fireEvent.click(trigger);
    const guide = await screen.findByRole('complementary');
    expect(guide).toHaveFocus();
    expect(trigger).toHaveAttribute('aria-controls', guide.id);
    expect(guide.compareDocumentPosition(screen.getByText('Channels list')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Copy /lock' }));
    expect(await screen.findByText(/Select the command and copy it manually/)).toBeVisible();
    expect(screen.queryByText('Command copied.')).toBeNull();
    fireEvent.keyDown(guide, { key: 'Escape' });
    expect(trigger).toHaveFocus();
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
  }
);

it('confirms copy only once the browser accepts the command', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  render(<PageGuideLayout title="Channels" pageKey="channels" defaultOpen />);
  fireEvent.click(screen.getByRole('button', { name: 'Copy /lock' }));
  expect(await screen.findByText('Command copied.')).toBeInTheDocument();
  expect(writeText).toHaveBeenCalledWith('/lock');
});

it('keeps comfort settings inside the viewport on a narrow phone and after rotating', () => {
  vi.stubGlobal('innerWidth', 320);
  vi.stubGlobal('innerHeight', 560);
  render(<ComfortControls />);
  const trigger = screen.getByRole('button', { name: /sensory comfort/i });
  let rect = { left: 22, right: 108, top: 60, bottom: 100 };
  trigger.parentElement.getBoundingClientRect = () => rect;
  fireEvent.click(trigger);
  const panel = screen.getByRole('dialog');
  Object.defineProperties(panel, {
    offsetWidth: { value: 288 },
    scrollHeight: { value: 360 },
  });
  fireEvent(window, new Event('resize'));
  expect(panel.style.left).toBe('-10px');
  expect(panel.style.maxHeight).toBe('440px');
  vi.stubGlobal('innerHeight', 320);
  vi.stubGlobal('innerWidth', 560);
  rect = { left: 400, right: 512, top: 222, bottom: 262 };
  fireEvent(window, new Event('resize'));
  expect(panel.style.top).toBe('auto');
  expect(panel.style.maxHeight).toBe('202px');
});

it('places and focuses a section below a wrapped sticky ribbon', () => {
  function Page() {
    const { jumpTo } = useScrollSpy(['a'], { scrollContainerId: 'scroller' });
    return (
      <div id="scroller">
        <button data-section-bar="" style={{ position: 'sticky' }} onClick={() => jumpTo('a')}>Jump</button>
        <section id="a">Target</section>
      </div>
    );
  }
  render(<Page />);
  const button = screen.getByRole('button', { name: 'Jump' });
  const target = screen.getByText('Target');
  const host = button.parentElement;
  host.scrollTo = vi.fn();
  host.getBoundingClientRect = () => ({ top: 100 });
  button.getBoundingClientRect = () => ({ height: 166 });
  target.getBoundingClientRect = () => ({ top: 600 });
  fireEvent.click(button);
  expect(target).toHaveFocus();
  expect(host.scrollTo).toHaveBeenCalledWith({ top: 322, behavior: 'smooth' });
});

const primary = { name: 'My server', guild_id: '200000000000000001' };
function picker(selected) {
  const choose = vi.fn();
  const active = vi.fn();
  vi.stubGlobal('fetch', vi.fn(async () => Response.json({
    guilds: [primary], primary_guild_id: primary.guild_id,
  })));
  render(<MemberServerPicker enabled selectedGuildId={selected} onSelectGuild={choose} onActiveGuildChange={active} />);
  return { choose, active };
}

it.each(['', 'bad-id', '200000000000000002'])('keeps explicit server selection "%s" until the member chooses', async selected => {
  const { choose, active } = picker(selected);
  const select = await screen.findByRole('combobox');
  expect(active).toHaveBeenLastCalledWith(null);
  expect(choose).not.toHaveBeenCalled();
  expect(select).toHaveValue(selected.length === 18 ? selected : '');
  fireEvent.change(select, { target: { value: primary.guild_id } });
  expect(choose).toHaveBeenCalledWith(primary.guild_id, primary, { replace: false });
});

it('uses the primary server if the member did not supply a server', async () => {
  const { choose, active } = picker(null);
  await waitFor(() => expect(active).toHaveBeenCalledWith(primary));
  expect(choose).toHaveBeenCalledWith(primary.guild_id, primary, { replace: true, isPrimaryFallback: true });
});
