import React from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import OwnerNetworks from './OwnerNetworks';
import { ToastProvider } from '../context/ToastProvider';
import * as api from '../api';

vi.mock('../context/GuildContext', () => ({
  useGuilds: () => ({
    refreshGuilds: vi.fn().mockResolvedValue(undefined),
  }),
}));

function mockOwnerBoot() {
  return vi.spyOn(api, 'apiFetch').mockImplementation(async (path, opts = {}) => {
    if (path === '/api/owner/guilds') {
      return {
        guilds: [
          {
            guild_id: '111111111111111111',
            name: 'Oakridge Makers',
            online: true,
            is_primary: true,
            member_count: 142,
            network_id: null,
          },
        ],
        allowed_guild_ids: [],
      };
    }
    if (path === '/api/owner/networks') {
      return { networks: [] };
    }
    if (path === '/api/owner/sync-commands' && opts.method === 'POST') {
      return { ok: true, message: 'Synced 42 global commands.' };
    }
    throw new Error(`Unexpected apiFetch: ${path}`);
  });
}

function renderOwnerNetworks() {
  return render(
    <MemoryRouter>
      <ToastProvider>
        <OwnerNetworks />
      </ToastProvider>
    </MemoryRouter>
  );
}

describe('OwnerNetworks Slash Command Sync Preview', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('handles offline bot gracefully in dry-run preview', async () => {
    const user = userEvent.setup();
    mockOwnerBoot();
    const diffSpy = vi.spyOn(api, 'getOwnerCommandDiff').mockResolvedValue({
      bot_connected: false,
      compiled_count: 42,
      checked_at: '2026-12-09T12:00:00Z',
      notice: 'Discord bot is currently offline.',
      diff: null,
    });

    renderOwnerNetworks();

    const previewBtn = await screen.findByRole('button', { name: /Preview Diff \(Dry Run\)/i });
    await user.click(previewBtn);

    await waitFor(() => {
      expect(diffSpy).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText(/^Bot Offline$/)).toBeInTheDocument();
    expect(screen.getByText(/Discord bot is currently offline\./i)).toBeInTheDocument();
    expect(screen.getByText(/42 compiled locally/i)).toBeInTheDocument();
  });

  it('renders added, changed, and removed command diffs and triggers sync on demand', async () => {
    const user = userEvent.setup();
    const apiSpy = mockOwnerBoot();
    vi.spyOn(api, 'getOwnerCommandDiff')
      .mockResolvedValueOnce({
        bot_connected: true,
        compiled_count: 3,
        checked_at: '2026-12-09T12:00:00Z',
        notice: null,
        diff: {
          summary: {
            compiled_count: 3,
            live_count: 3,
            added_count: 1,
            removed_count: 1,
            changed_count: 1,
            unchanged_count: 1,
            in_sync: false,
          },
          added: [
            {
              name: 'goose',
              kind: 'chat_input',
              description: 'Trigger a goose event',
              option_count: 1,
              default_member_permissions: null,
            },
          ],
          removed: [
            {
              name: 'legacy_cmd',
              kind: 'chat_input',
              description: 'Retired command',
              option_count: 0,
              default_member_permissions: null,
            },
          ],
          changed: [
            {
              name: 'sync',
              kind: 'chat_input',
              changes: [
                {
                  field: 'options.dry_run',
                  before: null,
                  after: 'type: boolean, required: false',
                },
              ],
            },
          ],
          unchanged: ['/ping'],
        },
      })
      .mockResolvedValueOnce({
        bot_connected: true,
        compiled_count: 3,
        checked_at: '2026-12-09T12:01:00Z',
        notice: null,
        diff: {
          summary: {
            compiled_count: 3,
            live_count: 3,
            added_count: 0,
            removed_count: 0,
            changed_count: 0,
            unchanged_count: 3,
            in_sync: true,
          },
          added: [],
          removed: [],
          changed: [],
          unchanged: ['/goose', '/ping', '/sync'],
        },
      });

    renderOwnerNetworks();

    await user.click(await screen.findByRole('button', { name: /Preview Diff \(Dry Run\)/i }));

    expect(await screen.findByText(/^Updates Pending$/)).toBeInTheDocument();
    expect(screen.getByText(/\+ \/goose/i)).toBeInTheDocument();
    expect(screen.getByText(/options\.dry_run/i)).toBeInTheDocument();
    expect(screen.getByText(/- \/legacy_cmd/i)).toBeInTheDocument();

    // Dry-run preview must NOT have called POST /api/owner/sync-commands
    expect(apiSpy).not.toHaveBeenCalledWith(
      '/api/owner/sync-commands',
      expect.objectContaining({ method: 'POST' })
    );

    const syncButtons = screen.getAllByRole('button', { name: /Sync Global Commands/i });
    await user.click(syncButtons[syncButtons.length - 1]);

    await waitFor(() => {
      expect(apiSpy).toHaveBeenCalledWith(
        '/api/owner/sync-commands',
        expect.objectContaining({ method: 'POST' })
      );
    });
    expect(await screen.findByText(/^In Sync$/)).toBeInTheDocument();
  });
});
