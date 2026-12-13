import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { DossierContext } from '../context/DossierContext';
import { GuildContext } from '../context/GuildContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { ToastProvider } from '../context/ToastProvider';
import { SANDBOX_GUILD_ID, SANDBOX_IDS, SANDBOX_USER, getSandboxSnapshot, resetSandboxState } from '../sandbox';
import Community from './Community';

function renderCommunity({ admin = true, onDirtyChange } = {}) {
  const metadata = {
    guildId: SANDBOX_GUILD_ID, roles: getSandboxSnapshot().roles, botTopPosition: 4,
    channels: getSandboxSnapshot().channels, categories: [], textChannels: [], forumChannels: [],
    botPermissions: {}, getRole: () => null,
  };
  return render(
    <MemoryRouter>
      <GuildContext.Provider value={{ selectedGuildId: SANDBOX_GUILD_ID }}>
        <GuildMetadataContext.Provider value={metadata}>
          <DossierContext.Provider value={{ refreshTick: 0, openDossier: vi.fn() }}>
            <ToastProvider>
              <Community user={admin ? SANDBOX_USER : { capabilities: { is_moderator: true } }} onDirtyChange={onDirtyChange} />
            </ToastProvider>
          </DossierContext.Provider>
        </GuildMetadataContext.Provider>
      </GuildContext.Provider>
    </MemoryRouter>
  );
}

const button = (name) => screen.getByRole('button', { name });
const tab = (name) => screen.getByRole('tab', { name });
const change = (field, value) => fireEvent.change(field, { target: { value } });

describe('Community dashboard journeys', () => {
  beforeEach(() => {
    resetSandboxState();
    api.setActiveGuildId(SANDBOX_GUILD_ID);
    vi.stubGlobal('fetch', vi.fn(() => { throw new Error('Unexpected network call'); }));
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('renders real practice rankings, filters them and keeps practice sharing local', async () => {
    renderCommunity();
    const table = await screen.findByRole('table');
    expect(within(table).getAllByRole('row')).toHaveLength(19);
    expect(within(table).getByText('35,400 XP')).toBeVisible();
    fireEvent.click(button('Last 7 Days'));
    await screen.findByText('+780 XP');
    expect(screen.queryByText('35,400 XP')).toBeNull();
    fireEvent.click(button('Most Dodged'));
    await screen.findByText(/No players on the Most Dodged/);

    const tomato = screen.getByLabelText('Show Tomato Game 2.0');
    expect(tomato).toBeChecked();
    fireEvent.click(tomato);
    await waitFor(() => expect(tomato).not.toBeChecked());
    const sharing = screen.getByLabelText('Enable Public Leaderboard');
    fireEvent.click(sharing);
    const dialog = await screen.findByRole('dialog');
    expect(sharing).not.toBeChecked();
    expect(within(dialog).queryByText(/Tomato Game/)).toBeNull();
    fireEvent.click(button('Enable in Practice'));
    await waitFor(() => expect(sharing).toBeChecked());
    expect(screen.queryByRole('link', { name: 'Open Public Leaderboard' })).toBeNull();
    expect(getSandboxSnapshot().modules.publicLeaderboard).toMatchObject({ enabled: true, show_tomato: false });
    expect(fetch).not.toHaveBeenCalled();
  });

  it('validates XP, applies a practice adjustment and exposes its audit trail', async () => {
    renderCommunity();
    await screen.findByText('35,400 XP');
    fireEvent.click(screen.getAllByRole('button', { name: 'Adjust XP' })[0]);
    const input = screen.getByLabelText('XP amount');
    change(input, '1000001');
    expect(button('Save XP Change')).toBeDisabled();
    expect(input).toHaveAccessibleDescription(/between 1 and 1,000,000/);
    change(input, '45');
    change(screen.getByLabelText('XP adjustment reason'), 'Practice award');
    fireEvent.click(button('Save XP Change'));
    await screen.findByText('35,445 XP');
    fireEvent.keyDown(tab('Leaderboards'), { key: 'ArrowRight' });
    expect(tab('XP Audit Ledger')).toHaveAttribute('aria-selected', 'true');
    await screen.findByText('Practice award');
    fireEvent.click(button('Admin'));
    await screen.findByText('+45 XP');
    expect(screen.queryByText('Practice opening balance')).toBeNull();
    expect(fetch).not.toHaveBeenCalled();
  });

  it('protects edited XP settings across tabs and clears the guard after saving', async () => {
    const onDirtyChange = vi.fn();
    renderCommunity({ onDirtyChange });
    await screen.findByText('35,400 XP');
    fireEvent.click(tab('XP Engine & Multipliers'));
    const cap = await screen.findByLabelText(/Max Admin Award XP/);
    expect(cap).toHaveValue(50000);
    change(cap, '4200');
    expect(onDirtyChange).toHaveBeenLastCalledWith(true);
    fireEvent.click(tab('Leaderboards'));
    fireEvent.click(button('Keep Editing'));
    expect(cap).toHaveValue(4200);
    fireEvent.click(button('Save XP Engine Settings'));
    await screen.findByText('XP engine settings saved.');
    expect(onDirtyChange).toHaveBeenLastCalledWith(false);
    expect(getSandboxSnapshot().modules.xp.settings.admin_daily_award_cap).toBe(4200);
    fireEvent.click(tab('Leaderboards'));
    await screen.findByText('35,400 XP');
    expect(fetch).not.toHaveBeenCalled();
  });

  it('offers retry for an obsolete payload and never labels old results as a new window', async () => {
    const original = api.apiFetch;
    let failed = false;
    vi.spyOn(api, 'apiFetch').mockImplementation((path, options) => {
      if (path.includes('xp_window=7d')) return Promise.reject(new Error('Offline'));
      if (!failed) {
        failed = true;
        return Promise.resolve({ leaderboard: [], total: 0 });
      }
      return original(path, options);
    });
    renderCommunity({ admin: false });
    expect(await screen.findByRole('alert')).toHaveTextContent('incomplete rankings');
    fireEvent.click(button('Try Again'));
    await screen.findByText('35,400 XP');
    expect(screen.queryByRole('tab', { name: 'XP Engine & Multipliers' })).toBeNull();
    expect(screen.queryByText('Public Web Leaderboards')).toBeNull();
    fireEvent.click(button('Last 7 Days'));
    await screen.findByText(/Couldn.t refresh the rankings/);
    expect(screen.queryByText('35,400 XP')).toBeNull();
    expect(button('Export CSV')).toBeDisabled();
    fireEvent.click(button('All Time'));
    await screen.findByText('35,400 XP');
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
  });

  it('only retries unsaved exclusions and never echoes unrelated config fields', async () => {
    const original = api.apiFetch;
    const writes = [];
    const onDirtyChange = vi.fn();
    vi.spyOn(api, 'apiFetch').mockImplementation((path, options) => {
      if (options?.method === 'PUT') {
        writes.push({ path, guildId: options.guildId, data: JSON.parse(options.body) });
        if (writes.length === 2) return Promise.reject(new Error('Offline'));
      }
      return original(path, options);
    });
    renderCommunity({ onDirtyChange });
    await screen.findByText('35,400 XP');
    fireEvent.click(tab('XP Engine & Multipliers'));
    change(await screen.findByLabelText(/Max Admin Award XP/), '500');
    fireEvent.click(screen.getByRole('combobox', { name: /Select channels to exclude/ }));
    fireEvent.click(screen.getByRole('option', { name: /#general/ }));
    fireEvent.click(button('Save XP Engine Settings'));
    await screen.findByText(/channel and category exclusions could not be confirmed/);
    expect(onDirtyChange).toHaveBeenLastCalledWith(true);
    fireEvent.click(button('Save XP Engine Settings'));
    await screen.findByText('XP engine settings saved.');
    expect(onDirtyChange).toHaveBeenLastCalledWith(false);
    const patch = { path: '/api/config', guildId: SANDBOX_GUILD_ID, data: { xp_excluded_channel_ids: [SANDBOX_IDS.CH_GENERAL] } };
    expect(writes).toEqual([expect.objectContaining({ path: '/api/xp/settings' }), patch, patch]);
  });

  it('allows disabling public access even when rankings are unavailable', async () => {
    await api.apiFetch('/api/community/public-leaderboard/settings', {
      method: 'PUT', body: JSON.stringify({ enabled: true, show_xp: true, show_tomato: false }),
    });
    const original = api.apiFetch;
    vi.spyOn(api, 'apiFetch').mockImplementation((path, options) => path.startsWith('/api/community/stats')
      ? Promise.reject(new Error('Rankings offline')) : original(path, options));
    renderCommunity();
    expect(await screen.findByRole('alert')).toHaveTextContent('Rankings offline');
    const control = await screen.findByLabelText('Enable Public Leaderboard');
    expect(control).toBeChecked();
    fireEvent.click(control);
    await waitFor(() => expect(control).not.toBeChecked());
    expect(getSandboxSnapshot().modules.publicLeaderboard.enabled).toBe(false);
  });

  it('rechecks the sharing state when a publication acknowledgement is lost', async () => {
    const original = api.apiFetch;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
      const response = await original(path, options);
      if (path.includes('public-leaderboard') && options?.method === 'PUT') throw new Error('Disconnected');
      return response;
    });
    renderCommunity();
    fireEvent.click(await screen.findByLabelText('Enable Public Leaderboard'));
    fireEvent.click(button('Enable in Practice'));
    expect(await screen.findByRole('alert')).toHaveTextContent(/Couldn.t check whether leaderboards are public/);
    expect(screen.queryByLabelText('Enable Public Leaderboard')).toBeNull();
    fireEvent.click(button('Retry sharing settings'));
    expect(await screen.findByLabelText('Enable Public Leaderboard')).toBeChecked();
  });
});
