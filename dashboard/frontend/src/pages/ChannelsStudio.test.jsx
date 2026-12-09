import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { ALL_NAV_ITEMS, NAV_GROUPS, PAGE_TITLES } from '../navigation';
import { PAGE_GUIDES } from '../guides/pageGuides';
import ChannelsStudio from './ChannelsStudio';

const GUILD_ID = '111111111111111111';

function makeStudioSnapshot(overrides = {}) {
  return {
    bot_connected: true,
    guild_id: GUILD_ID,
    guild_name: 'WLMN Community',
    premium_tier: 2,
    guild_max_bitrate: 256000,
    stage_max_bitrate: 64000,
    has_community: true,
    has_news_feature: true,
    bot_is_admin: true,
    bot_can_manage_channels: true,
    bot_can_manage_roles: true,
    actor_can_manage_channels: true,
    actor_can_sync_permissions: true,
    hidden_channel_count: 1,
    total_channel_count: 8,
    max_guild_channels: 500,
    max_category_children: 50,
    guild_emojis: [{ id: '999999999999999999', name: 'wlmn_leaf', animated: false }],
    uncategorized: [
      {
        id: '200000000000000001',
        name: 'rules',
        kind: 'text',
        parent_id: null,
        parent_name: null,
        position: 0,
        topic: 'Community rules and welcome info',
        nsfw: false,
        rate_limit_per_user: 0,
        default_auto_archive_duration: 1440,
        default_thread_rate_limit_per_user: 0,
        bitrate: null,
        user_limit: null,
        rtc_region: null,
        video_quality_mode: null,
        available_tags: [],
        default_sort_order: null,
        default_forum_layout: null,
        default_reaction_emoji: null,
        require_tag: false,
        flags: 0,
        overwrite_count: 1,
        role_overwrite_count: 1,
        member_overwrite_count: 0,
        sync_status: 'uncategorized',
        bot_can_manage: true,
        bot_can_sync_permissions: false,
        actor_can_manage: true,
        actor_can_sync_permissions: false,
        is_discord_system_protected: true,
        lock_status: null,
        usages: [{ key: 'discord_rules', label: 'Discord Rules', tone: 'critical' }],
      },
    ],
    categories: [
      {
        category: {
          id: '300000000000000001',
          name: 'Community Hub',
          kind: 'category',
          parent_id: null,
          parent_name: null,
          position: 0,
          topic: null,
          nsfw: false,
          rate_limit_per_user: 0,
          default_auto_archive_duration: null,
          default_thread_rate_limit_per_user: null,
          bitrate: null,
          user_limit: null,
          rtc_region: null,
          video_quality_mode: null,
          available_tags: [],
          default_sort_order: null,
          default_forum_layout: null,
          default_reaction_emoji: null,
          require_tag: false,
          flags: 0,
          overwrite_count: 2,
          role_overwrite_count: 2,
          member_overwrite_count: 0,
          sync_status: 'category',
          bot_can_manage: true,
          bot_can_sync_permissions: false,
          actor_can_manage: true,
          actor_can_sync_permissions: false,
          is_discord_system_protected: false,
          lock_status: null,
          usages: [],
        },
        channels: [
          {
            id: '200000000000000010',
            name: 'general-chat',
            kind: 'text',
            parent_id: '300000000000000001',
            parent_name: 'Community Hub',
            position: 0,
            topic: 'Friendly everyday conversation',
            nsfw: false,
            rate_limit_per_user: 10,
            default_auto_archive_duration: 1440,
            default_thread_rate_limit_per_user: 0,
            bitrate: null,
            user_limit: null,
            rtc_region: null,
            video_quality_mode: null,
            available_tags: [],
            default_sort_order: null,
            default_forum_layout: null,
            default_reaction_emoji: null,
            require_tag: false,
            flags: 0,
            overwrite_count: 3,
            role_overwrite_count: 2,
            member_overwrite_count: 1,
            sync_status: 'custom',
            bot_can_manage: true,
            bot_can_sync_permissions: true,
            actor_can_manage: true,
            actor_can_sync_permissions: true,
            is_discord_system_protected: false,
            lock_status: null,
            usages: [],
          },
          {
            id: '200000000000000011',
            name: 'help-forum',
            kind: 'forum',
            parent_id: '300000000000000001',
            parent_name: 'Community Hub',
            position: 1,
            topic: 'Post questions with a clear title',
            nsfw: false,
            rate_limit_per_user: 0,
            default_auto_archive_duration: 4320,
            default_thread_rate_limit_per_user: 5,
            bitrate: null,
            user_limit: null,
            rtc_region: null,
            video_quality_mode: null,
            available_tags: [
              {
                id: '500000000000000001',
                name: 'Question',
                moderated: false,
                emoji_id: null,
                emoji_name: '❓',
              },
            ],
            default_sort_order: 0,
            default_forum_layout: 1,
            default_reaction_emoji: { emoji_id: null, emoji_name: '❤️' },
            require_tag: true,
            flags: 16,
            overwrite_count: 2,
            role_overwrite_count: 2,
            member_overwrite_count: 0,
            sync_status: 'synced',
            bot_can_manage: true,
            bot_can_sync_permissions: true,
            actor_can_manage: true,
            actor_can_sync_permissions: true,
            is_discord_system_protected: false,
            lock_status: null,
            usages: [{ key: 'qa_default_forum', label: 'Q&A Default Forum', tone: 'warning' }],
          },
          {
            id: '200000000000000012',
            name: 'locked-incident',
            kind: 'text',
            parent_id: '300000000000000001',
            parent_name: 'Community Hub',
            position: 2,
            topic: 'Paused during moderation review',
            nsfw: false,
            rate_limit_per_user: 0,
            default_auto_archive_duration: 1440,
            default_thread_rate_limit_per_user: 0,
            bitrate: null,
            user_limit: null,
            rtc_region: null,
            video_quality_mode: null,
            available_tags: [],
            default_sort_order: null,
            default_forum_layout: null,
            default_reaction_emoji: null,
            require_tag: false,
            flags: 0,
            overwrite_count: 3,
            role_overwrite_count: 3,
            member_overwrite_count: 0,
            sync_status: 'custom',
            bot_can_manage: true,
            bot_can_sync_permissions: true,
            actor_can_manage: true,
            actor_can_sync_permissions: true,
            is_discord_system_protected: false,
            lock_status: {
              locked_by: '777777777777777777',
              locked_at: '2026-12-07T14:00:00Z',
              unlock_at: null,
              role_count: 2,
            },
            usages: [],
          },
          {
            id: '200000000000000013',
            name: 'cozy-voice',
            kind: 'voice',
            parent_id: '300000000000000001',
            parent_name: 'Community Hub',
            position: 0,
            topic: null,
            nsfw: false,
            rate_limit_per_user: 0,
            default_auto_archive_duration: null,
            default_thread_rate_limit_per_user: null,
            bitrate: 128000,
            user_limit: 12,
            rtc_region: null,
            video_quality_mode: 1,
            available_tags: [],
            default_sort_order: null,
            default_forum_layout: null,
            default_reaction_emoji: null,
            require_tag: false,
            flags: 0,
            overwrite_count: 2,
            role_overwrite_count: 2,
            member_overwrite_count: 0,
            sync_status: 'synced',
            bot_can_manage: true,
            bot_can_sync_permissions: true,
            actor_can_manage: true,
            actor_can_sync_permissions: true,
            is_discord_system_protected: false,
            lock_status: null,
            usages: [],
          },
        ],
      },
      {
        category: {
          id: '300000000000000002',
          name: 'Staff Operations',
          kind: 'category',
          parent_id: null,
          parent_name: null,
          position: 1,
          topic: null,
          nsfw: false,
          rate_limit_per_user: 0,
          default_auto_archive_duration: null,
          default_thread_rate_limit_per_user: null,
          bitrate: null,
          user_limit: null,
          rtc_region: null,
          video_quality_mode: null,
          available_tags: [],
          default_sort_order: null,
          default_forum_layout: null,
          default_reaction_emoji: null,
          require_tag: false,
          flags: 0,
          overwrite_count: 2,
          role_overwrite_count: 2,
          member_overwrite_count: 0,
          sync_status: 'category',
          bot_can_manage: true,
          bot_can_sync_permissions: false,
          actor_can_manage: true,
          actor_can_sync_permissions: false,
          is_discord_system_protected: false,
          lock_status: null,
          usages: [],
        },
        channels: [
          {
            id: '200000000000000020',
            name: 'mod-log',
            kind: 'text',
            parent_id: '300000000000000002',
            parent_name: 'Staff Operations',
            position: 0,
            topic: 'Automated moderation log',
            nsfw: false,
            rate_limit_per_user: 0,
            default_auto_archive_duration: 1440,
            default_thread_rate_limit_per_user: 0,
            bitrate: null,
            user_limit: null,
            rtc_region: null,
            video_quality_mode: null,
            available_tags: [],
            default_sort_order: null,
            default_forum_layout: null,
            default_reaction_emoji: null,
            require_tag: false,
            flags: 0,
            overwrite_count: 2,
            role_overwrite_count: 2,
            member_overwrite_count: 0,
            sync_status: 'synced',
            bot_can_manage: true,
            bot_can_sync_permissions: true,
            actor_can_manage: true,
            actor_can_sync_permissions: true,
            is_discord_system_protected: false,
            lock_status: null,
            usages: [{ key: 'mod_log', label: 'Mod Log', tone: 'critical' }],
          },
        ],
      },
    ],
    ...overrides,
  };
}

function renderStudio({
  user = { guild_id: GUILD_ID, capabilities: { is_admin: true } },
  onDirtyChange = vi.fn(),
  refreshMetadata = vi.fn(),
} = {}) {
  const metaValue = {
    guildId: GUILD_ID,
    guildName: 'WLMN Community',
    botConnected: true,
    channels: [],
    roles: [],
    refreshMetadata,
  };

  return {
    onDirtyChange,
    refreshMetadata,
    ...render(
      <MemoryRouter>
        <PreferencesProvider>
          <ToastProvider>
            <GuildMetadataContext.Provider value={metaValue}>
              <ChannelsStudio user={user} onDirtyChange={onDirtyChange} />
            </GuildMetadataContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    ),
  };
}

function createMatchMedia(matchesFn) {
  return (query) => ({
    matches: Boolean(matchesFn(query)),
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  });
}

describe('ChannelsStudio', { timeout: 15000 }, () => {
  let apiFetchSpy;

  beforeEach(() => {
    window.localStorage.clear();
    window.matchMedia = createMatchMedia((query) => query === '(min-width: 1280px)');
    apiFetchSpy = vi.spyOn(api, 'apiFetch');
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('registers Channels & Categories in Server Admin navigation and pageGuides', () => {
    const adminGroup = NAV_GROUPS.find((g) => g.id === 'admin');
    expect(adminGroup).toBeDefined();
    const item = adminGroup.items.find((i) => i.href === '/channels');
    expect(item).toBeDefined();
    expect(item.name).toBe('Channels & Categories');
    expect(item.allowed({ is_admin: true })).toBe(true);
    expect(item.allowed({ is_admin: false, is_moderator: true })).toBe(false);
    expect(ALL_NAV_ITEMS.some((i) => i.href === '/channels')).toBe(true);
    expect(PAGE_TITLES['/channels']).toBe('Channels & Categories');
    expect(PAGE_GUIDES.channels).toBeDefined();
    expect(PAGE_GUIDES.channels.title).toContain('Channels & Categories');
  });

  it('renders tree, badges, collapse controls, and filters while pausing reorder during active filters', async () => {
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    const user = userEvent.setup();

    renderStudio();

    expect(await screen.findByText('Channels & Categories Studio')).toBeInTheDocument();
    expect(screen.getByText('8 / 500 channels')).toBeInTheDocument();
    expect(screen.getByText('256 kbps (Tier 2)')).toBeInTheDocument();
    expect(screen.getByText('general-chat')).toBeInTheDocument();
    expect(screen.getByText('help-forum')).toBeInTheDocument();
    expect(screen.getByText('mod-log')).toBeInTheDocument();
    expect(screen.getByText('Q&A Default Forum')).toBeInTheDocument();

    // Collapse a category hides its child rows.
    await user.click(screen.getByRole('button', { name: 'Collapse category Staff Operations' }));
    expect(screen.queryByText('mod-log')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Expand All' }));
    expect(screen.getByText('mod-log')).toBeInTheDocument();

    // Filtering by Locked hides non-locked channels and pauses reorder controls.
    await user.click(screen.getByRole('button', { name: 'Locked' }));
    expect(screen.getByText('locked-incident')).toBeInTheDocument();
    expect(screen.queryByText('general-chat')).not.toBeInTheDocument();
    expect(screen.getByText('Clear filters to reorder channels safely.')).toBeInTheDocument();
  });

  it('reorders channels via accessible controls, toggles sync perms on category move, and submits PUT /api/channels/positions', async () => {
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    apiFetchSpy.mockResolvedValueOnce({ ok: true, updated_count: 2 });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());

    const user = userEvent.setup();
    const { refreshMetadata } = renderStudio();

    await screen.findByText('general-chat');

    // Move #general-chat into Staff Operations using accessible category dropdown.
    const catSelect = screen.getByLabelText('Category for #general-chat');
    await user.selectOptions(catSelect, '300000000000000002');

    // Unsaved Order Bar appears with Sync perms checkbox for the moved channel.
    const syncToggle = await screen.findByLabelText('Sync perms for #general-chat');
    await user.click(syncToggle);

    await user.click(screen.getByRole('button', { name: 'Save Order' }));

    await waitFor(() => {
      const putCall = apiFetchSpy.mock.calls.find(
        ([path, opts]) => path === '/api/channels/positions' && opts?.method === 'PUT'
      );
      expect(putCall).toBeDefined();
      const body = JSON.parse(putCall[1].body);
      const movedPatch = body.positions.find((p) => p.id === '200000000000000010');
      expect(movedPatch).toMatchObject({
        id: '200000000000000010',
        parent_id: '300000000000000002',
        lock_permissions: true,
      });
    });
    expect(refreshMetadata).toHaveBeenCalled();
  });

  it('edits forum channel tags while preserving existing ForumTag IDs and renders the cross-studio Roles deep link', async () => {
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    apiFetchSpy.mockResolvedValueOnce({
      ok: true,
      channel_id: '200000000000000011',
      name: 'help-forum',
      kind: 'forum',
      changed_fields: ['available_tags'],
    });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());

    const user = userEvent.setup();
    renderStudio();

    await screen.findByText('help-forum');
    await user.click(screen.getByRole('button', { name: 'help-forum' }));

    // Verify cross-studio deep link matches ?tab=matrix&channel={id}
    const inspector = screen.getByLabelText('Channel inspector');
    const roleLink = within(inspector).getByRole('link', { name: /Manage Role Overwrites/i });
    expect(roleLink).toHaveAttribute(
      'href',
      `/g/${GUILD_ID}/roles-permissions?tab=matrix&channel=200000000000000011`
    );

    // Add a new tag while keeping the existing tag with ID 500000000000000001 intact.
    await user.type(within(inspector).getByLabelText('New forum tag name'), 'Solved');
    await user.click(within(inspector).getByRole('button', { name: 'Add Tag' }));
    await user.click(within(inspector).getByRole('button', { name: 'Save Changes' }));

    await waitFor(() => {
      const patchCall = apiFetchSpy.mock.calls.find(
        ([path, opts]) =>
          path === '/api/channels/200000000000000011' && opts?.method === 'PATCH'
      );
      expect(patchCall).toBeDefined();
      const body = JSON.parse(patchCall[1].body);
      expect(body.available_tags).toEqual([
        {
          id: '500000000000000001',
          name: 'Question',
          moderated: false,
          emoji_id: null,
          emoji_name: '❓',
        },
        {
          id: null,
          name: 'Solved',
          moderated: false,
          emoji_id: null,
          emoji_name: null,
        },
      ]);
    });
  });

  it(
    'syncs permissions via confirmation dialog and blocks sync on actively locked channels',
    async () => {
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    apiFetchSpy.mockResolvedValueOnce({
      ok: true,
      channel_id: '200000000000000010',
      synced: true,
      overwrite_count: 2,
    });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());

    const user = userEvent.setup();
    renderStudio();

    await screen.findByText('general-chat');

    // Locked channel disables sync button.
    await user.click(screen.getByRole('button', { name: 'locked-incident' }));
    const inspector = screen.getByLabelText('Channel inspector');
    expect(within(inspector).getByRole('button', { name: 'Sync with Category' })).toBeDisabled();

    // Custom unlocked channel allows sync via ConfirmDialog.
    await user.click(screen.getByRole('button', { name: 'general-chat' }));
    await user.click(within(inspector).getByRole('button', { name: 'Sync with Category' }));

    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Sync Permissions' }));

    await waitFor(() => {
      expect(apiFetchSpy).toHaveBeenCalledWith(
        '/api/channels/200000000000000010/sync-permissions',
        expect.objectContaining({ method: 'POST' })
      );
    });
  }, 15000);

  it(
    'handles create, clone, and safe delete dialogs (protected channel disabled, category orphan notice, bot-linked name gate with query params)',
    async () => {
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    apiFetchSpy.mockResolvedValueOnce({
      ok: true,
      channel_id: '200000000000000099',
      name: 'events-chat',
      kind: 'text',
      parent_id: '300000000000000001',
      synced_with_category: true,
    });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    apiFetchSpy.mockResolvedValueOnce({
      ok: true,
      channel_id: '200000000000000100',
      source_channel_id: '200000000000000010',
      name: 'general-chat-copy',
      kind: 'text',
      parent_id: '300000000000000001',
      copied_permissions: false,
    });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    // Step-up challenge issued when opening the Staff Operations category delete modal
    apiFetchSpy.mockResolvedValueOnce({
      confirmation_token: 'step-up-cat-delete-token',
      action_type: 'channel_delete',
      target_id: '300000000000000002',
      expires_at: new Date(Date.now() + 300_000).toISOString(),
      ttl_seconds: 300,
    });
    // Step-up challenge issued when opening the #mod-log delete modal
    apiFetchSpy.mockResolvedValueOnce({
      confirmation_token: 'step-up-modlog-delete-token',
      action_type: 'channel_delete',
      target_id: '200000000000000020',
      expires_at: new Date(Date.now() + 300_000).toISOString(),
      ttl_seconds: 300,
    });
    apiFetchSpy.mockResolvedValueOnce({
      ok: true,
      channel_id: '200000000000000020',
      name: 'mod-log',
      kind: 'text',
      orphaned_children_count: 0,
      cleaned_lock: false,
    });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());

    const user = userEvent.setup();
    renderStudio();

    await screen.findByText('rules');
    const inspector = screen.getByLabelText('Channel inspector');

    // 1. Protected Community Rules channel disables Delete button.
    expect(within(inspector).getByRole('button', { name: 'Delete' })).toBeDisabled();

    // 2. Create channel modal submits POST /api/channels.
    await user.click(screen.getByRole('button', { name: 'New Channel' }));
    const createDialog = await screen.findByRole('dialog');
    await user.type(within(createDialog).getByLabelText('Channel Name'), 'events-chat');
    await user.selectOptions(
      within(createDialog).getByLabelText('Parent Category'),
      '300000000000000001'
    );
    await user.click(within(createDialog).getByRole('button', { name: 'Create Channel' }));

    await waitFor(() => {
      expect(apiFetchSpy).toHaveBeenCalledWith(
        '/api/channels',
        expect.objectContaining({ method: 'POST' })
      );
    });

    // 3. Clone channel modal submits POST /api/channels/{id}/clone.
    await user.click(screen.getByRole('button', { name: 'general-chat' }));
    await user.click(within(inspector).getByRole('button', { name: 'Clone' }));
    const cloneDialog = await screen.findByRole('dialog');
    await user.click(within(cloneDialog).getByRole('button', { name: 'Clone Channel' }));

    await waitFor(() => {
      expect(apiFetchSpy).toHaveBeenCalledWith(
        '/api/channels/200000000000000010/clone',
        expect.objectContaining({ method: 'POST' })
      );
    });

    // 4. Deleting a Category shows orphan notice & requires typing exact name.
    await user.click(screen.getByRole('button', { name: /^Staff Operations/i }));
    await user.click(within(inspector).getByRole('button', { name: 'Delete' }));
    const catDeleteDialog = await screen.findByRole('dialog');
    expect(
      within(catDeleteDialog).getByText(/to Uncategorized without deleting them/i)
    ).toBeInTheDocument();
    expect(within(catDeleteDialog).getByRole('button', { name: 'Delete Category' })).toBeDisabled();
    await user.click(within(catDeleteDialog).getByRole('button', { name: 'Cancel' }));

    // 5. Deleting bot-linked #mod-log requires exact name & sends query params with NO body.
    await user.click(screen.getByRole('button', { name: 'mod-log' }));
    await user.click(within(inspector).getByRole('button', { name: 'Delete' }));
    const modDeleteDialog = await screen.findByRole('dialog');
    const confirmBtn = within(modDeleteDialog).getByRole('button', { name: 'Delete Channel' });
    expect(confirmBtn).toBeDisabled();

    await user.type(within(modDeleteDialog).getByLabelText(/Audit log reason/i), 'Retiring');
    await user.type(within(modDeleteDialog).getByPlaceholderText('mod-log'), 'mod-log');
    await waitFor(() => expect(confirmBtn).not.toBeDisabled());
    await user.click(confirmBtn);

    await waitFor(() => {
      const delCall = apiFetchSpy.mock.calls.find(
        ([p, opts]) => p.startsWith('/api/channels/200000000000000020?') && opts?.method === 'DELETE'
      );
      expect(delCall).toBeDefined();
      expect(delCall[0]).toContain('confirm=true');
      expect(delCall[0]).toContain('acknowledge_bot_usage=true');
      expect(delCall[0]).toContain('reason=Retiring');
      expect(delCall[1].body).toBeUndefined();
      expect(delCall[1].headers?.['X-WLM-Step-Up-Token']).toBe('step-up-modlog-delete-token');
    });
  }, 15000);

  it(
    'previews eligible vs skipped channels in bulk action ConfirmDialog and calls POST /api/channels/bulk',
    async () => {
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());
    apiFetchSpy.mockResolvedValueOnce({
      ok: true,
      action: 'sync_permissions',
      updated: ['200000000000000010'],
      skipped: [
        {
          channel_id: '200000000000000012',
          name: 'locked-incident',
          reason: 'Channel has an active /lock',
        },
      ],
      failed: [],
    });
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());

    const user = userEvent.setup();
    renderStudio();

    await screen.findByText('general-chat');

    // Select #general-chat (custom) and #locked-incident (locked).
    await user.click(screen.getByLabelText('Select #general-chat for bulk actions'));
    await user.click(screen.getByLabelText('Select #locked-incident for bulk actions'));

    const bulkBar = await screen.findByRole('region', { name: 'Bulk channel actions' });
    await user.click(within(bulkBar).getByRole('button', { name: 'Sync Permissions' }));

    const previewDialog = await screen.findByRole('dialog');
    expect(within(previewDialog).getByText('Will update (1):')).toBeInTheDocument();
    expect(within(previewDialog).getByText('Will skip (1):')).toBeInTheDocument();
    expect(
      within(previewDialog).getByText(/Active \/lock prevents permission sync/i)
    ).toBeInTheDocument();

    await user.click(within(previewDialog).getByRole('button', { name: 'Apply to 1 Channel' }));

    await waitFor(() => {
      const bulkCall = apiFetchSpy.mock.calls.find(
        ([p, opts]) => p === '/api/channels/bulk' && opts?.method === 'POST'
      );
      expect(bulkCall).toBeDefined();
      const body = JSON.parse(bulkCall[1].body);
      expect(body.action).toBe('sync_permissions');
      expect(body.channel_ids).toEqual(['200000000000000010', '200000000000000012']);
    });
  }, 15000);

  it('enforces read-only mode when actor lacks live Discord Manage Channels', async () => {
    apiFetchSpy.mockResolvedValueOnce(
      makeStudioSnapshot({
        actor_can_manage_channels: false,
        actor_can_sync_permissions: false,
      })
    );

    renderStudio();

    expect(await screen.findByText('Read-only mode active')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'New Category' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'New Channel' })).toBeDisabled();
  });

  it('guards unsaved edits when closing the <xl mobile inspector drawer and clears dirty state on discard', async () => {
    window.matchMedia = createMatchMedia(() => false);
    apiFetchSpy.mockResolvedValueOnce(makeStudioSnapshot());

    const user = userEvent.setup();
    const { onDirtyChange } = renderStudio();

    await screen.findByText('general-chat');

    // Open mobile inspector slide-over drawer.
    await user.click(screen.getByRole('button', { name: 'general-chat' }));
    const drawer = await screen.findByRole('dialog', { name: 'Channel inspector drawer' });

    // Edit channel topic to mark inspector dirty.
    const topicInput = within(drawer).getByLabelText('Channel Topic');
    await user.type(topicInput, ' updated');
    await waitFor(() => {
      expect(onDirtyChange).toHaveBeenLastCalledWith(true);
    });

    // Attempting to close drawer opens Discard confirmation dialog.
    await user.click(within(drawer).getByRole('button', { name: 'Close inspector' }));
    const confirmDialog = await screen.findByRole('dialog', {
      name: 'Discard unsaved channel edits?',
    });
    expect(
      within(confirmDialog).getByText(/Closing the inspector now will discard those edits/i)
    ).toBeInTheDocument();

    // Stay Here keeps the drawer open with edits intact.
    await user.click(within(confirmDialog).getByRole('button', { name: 'Stay Here' }));
    await waitFor(() => {
      expect(
        screen.queryByRole('dialog', { name: 'Discard unsaved channel edits?' })
      ).not.toBeInTheDocument();
    });
    expect(screen.getByRole('dialog', { name: 'Channel inspector drawer' })).toBeInTheDocument();

    // Confirming Discard Edits closes the drawer and resets dirty state to false.
    await user.click(within(drawer).getByRole('button', { name: 'Close inspector' }));
    const confirmAgain = await screen.findByRole('dialog', {
      name: 'Discard unsaved channel edits?',
    });
    await user.click(within(confirmAgain).getByRole('button', { name: 'Discard Edits' }));

    await waitFor(() => {
      expect(
        screen.queryByRole('dialog', { name: 'Channel inspector drawer' })
      ).not.toBeInTheDocument();
      expect(
        screen.queryByRole('dialog', { name: 'Discard unsaved channel edits?' })
      ).not.toBeInTheDocument();
      expect(onDirtyChange).toHaveBeenLastCalledWith(false);
    });

    // Subsequent channel selection opens cleanly with no phantom discard prompt.
    await user.click(screen.getByRole('button', { name: 'mod-log' }));
    expect(
      await screen.findByRole('dialog', { name: 'Channel inspector drawer' })
    ).toBeInTheDocument();
    expect(
      screen.queryByRole('dialog', { name: 'Discard unsaved channel edits?' })
    ).not.toBeInTheDocument();
  });

  it('contains zero legacy Tailwind numeric palette classes and zero em or en dashes in Channels Studio files', () => {
    const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
    const filesToCheck = [
      path.join(srcRoot, 'pages/ChannelsStudio.jsx'),
      path.join(srcRoot, 'components/channels/channelConstants.js'),
      path.join(srcRoot, 'components/channels/ChannelTreePane.jsx'),
      path.join(srcRoot, 'components/channels/ChannelInspectorPane.jsx'),
      path.join(srcRoot, 'components/channels/ForumTagsEditor.jsx'),
      path.join(srcRoot, 'components/channels/BulkChannelActionBar.jsx'),
      path.join(srcRoot, 'components/channels/ChannelCreateModal.jsx'),
      path.join(srcRoot, 'components/channels/ChannelCloneModal.jsx'),
    ];

    const legacyPaletteRegex =
      /\b(?:bg|text|border|ring|from|to|via)-(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d{2,3}\b/;
    const dashRegex = /[\u2013\u2014]/;

    for (const filePath of filesToCheck) {
      const source = fs.readFileSync(filePath, 'utf8');
      expect(source, `Legacy Tailwind palette class found in ${filePath}`).not.toMatch(
        legacyPaletteRegex
      );
      expect(source, `Em or en dash found in ${filePath}`).not.toMatch(dashRegex);
    }

    const guideText = JSON.stringify(PAGE_GUIDES.channels);
    expect(guideText).not.toMatch(dashRegex);
  });

  it('disables Create and Clone at the 500-channel server cap and gates unmanageable rows + announces reorders', async () => {
    const base = makeStudioSnapshot({
      total_channel_count: 500,
      max_guild_channels: 500,
    });
    const unmanageableOther = {
      id: '200000000000000077',
      name: 'legacy-media',
      kind: 'other',
      discord_type: 16,
      parent_id: '300000000000000001',
      position: 5,
      topic: null,
      nsfw: false,
      rate_limit_per_user: 0,
      default_auto_archive_duration: null,
      default_thread_rate_limit_per_user: null,
      bitrate: null,
      user_limit: null,
      rtc_region: null,
      video_quality_mode: null,
      default_sort_order: null,
      default_forum_layout: null,
      require_tag: false,
      default_reaction_emoji_id: null,
      default_reaction_emoji_name: null,
      available_tags: [],
      permission_sync_state: 'unknown',
      bot_can_manage: false,
      actor_can_manage: true,
      lock_status: null,
      protected_kind: null,
      usages: [],
    };
    base.categories[0].channels.push(unmanageableOther);
    apiFetchSpy.mockResolvedValueOnce(base);

    const user = userEvent.setup();
    renderStudio();

    await screen.findByText('legacy-media');

    // 500-channel cap disables top Create buttons & quick-create button
    expect(screen.getByRole('button', { name: 'New Category' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'New Channel' })).toBeDisabled();
    expect(
      screen.getByRole('button', { name: 'Add channel inside Community Hub' })
    ).toBeDisabled();

    // Unmanageable row is not draggable
    const legacyRow = screen.getByRole('button', { name: 'legacy-media' }).closest('[draggable]');
    expect(legacyRow).toHaveAttribute('draggable', 'false');

    // Clone disabled on unmanageable/other channel
    await user.click(screen.getByRole('button', { name: 'legacy-media' }));
    const inspector = screen.getByLabelText('Channel inspector');
    expect(within(inspector).getByRole('button', { name: 'Clone' })).toBeDisabled();

    // Moving a manageable channel announces via aria-live polite region
    await user.click(screen.getByRole('button', { name: 'Move #general-chat down' }));
    await waitFor(() => {
      expect(screen.getByRole('status')).toHaveTextContent(/Moved #general-chat down/i);
    });
  });

  it('flags legacy over-cap voice bitrate with 1-click Reset to server max and validates forum require_tag with 0 tags', async () => {
    const base = makeStudioSnapshot({
      guild_max_bitrate: 96000,
    });
    const overCapVoice = {
      id: '200000000000000088',
      name: 'boosted-voice',
      kind: 'voice',
      discord_type: 2,
      parent_id: '300000000000000001',
      position: 4,
      topic: null,
      nsfw: false,
      rate_limit_per_user: 0,
      default_auto_archive_duration: null,
      default_thread_rate_limit_per_user: null,
      bitrate: 128000,
      user_limit: 5,
      rtc_region: null,
      video_quality_mode: 1,
      default_sort_order: null,
      default_forum_layout: null,
      require_tag: false,
      default_reaction_emoji_id: null,
      default_reaction_emoji_name: null,
      available_tags: [],
      permission_sync_state: 'synced',
      bot_can_manage: true,
      actor_can_manage: true,
      lock_status: null,
      protected_kind: null,
      usages: [],
    };
    const emptyForum = {
      id: '200000000000000089',
      name: 'empty-forum',
      kind: 'forum',
      discord_type: 15,
      parent_id: '300000000000000001',
      position: 5,
      topic: 'Ask anything',
      nsfw: false,
      rate_limit_per_user: 0,
      default_auto_archive_duration: 1440,
      default_thread_rate_limit_per_user: 0,
      bitrate: null,
      user_limit: null,
      rtc_region: null,
      video_quality_mode: null,
      default_sort_order: 0,
      default_forum_layout: 1,
      require_tag: false,
      default_reaction_emoji_id: null,
      default_reaction_emoji_name: null,
      available_tags: [],
      permission_sync_state: 'synced',
      bot_can_manage: true,
      actor_can_manage: true,
      lock_status: null,
      protected_kind: null,
      usages: [],
    };
    base.categories[0].channels.push(overCapVoice, emptyForum);
    apiFetchSpy.mockResolvedValueOnce(base);
    apiFetchSpy.mockResolvedValueOnce({ ok: true, channel_id: overCapVoice.id, updated_fields: ['bitrate'] });
    apiFetchSpy.mockResolvedValueOnce(base);

    const user = userEvent.setup();
    renderStudio();

    await screen.findByText('boosted-voice');
    await user.click(screen.getByRole('button', { name: 'boosted-voice' }));
    const inspector = screen.getByLabelText('Channel inspector');

    // Legacy over-cap notice & 1-click Reset to server max (96 kbps)
    expect(
      within(inspector).getByText(
        /retains a legacy 128 kbps bitrate above the current server cap \(96 kbps\)/i
      )
    ).toBeInTheDocument();
    await user.click(within(inspector).getByRole('button', { name: 'Reset to server max' }));
    await user.click(within(inspector).getByRole('button', { name: 'Save Changes' }));

    await waitFor(() => {
      const patchCall = apiFetchSpy.mock.calls.find(
        ([p, opts]) => p === '/api/channels/200000000000000088' && opts?.method === 'PATCH'
      );
      expect(patchCall).toBeDefined();
      expect(JSON.parse(patchCall[1].body)).toEqual({ bitrate: 96000 });
    });

    // Forum require_tag validation with 0 tags blocks PATCH
    await user.click(screen.getByRole('button', { name: 'empty-forum' }));
    const requireTagCheckbox = within(inspector).getByRole('checkbox', {
      name: /Require tag on new posts/i,
    });
    await user.click(requireTagCheckbox);
    await user.click(within(inspector).getByRole('button', { name: 'Save Changes' }));
    expect(
      within(inspector).getByText(
        /Add at least one forum tag before requiring tags on new posts/i
      )
    ).toBeInTheDocument();
  });
});
