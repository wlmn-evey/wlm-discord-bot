import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { DossierContext } from '../context/DossierContext';
import { GuildContext } from '../context/GuildContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import WelcomeWagon from './WelcomeWagon';

describe('WelcomeWagon paginated KPI and tab counts', () => {
  beforeEach(() => {
    api.setActiveGuildId('555111222333444555');
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('shows paginated totals and distinguishes a failed waiting room from an empty one', async () => {
    let waitingRoomUnavailable = false;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/welcome-wagon/new-members') {
        return {
          bot_connected: true,
          graduation_threshold: 50,
          ready_count: 14,
          queued_count: 0,
          total: 142,
          limit: 100,
          offset: 0,
          pending_queue: [],
          members: [
            {
              id: '1',
              name: 'alice',
              display_name: 'Alice',
              avatar_url: 'https://example.com/1.png',
              message_count: 60,
              ready_for_graduation: true,
              graduation_queued: false,
              joined_at: '2026-12-01T00:00:00Z',
            },
          ],
        };
      }
      if (path === '/api/welcome-wagon/queue?limit=100&offset=1') {
        return {
          counts: { pending: 1, claimed: 1, engaged: 0, escalated: 0, falling_off: 0, claimed_by_me: 0 },
          total: 2,
          items: [
            { user_id: '2', display_name: 'Bob', status: 'claimed' },
            { user_id: '3', display_name: 'Dee', status: 'pending' },
          ],
        };
      }
      if (path === '/api/welcome-wagon/queue') {
        return {
          bot_connected: true,
          counts: { pending: 38, claimed: 0, engaged: 0, escalated: 0, falling_off: 4, claimed_by_me: 0 },
          total: 125,
          limit: 100,
          offset: 0,
          items: [
            {
              user_id: '2',
              display_name: 'Bob',
              status: 'pending',
              claimed_by: null,
              notes: '',
            },
          ],
        };
      }
      if (path === '/api/welcome-wagon/waiting-room') {
        if (waitingRoomUnavailable) throw new Error('Waiting room request failed');
        return { count: 7, members: [] };
      }
      if (path.startsWith('/api/welcome-wagon/history')) {
        return { total_count: 19, logs: [] };
      }
      return {};
    });

    const guildMeta = {
      guildId: '555111222333444555',
      guildName: 'Oakridge Makers',
      botConnected: true,
      channels: [],
      roles: [],
      getRole: () => null,
      getChannel: () => null,
    };

    const guildCtx = {
      connectedGuilds: [{ guild_id: '555111222333444555', name: 'Oakridge Makers', setup_completed: true }],
      invitableGuilds: [],
      primaryGuildId: '555111222333444555',
      botClientId: '999',
      allowlistEnabled: false,
      isBotOwner: false,
      selectedGuildId: '555111222333444555',
      activeGuild: { guild_id: '555111222333444555', name: 'Oakridge Makers', setup_completed: true },
      loading: false,
      loadedOnce: true,
      guildsLoaded: true,
      error: null,
      selectGuild: vi.fn(),
      resolveDefaultGuildId: () => '555111222333444555',
      refreshGuilds: vi.fn(),
    };

    render(
      <MemoryRouter>
        <PreferencesProvider>
          <ToastProvider>
            <GuildContext.Provider value={guildCtx}>
              <DossierContext.Provider value={{ openDossier: vi.fn(), refreshTick: 0 }}>
                <GuildMetadataContext.Provider value={guildMeta}>
                  <WelcomeWagon
                    user={{
                      user_id: '10',
                      capabilities: { is_admin: true, is_moderator: true, is_welcome_wagon: true },
                    }}
                  />
                </GuildMetadataContext.Provider>
              </DossierContext.Provider>
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    const queueTab = await screen.findByRole('tab', { name: /Welcome Queue/i });
    expect(within(queueTab).getByText('125')).toBeInTheDocument();

    const newcomerTab = screen.getByRole('tab', { name: /Newcomer Role/i });
    expect(within(newcomerTab).getByText('142')).toBeInTheDocument();

    const summary = screen.getByRole('region', { name: /Welcome Wagon summary/i });
    expect(within(summary).getByText('142')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));
    expect(await screen.findByText('Dee')).toBeInTheDocument();
    expect(screen.getAllByText('Bob')).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Load more' })).toBeNull();

    waitingRoomUnavailable = true;
    fireEvent.click(screen.getByRole('button', { name: /refresh/i }));
    await within(summary).findByText('Unavailable');
    expect(within(summary).queryByText('Room empty')).toBeNull();
    fireEvent.click(screen.getByRole('tab', { name: /waiting room/i }));
    expect(await screen.findByText('Waiting room request failed')).toBeInTheDocument();
    waitingRoomUnavailable = false;
    fireEvent.click(screen.getByRole('button', { name: /retry this section/i }));
    await waitFor(() => expect(screen.queryByText('Waiting room request failed')).toBeNull());
    expect(within(summary).getByText('7')).toBeInTheDocument();
  });

  function openFromDashboard(tab, { offline = false, rehearsalMode = false } = {}) {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/welcome-wagon/new-members') {
        return {
          bot_connected: !offline,
          ready_count: 2,
          members: offline ? [] : [
            { id: '1', name: 'alice', display_name: 'Alice', message_count: 60, ready_for_graduation: true },
            { id: '2', name: 'bob', display_name: 'Bob', message_count: 30, ready_for_graduation: false },
            { id: '3', name: 'dee', display_name: 'Dee', message_count: 55, ready_for_graduation: false, graduation_queued: true },
          ],
        };
      }
      if (path === '/api/welcome-wagon/waiting-room') {
        return { bot_connected: !offline, members: offline ? [] : [{ id: '4', username: 'ada', display_name: 'Ada' }] };
      }
      return {};
    });
    render(
      <MemoryRouter initialEntries={[`/welcome-wagon?tab=${tab}`]}>
        <PreferencesProvider>
          <ToastProvider>
            <DossierContext.Provider value={{ openDossier: vi.fn(), refreshTick: 0 }}>
              <GuildMetadataContext.Provider value={{ guildId: '555111222333444555', roles: [], rehearsalMode }}>
                <WelcomeWagon user={{ capabilities: { is_admin: true } }} />
              </GuildMetadataContext.Provider>
            </DossierContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );
  }

  it('lands on ready members without the ones who are already graduating, and can return to all members', async () => {
    openFromDashboard('ready');
    const ready = await screen.findByRole('button', { name: /Ready Only/i });
    expect(ready).toHaveAttribute('aria-pressed', 'true');
    expect(screen.queryByText('Bob')).toBeNull();
    expect(screen.queryByText('Dee')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Select all ready' }));
    expect(screen.getByRole('button', { name: 'Graduate Selected (1)' })).toBeInTheDocument();
    fireEvent.click(ready);
    expect(await screen.findByText('Bob')).toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: 'Select Dee' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: /Graduate Selected/ })).toBeNull();
  });

  it('opens the waiting room with approvals paused for rehearsal', async () => {
    openFromDashboard('waiting-room', { rehearsalMode: true });
    expect(await screen.findByRole('button', { name: 'Quick approve Ada' })).toBeDisabled();
    expect(screen.getByRole('tab', { name: /Waiting Room/i })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByText(/paused during rehearsal/)).toBeInTheDocument();
  });

  it.each(['ready', 'waiting-room'])('reports a disconnected roster on the %s view', async (tab) => {
    openFromDashboard(tab, { offline: true });
    expect(await screen.findByText(/bot is disconnected/)).toBeInTheDocument();
    expect(screen.queryByText(/Everyone has graduated|Room empty|waiting room is empty|members match that filter/i)).toBeNull();
  });

  function openAs(capabilities, address = '') {
    const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/welcome-wagon/queue') {
        return {
          total: 4,
          counts: { pending: 1, claimed: 1, engaged: 1, escalated: 1, falling_off: 0, claimed_by_me: 0 },
          items: [
            { user_id: '5', display_name: 'Eli', status: 'escalated', escalation_reason: 'Asked for a moderator', notes: '' },
            { user_id: '6', display_name: 'Fay', status: 'pending', notes: 'Likes chess' },
            { user_id: '7', display_name: 'Gil', status: 'claimed', claimed_by: '11', claimed_by_name: 'Hana', notes: '' },
            { user_id: '8', display_name: 'Ivy', status: 'engaged', notes: '' },
          ],
        };
      }
      if (path === '/api/welcome-wagon/waiting-room') {
        return { bot_connected: true, count: 1, members: [{ id: '4', username: 'ada', display_name: 'Ada' }] };
      }
      return {};
    });
    render(
      <MemoryRouter initialEntries={[`/welcome-wagon${address}`]}>
        <PreferencesProvider>
          <ToastProvider>
            <GuildContext.Provider value={{ selectedGuildId: '555111222333444555' }}>
              <DossierContext.Provider value={{ openDossier: vi.fn(), refreshTick: 0 }}>
                <GuildMetadataContext.Provider value={{ guildId: '555111222333444555', roles: [] }}>
                  <WelcomeWagon user={{ user_id: '10', capabilities }} />
                </GuildMetadataContext.Provider>
              </DossierContext.Provider>
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );
    return fetch;
  }

  it.each(['', '?tab=history', '?tab=ready'])(
    'shows moderators who are not on the welcome team only what they can do: %s',
    async (address) => {
      const fetch = openAs({ is_moderator: true }, address);
      expect(await screen.findByText('Eli')).toBeInTheDocument();
      expect(screen.getAllByRole('tab').map((tab) => tab.textContent)).toEqual([
        expect.stringMatching(/^Welcome Queue\s*1$/), expect.stringMatching(/^Waiting Room\s*1$/),
      ]);
      expect(fetch.mock.calls.map(([path]) => path).sort()).toEqual([
        '/api/welcome-wagon/queue', '/api/welcome-wagon/waiting-room',
      ]);
      const summary = screen.getByRole('region', { name: /Welcome Wagon summary/i });
      expect(within(summary).getByText('Needs Help')).toBeInTheDocument();
      expect(screen.queryByText('Fay')).toBeNull();

      fireEvent.click(screen.getByRole('button', { name: /All Active/ }));
      expect(screen.getByText('Fay')).toBeInTheDocument();
      expect(screen.queryByRole('button', {
        name: /^Claim$|Mark Engaged|^Escalate$|Add Note|Edit Note|Claimed by Me|Post Suggestions/,
      })).toBeNull();

      fireEvent.click(screen.getByRole('button', { name: /Resolve Escalation/ }));
      await waitFor(() => expect(fetch).toHaveBeenCalledWith(
        '/api/welcome-wagon/queue/5/resolve-escalation', expect.objectContaining({ method: 'POST' })
      ));

      fireEvent.click(screen.getByRole('tab', { name: /Waiting Room/ }));
      expect(await screen.findByRole('button', { name: 'Quick approve Ada' })).toBeEnabled();
    }
  );

  it('shows the same newcomers as the home page counts, and remembers another choice', async () => {
    const shown = () => ['Eli', 'Fay', 'Gil', 'Ivy'].filter((name) => screen.queryByText(name));
    openAs({ is_welcome_wagon: true }, '?show=to_welcome');
    await screen.findByText('Fay');
    expect(shown()).toEqual(['Fay', 'Gil']);
    expect(screen.getByRole('button', { name: 'To Welcome (2)' })).toHaveAttribute('aria-pressed', 'true');
    const summary = screen.getByRole('region', { name: /Welcome Wagon summary/i });
    const toWelcome = within(summary).getByRole('button', { name: /To Welcome/ });
    expect(toWelcome).toHaveTextContent(/2.*1 unclaimed/);

    fireEvent.click(screen.getByRole('button', { name: 'Unclaimed (1)' }));
    expect(shown()).toEqual(['Fay']);
    fireEvent.click(screen.getByRole('tab', { name: /Waiting Room/ }));
    expect(await screen.findByText('Ada')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('tab', { name: /Welcome Queue/ }));
    await screen.findByText('Fay');
    expect(shown()).toEqual(['Fay']);

    fireEvent.click(toWelcome);
    expect(shown()).toEqual(['Fay', 'Gil']);
  });

  it('opens the calls for help from a link, and the whole queue for the welcome team', async () => {
    openAs({ is_welcome_wagon: true }, '?show=escalated');
    expect(await screen.findByText('Eli')).toBeInTheDocument();
    expect(screen.queryByText('Fay')).toBeNull();
    expect(screen.queryByRole('button', { name: /Resolve Escalation/ })).toBeNull();
    cleanup();
    openAs({ is_welcome_wagon: true });
    expect(await screen.findByText('Fay')).toBeInTheDocument();
    expect(screen.getAllByRole('tab')).toHaveLength(6);
  });
});
