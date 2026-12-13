import React from 'react';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { expect, it, vi } from 'vitest';
import * as api from '../api';
import { DossierContext } from '../context/DossierContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import Members from './Members';

it('keeps the failed member and chosen role for a partial bulk retry', async () => {
  const members = [
    { id: '11', display_name: 'Alex', role_ids: [] },
    { id: '12', display_name: 'Dee', role_ids: [] },
  ];
  const requests = [];
  const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
    if (path.startsWith('/api/members/directory')) {
      return { bot_connected: true, filtered_count: 2, members };
    }
    if (path === '/api/members/bulk/roles') {
      requests.push(JSON.parse(options.body));
      return requests.length === 1
        ? { role_name: 'Maker', updated: ['11'], skipped: [], failed: [{ user_id: '12', error: 'Role hierarchy changed' }] }
        : { role_name: 'Maker', updated: ['12'], skipped: [], failed: [] };
    }
    return null;
  });
  try {
    render(
      <MemoryRouter>
        <PreferencesProvider>
          <ToastProvider>
            <GuildMetadataContext.Provider value={{ guildId: '10', roles: [{ id: '21', name: 'Maker' }], getRole: () => null }}>
              <DossierContext.Provider value={{ openDossier: vi.fn(), refreshTick: 0, notifyMutation: vi.fn() }}>
                <Members user={{ capabilities: { is_moderator: true } }} />
              </DossierContext.Provider>
            </GuildMetadataContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );
    fireEvent.click(await screen.findByRole('checkbox', { name: 'Select Alex' }));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Select Dee' }));
    fireEvent.click(screen.getByRole('button', { name: 'Add / Remove Role' }));
    const modal = within(screen.getByRole('dialog'));
    fireEvent.change(modal.getByLabelText('Role'), { target: { value: '21' } });
    fireEvent.click(modal.getByRole('button', { name: 'Add Role to Selected' }));
    expect(await modal.findByText('Dee (12) — Role hierarchy changed')).toBeInTheDocument();
    expect(modal.getByLabelText('Role')).toHaveValue('21');
    fireEvent.click(modal.getByRole('button', { name: 'Add Role to Selected' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(requests.map(({ user_ids }) => user_ids)).toEqual([['11', '12'], ['12']]);
  } finally {
    fetch.mockRestore();
  }
});

it('labels incomplete membership separately from filtered results and clears after refresh', async () => {
  let cached = 80;
  const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async path => {
    if (!path.startsWith('/api/members/directory')) return null;
    return { bot_connected: true, filtered_count: 12, cached_members: cached, total_guild_members: 100, members: [] };
  });
  try {
    render(
      <MemoryRouter>
        <PreferencesProvider>
          <ToastProvider>
            <GuildMetadataContext.Provider value={{ guildId: '10', roles: [], getRole: () => null }}>
              <DossierContext.Provider value={{ openDossier: vi.fn(), refreshTick: 0, notifyMutation: vi.fn() }}>
                <Members user={{ capabilities: { is_moderator: true } }} />
              </DossierContext.Provider>
            </GuildMetadataContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );
    expect(await screen.findByText(/Loaded 80 of 100 members. 12 match/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Export partial CSV' })).toBeEnabled();
    cached = 100;
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    expect(await screen.findByRole('button', { name: 'Export CSV' })).toBeEnabled();
    expect(screen.queryByText(/Loaded 80 of 100/)).toBeNull();
  } finally {
    fetch.mockRestore();
  }
});

function renderDirectory(capabilities, rehearsalMode = false) {
  render(
    <MemoryRouter>
      <PreferencesProvider>
        <ToastProvider>
          <GuildMetadataContext.Provider value={{
            guildId: '555111222333444555', roles: [], getRole: () => null, rehearsalMode,
          }}>
            <DossierContext.Provider value={{ openDossier: vi.fn(), refreshTick: 0, notifyMutation: vi.fn() }}>
              <Members user={{ capabilities }} />
            </DossierContext.Provider>
          </GuildMetadataContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

it('retries the same username and hides outdated actions while the search is pending or failed', async () => {
  const queries = [];
  const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
    if (!path.startsWith('/api/members/directory?')) return null;
    const name = new URLSearchParams(path.split('?')[1]).get('q');
    queries.push(name);
    if (queries.length === 2) throw new Error('Please reconnect');
    return {
      bot_connected: true, filtered_count: 1,
      members: [{ id: '11', display_name: name ? 'Dee' : 'Alex', role_ids: [] }],
    };
  });
  try {
    renderDirectory({ is_moderator: true });
    expect(await screen.findByText('Alex')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Browse member profiles' }))
      .toHaveAttribute('href', '/g/555111222333444555/announcements?tab=profiles');
    fireEvent.change(screen.getByLabelText('Search server members'), { target: { value: '@dee' } });
    expect(screen.queryByText('Alex')).toBeNull();
    expect(await screen.findByText(/Please reconnect/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Export CSV' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Retry directory' }));
    expect(await screen.findByText('Dee')).toBeInTheDocument();
    expect(queries).toEqual([null, 'dee', 'dee']);
  } finally {
    fetch.mockRestore();
  }
});

it('keeps profile inspection private to moderators and disables volunteer graduations in rehearsal', async () => {
  const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
    if (!path.startsWith('/api/members/directory?')) return null;
    return {
      bot_connected: true, filtered_count: 1,
      members: [{ id: '11', display_name: 'Alex', onboarding_status: 'new_in_town' }],
    };
  });
  try {
    renderDirectory({ is_welcome_wagon: true }, true);
    expect(await screen.findByRole('button', { name: 'Graduate Alex' })).toBeDisabled();
    expect(screen.queryByRole('link', { name: 'Browse member profiles' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Open dossier for Alex' })).toBeNull();
    expect(screen.getByText(/paused during rehearsal/)).toBeInTheDocument();
  } finally {
    fetch.mockRestore();
  }
});
