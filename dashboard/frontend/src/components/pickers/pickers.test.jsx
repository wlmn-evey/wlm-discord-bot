import React, { useState } from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../../api';
import { GuildContext, useGuilds } from '../../context/GuildContext';
import { GuildProvider } from '../../context/GuildProvider';
import { GuildMetadataContext, useGuildMetadata } from '../../context/GuildMetadataContext';
import { GuildMetadataProvider } from '../../context/GuildMetadataProvider';
import { ToastProvider } from '../../context/ToastProvider';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import ServerPicker from '../../pages/ServerPicker';
import { SANDBOX_GUILD_ID, resetSandboxState } from '../../sandbox';
import {
  CategoryPicker,
  ChannelPicker,
  MemberPicker,
  RolePicker,
} from './index';

const MOCK_CHANNELS = [
  { id: '100', name: 'Staff & Moderation', kind: 'category', position: 0 },
  { id: '101', name: 'Community', kind: 'category', position: 1 },
  {
    id: '201',
    name: 'general',
    kind: 'text',
    parent_id: '101',
    parent_name: 'Community',
    position: 0,
    bot_can_view: true,
    bot_can_send: true,
    bot_can_create_private_threads: true,
    bot_can_manage_threads: true,
    bot_can_embed_links: true,
  },
  {
    id: '202',
    name: 'announcements',
    kind: 'news',
    parent_id: '101',
    parent_name: 'Community',
    position: 1,
    bot_can_view: true,
    bot_can_send: true,
  },
  {
    id: '203',
    name: 'mod-alerts',
    kind: 'text',
    parent_id: '100',
    parent_name: 'Staff & Moderation',
    position: 0,
    bot_can_view: true,
    bot_can_send: false,
    bot_can_create_private_threads: false,
    bot_can_manage_threads: false,
  },
  {
    id: '204',
    name: 'secret-vault',
    kind: 'text',
    parent_id: '100',
    parent_name: 'Staff & Moderation',
    position: 1,
    bot_can_view: false,
    bot_can_send: false,
  },
];

const MOCK_ROLES = [
  { id: '999999999999999999', name: '@everyone', position: 0, managed: false, is_everyone: true, color: 0 },
  { id: '301', name: 'Admin', position: 20, managed: false, bot_can_manage: false, member_count: 3, color: 0xe74c3c },
  { id: '302', name: 'Bot Role', position: 15, managed: true, bot_can_manage: false, member_count: 1, color: 0x3498db },
  { id: '303', name: 'Member', position: 10, managed: false, bot_can_manage: true, cosmetic_eligible: true, member_count: 2450, color: 0x2ecc71 },
  { id: '304', name: 'Supporter', position: 8, managed: false, bot_can_manage: true, cosmetic_eligible: true, member_count: 42, color: 0 },
  { id: '305', name: 'Helper', position: 6, managed: false, bot_can_manage: true, cosmetic_eligible: true, member_count: 12, color: 0x0d9488 },
];

function makeMetaValue(overrides = {}) {
  const channels = overrides.channels ?? MOCK_CHANNELS;
  const roles = overrides.roles ?? MOCK_ROLES;
  return {
    guildId: '999999999999999999',
    guildName: 'Existing Community',
    botConnected: true,
    botPermissions: {
      manage_channels: true,
      manage_roles: true,
      manage_nicknames: true,
      create_private_threads: true,
      manage_threads: true,
      embed_links: true,
    },
    botTopPosition: 15,
    botTopRoleId: '302',
    botCeilingCompressed: false,
    hasCommunity: true,
    hasNewsFeature: true,
    memberCount: 2500,
    channels,
    textChannels: channels.filter((c) => c.kind === 'text' || c.kind === 'news'),
    forumChannels: channels.filter((c) => c.kind === 'forum'),
    categories: channels.filter((c) => c.kind === 'category'),
    roles,
    upsertChannel: vi.fn(),
    upsertRole: vi.fn(),
    refreshMetadata: vi.fn(),
    ...overrides,
  };
}

function renderWithMeta(ui, metaOverrides = {}) {
  const metaValue = makeMetaValue(metaOverrides);
  const result = render(
    <ToastProvider>
      <GuildMetadataContext.Provider value={metaValue}>{ui}</GuildMetadataContext.Provider>
    </ToastProvider>
  );
  return { ...result, metaValue };
}

describe('ChannelPicker', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('groups channels by category, searches, highlights suggested match, and shows live permission badges', async () => {
    const user = userEvent.setup();

    function Harness() {
      const [val, setVal] = useState('');
      return (
        <ChannelPicker
          id="host-ch"
          label="Private Thread Host"
          value={val}
          onChange={setVal}
          kind="text_only"
          requiredPermissions={['view', 'send', 'create_private_threads', 'manage_threads']}
          preset="ask_mod_parent"
          suggestedId="201"
          suggestedReason="Matched #general"
        />
      );
    }

    renderWithMeta(<Harness />);

    const trigger = screen.getByRole('combobox', { name: 'Private Thread Host' });
    await user.click(trigger);

    // Excludes Announcement (`news`) channel when kind="text_only"
    expect(screen.queryByRole('option', { name: /#announcements|📢announcements/i })).not.toBeInTheDocument();
    expect(screen.getByText('Suggested match')).toBeInTheDocument();
    expect(screen.getByText('Community')).toBeInTheDocument();
    expect(screen.getByText('Staff & Moderation')).toBeInTheDocument();

    // Selecting suggested match applies value and shows Bot ready badge
    await user.click(screen.getByRole('button', { name: 'Use match' }));
    expect(screen.getByText('Bot ready')).toBeInTheDocument();

    // Search for a channel missing send permission and select it
    await user.click(trigger);
    await user.type(screen.getByRole('searchbox'), 'mod-alerts');
    await user.click(screen.getByRole('option', { name: /#mod-alerts/i }));
    expect(screen.getByText('Needs Send Messages permission')).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('shows inline bot-create CTA when 0 Forum channels exist and disables creation cleanly when Manage Channels is missing', async () => {
    const user = userEvent.setup();

    const { rerender } = renderWithMeta(
      <ChannelPicker
        id="qa-forum"
        label="Default Q&A Forum"
        value=""
        onChange={vi.fn()}
        kind="forum"
        preset="qa_forum"
      />
    );

    await user.click(screen.getByRole('combobox', { name: 'Default Q&A Forum' }));
    expect(screen.getByText('No Forum channels exist in this server yet.')).toBeInTheDocument();
    const createButtons = screen.getAllByRole('button', {
      name: /Let the bot set up 💬community-qa/i,
    });
    expect(createButtons.length).toBeGreaterThanOrEqual(1);
    expect(createButtons[0]).not.toBeDisabled();

    // Now test missing Manage Channels permission
    const lockedMeta = makeMetaValue({
      botPermissions: { manage_channels: false, manage_roles: true },
    });
    rerender(
      <ToastProvider>
        <GuildMetadataContext.Provider value={lockedMeta}>
          <ChannelPicker
            id="qa-forum"
            label="Default Q&A Forum"
            value=""
            onChange={vi.fn()}
            kind="forum"
            preset="qa_forum"
          />
        </GuildMetadataContext.Provider>
      </ToastProvider>
    );

    const footerBtn = screen.getByRole('button', {
      name: /Let the bot set up 💬community-qa/i,
    });
    expect(footerBtn).toBeDisabled();
    expect(screen.getByText('Needs Manage Channels permission in Discord.')).toBeInTheDocument();
  });

  it('supports multi-select with removable chips', async () => {
    const user = userEvent.setup();

    function MultiHarness() {
      const [vals, setVals] = useState([]);
      return (
        <ChannelPicker
          id="exempt-chs"
          label="Exempt Channels"
          multiple
          value={vals}
          onChange={setVals}
          kind="text"
          allowCreate={false}
        />
      );
    }

    renderWithMeta(<MultiHarness />);
    await user.click(screen.getByRole('combobox', { name: 'Exempt Channels' }));
    await user.click(screen.getByRole('option', { name: /#general/i }));
    await user.click(screen.getByRole('option', { name: /announcements/i }));
    await user.click(screen.getByRole('button', { name: 'Done' }));

    expect(screen.getByRole('button', { name: 'Remove #general' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Remove .*announcements/i })).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Remove #general' }));
    expect(screen.queryByRole('button', { name: 'Remove #general' })).not.toBeInTheDocument();
  });
});

describe('RolePicker', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('strips @everyone and managed roles, flags roles above bot ceiling, and supports color-shadow checks', async () => {
    const user = userEvent.setup();

    function Harness() {
      const [val, setVal] = useState('');
      return (
        <RolePicker
          id="member-role"
          label="Member Role"
          value={val}
          onChange={setVal}
          mustBeManageable
          showColorShadowWarning
          preset="approval_member"
        />
      );
    }

    renderWithMeta(<Harness />);
    const trigger = screen.getByRole('combobox', { name: 'Member Role' });
    await user.click(trigger);

    // @everyone and managed bot role must be filtered out
    expect(screen.queryByRole('option', { name: /@everyone/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('option', { name: /@Bot Role/i })).not.toBeInTheDocument();

    // Admin role above bot ceiling shows "Above bot role" badge
    const adminOpt = screen.getByRole('option', { name: /@Admin/i });
    expect(within(adminOpt).getByText('Above bot role')).toBeInTheDocument();

    // Selecting Admin shows alert explaining how to drag bot role above it
    await user.click(adminOpt);
    expect(screen.getByRole('alert')).toHaveTextContent(
      /sits at or above the bot's highest role in Discord/i
    );

    // Selecting uncolored Supporter triggers no-color guidance
    await user.click(trigger);
    await user.click(screen.getByRole('option', { name: /@Supporter/i }));
    expect(screen.getByText(/has no role color set in Discord/i)).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('disables inline role creation when Manage Roles permission is missing', async () => {
    const user = userEvent.setup();

    renderWithMeta(
      <RolePicker
        id="supporter-role"
        label="Supporter Role"
        value=""
        onChange={vi.fn()}
        preset="supporter"
      />,
      { botPermissions: { manage_channels: true, manage_roles: false } }
    );

    await user.click(screen.getByRole('combobox', { name: 'Supporter Role' }));
    const createBtn = screen.getByRole('button', {
      name: /Let the bot create & set up @Supporter/i,
    });
    expect(createBtn).toBeDisabled();
    expect(screen.getByText('Needs Manage Roles permission in Discord.')).toBeInTheDocument();
  });
});

describe('CategoryPicker and MemberPicker', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('lists categories with channel counts and allows multi-select', async () => {
    const user = userEvent.setup();

    function CatHarness() {
      const [vals, setVals] = useState([]);
      return (
        <CategoryPicker
          id="xp-cats"
          label="Excluded Categories"
          multiple
          value={vals}
          onChange={setVals}
        />
      );
    }

    renderWithMeta(<CatHarness />);
    await user.click(screen.getByRole('combobox', { name: 'Excluded Categories' }));
    const staffOpt = screen.getByRole('option', { name: /Staff & Moderation/i });
    expect(within(staffOpt).getByText('2 chs')).toBeInTheDocument();
    await user.click(staffOpt);
    await user.click(screen.getByRole('button', { name: 'Done' }));
    expect(screen.getByRole('button', { name: 'Remove Staff & Moderation' })).toBeInTheDocument();
  });

  it('searches /api/members and supports direct Discord User ID fallback in MemberPicker', async () => {
    const user = userEvent.setup();
    const fetchSpy = vi.spyOn(api, 'apiFetch').mockResolvedValue({
      members: [
        {
          user_id: '555555555555555555',
          display_name: 'Alex (she/her)',
          username: 'alex_dev',
          is_bot: false,
        },
      ],
    });

    function MemberHarness() {
      const [vals, setVals] = useState([]);
      return (
        <MemberPicker
          id="notify-users"
          label="Notify Staff Members"
          multiple
          value={vals}
          onChange={setVals}
        />
      );
    }

    renderWithMeta(<MemberHarness />);
    await user.click(screen.getByRole('combobox', { name: 'Notify Staff Members' }));
    const searchBox = screen.getByRole('searchbox');
    await user.type(searchBox, 'alex');

    await waitFor(() => {
      expect(fetchSpy).toHaveBeenCalledWith(
        '/api/members?q=alex&limit=12',
        expect.objectContaining({ signal: expect.any(AbortSignal) })
      );
    });

    const opt = await screen.findByRole('option', { name: /Alex \(she\/her\)/i });
    await user.click(opt);
    expect(screen.getByRole('button', { name: /Remove Alex \(she\/her\)/i })).toBeInTheDocument();

    // Direct uncached snowflake ID fallback
    fetchSpy.mockResolvedValueOnce({ members: [] });
    await user.clear(searchBox);
    await user.type(searchBox, '777777777777777777');
    const rawOpt = await screen.findByRole('option', { name: /Discord User 777777777777777777/i });
    await user.click(rawOpt);
    expect(
      screen.getByRole('button', { name: 'Remove User 777777777777777777' })
    ).toBeInTheDocument();
  });
});

describe('InlineProvisionModal & GuildMetadataProvider optimistic upsert', () => {
  beforeEach(() => {
    api.setActiveGuildId('999999999999999999');
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('provisions a channel, upserts created category + channel into GuildMetadataProvider immediately, and auto-selects it', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGuildMetadata').mockResolvedValue({
      bot_connected: true,
      guild_id: '999999999999999999',
      guild_name: 'Existing Community',
      bot_permissions: { manage_channels: true, manage_roles: true },
      bot_top_role_position: 15,
      has_community: true,
      channels: MOCK_CHANNELS,
      roles: MOCK_ROLES,
    });

    const provisionSpy = vi.spyOn(api, 'provisionChannel').mockResolvedValue({
      ok: true,
      created_category: { id: '900', name: 'Moderation', kind: 'category', position: 2 },
      channel: {
        id: '901',
        name: 'mod-log',
        kind: 'text',
        parent_id: '900',
        parent_name: 'Moderation',
        bot_can_view: true,
        bot_can_send: true,
      },
      warnings: [],
    });

    function LiveHarness() {
      const [chId, setChId] = useState('');
      return (
        <GuildMetadataProvider enabled guildId="999999999999999999" botOnline>
          <ChannelPicker
            id="mod-log-live"
            label="Mod Log Channel"
            value={chId}
            onChange={setChId}
            preset="mod_log"
          />
          <div data-testid="selected-channel-id">{chId}</div>
        </GuildMetadataProvider>
      );
    }

    render(
      <ToastProvider>
        <LiveHarness />
      </ToastProvider>
    );

    await waitFor(() => {
      expect(api.getGuildMetadata).toHaveBeenCalledTimes(1);
    });

    await user.click(screen.getByRole('combobox', { name: 'Mod Log Channel' }));
    await user.click(screen.getByRole('button', { name: /Let the bot set up #mod-log/i }));

    const dialog = await screen.findByRole('dialog', {
      name: 'Let the bot create & set up a channel',
    });
    await user.click(within(dialog).getByRole('button', { name: 'Create & Select Channel' }));

    await waitFor(() => {
      expect(provisionSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          purpose: 'mod_log',
          name: 'mod-log',
          kind: 'text',
          privacy_preset: 'staff_only',
        }),
        '999999999999999999'
      );
    });

    await waitFor(() => {
      expect(screen.getByTestId('selected-channel-id')).toHaveTextContent('901');
    });

    // Trigger immediately shows #mod-log (no stale "Missing channel" flash) and Bot ready
    expect(screen.getByRole('combobox', { name: 'Mod Log Channel' })).toHaveTextContent('#mod-log');
    expect(screen.getByText('Bot ready')).toBeInTheDocument();
  });

  it('handles 409 channel_already_exists recovery (reuse existing or create duplicate)', async () => {
    const user = userEvent.setup();
    const provisionSpy = vi.spyOn(api, 'provisionChannel').mockRejectedValueOnce(
      new api.ApiError('A channel named #mod-log already exists.', {
        status: 409,
        code: 'channel_already_exists',
        data: {
          code: 'channel_already_exists',
          existing_channel: {
            id: '888',
            name: 'mod-log',
            kind: 'text',
            bot_can_view: true,
            bot_can_send: true,
          },
        },
      })
    );

    const onChange = vi.fn();
    const { metaValue } = renderWithMeta(
      <ChannelPicker
        id="dup-ch"
        label="Mod Log"
        value=""
        onChange={onChange}
        preset="mod_log"
      />
    );

    await user.click(screen.getByRole('combobox', { name: 'Mod Log' }));
    await user.click(screen.getByRole('button', { name: /Let the bot set up #mod-log/i }));

    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Create & Select Channel' }));

    const reuseBtn = await within(dialog).findByRole('button', { name: 'Use existing #mod-log' });
    expect(within(dialog).getByRole('button', { name: 'Create duplicate anyway' })).toBeInTheDocument();

    await user.click(reuseBtn);
    expect(provisionSpy).toHaveBeenCalledTimes(1);
    expect(metaValue.upsertChannel).toHaveBeenCalledWith(
      expect.objectContaining({ id: '888', name: 'mod-log' })
    );
    expect(onChange).toHaveBeenCalledWith('888');
  });

  it('handles 400 community_required by offering one-click fallback to Standard Text Channel', async () => {
    const user = userEvent.setup();
    const provisionSpy = vi
      .spyOn(api, 'provisionChannel')
      .mockRejectedValueOnce(
        new api.ApiError('Forum channels require Discord Community Mode.', {
          status: 400,
          code: 'community_required',
          data: { code: 'community_required', fallback_kind: 'text' },
        })
      )
      .mockResolvedValueOnce({
        ok: true,
        channel: {
          id: '955',
          name: 'suggestions',
          kind: 'text',
          bot_can_view: true,
          bot_can_send: true,
        },
        warnings: [],
      });

    const onChange = vi.fn();
    renderWithMeta(
      <ChannelPicker
        id="board-ch"
        label="Suggestion Board"
        value=""
        onChange={onChange}
        kind="text_or_forum"
        preset="suggestion_board"
      />,
      { hasCommunity: false }
    );

    await user.click(screen.getByRole('combobox', { name: 'Suggestion Board' }));
    await user.click(screen.getByRole('button', { name: /Let the bot set up 💬suggestions/i }));

    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Create & Select Channel' }));

    const fallbackBtn = await within(dialog).findByRole('button', {
      name: /Create as Standard Text Channel/i,
    });
    await user.click(fallbackBtn);

    await waitFor(() => {
      expect(provisionSpy).toHaveBeenCalledTimes(2);
    });
    expect(provisionSpy.mock.calls[1][0].kind).toBe('text');
    expect(onChange).toHaveBeenCalledWith('955');
  });

  it('provisions a role with optimistic upsertRole and handles 409 role_already_exists cleanly', async () => {
    const user = userEvent.setup();
    const provisionSpy = vi
      .spyOn(api, 'provisionRole')
      .mockRejectedValueOnce(
        new api.ApiError('Role @Supporter already exists.', {
          status: 409,
          code: 'role_already_exists',
          data: {
            code: 'role_already_exists',
            existing_role: { id: '304', name: 'Supporter', color: 0xf1c40f, bot_can_manage: true },
          },
        })
      )
      .mockResolvedValueOnce({
        ok: true,
        role: { id: '777', name: 'Supporter', color: 0xf1c40f, position: 5, bot_can_manage: true },
      });

    const onChange = vi.fn();
    const { metaValue } = renderWithMeta(
      <RolePicker
        id="supporter-create"
        label="Supporter Role"
        value=""
        onChange={onChange}
        mustBeManageable
        preset="supporter"
      />
    );

    await user.click(screen.getByRole('combobox', { name: 'Supporter Role' }));
    await user.click(
      screen.getByRole('button', { name: /Let the bot create & set up @Supporter/i })
    );

    const dialog = await screen.findByRole('dialog', {
      name: 'Let the bot create & set up a role',
    });
    await user.click(within(dialog).getByRole('button', { name: 'Create & Select Role' }));

    // 409 conflict offers "Create duplicate anyway" -> triggers retry with allow_duplicate: true
    const dupBtn = await within(dialog).findByRole('button', { name: 'Create duplicate anyway' });
    await user.click(dupBtn);

    await waitFor(() => {
      expect(provisionSpy).toHaveBeenCalledTimes(2);
    });
    expect(provisionSpy.mock.calls[1][0]).toEqual(
      expect.objectContaining({
        purpose: 'supporter',
        name: 'Supporter',
        allow_duplicate: true,
      })
    );
    expect(metaValue.upsertRole).toHaveBeenCalledWith(
      expect.objectContaining({ id: '777', name: 'Supporter' })
    );
    expect(onChange).toHaveBeenCalledWith('777');
  });

  it('omits staff_role_ids when provisionContext.staff_role_ids is empty []', async () => {
    const user = userEvent.setup();
    const provisionSpy = vi.spyOn(api, 'provisionChannel').mockResolvedValue({
      ok: true,
      channel: { id: '960', name: 'ask-mod-alerts', kind: 'text', bot_can_view: true, bot_can_send: true },
      warnings: [],
    });

    renderWithMeta(
      <ChannelPicker
        id="ask-alert"
        label="Ask Mod Alerts"
        value=""
        onChange={vi.fn()}
        preset="ask_mod_alert"
        provisionContext={{ staff_role_ids: [] }}
      />
    );

    await user.click(screen.getByRole('combobox', { name: 'Ask Mod Alerts' }));
    await user.click(screen.getByRole('button', { name: /Let the bot set up #ask-mod-alerts/i }));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Create & Select Channel' }));

    await waitFor(() => {
      expect(provisionSpy).toHaveBeenCalledTimes(1);
    });
    expect(provisionSpy.mock.calls[0][0].staff_role_ids).toBeUndefined();
  });

  it('gates Community-mode fallback button on effectiveAllowedKinds for forum-only Q&A slots', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'provisionChannel').mockRejectedValueOnce(
      new api.ApiError('Forum channels require Discord Community Mode.', {
        status: 400,
        code: 'community_required',
        data: { code: 'community_required', fallback_kind: 'text' },
      })
    );

    renderWithMeta(
      <ChannelPicker
        id="qa-forum-only"
        label="Q&A Forum"
        value=""
        onChange={vi.fn()}
        kind="forum"
        preset="qa_forum"
      />,
      { hasCommunity: false }
    );

    await user.click(screen.getByRole('combobox', { name: 'Q&A Forum' }));
    const createButtons = screen.getAllByRole('button', { name: /Let the bot set up 💬community-qa/i });
    await user.click(createButtons[0]);

    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Create & Select Channel' }));

    expect(await within(dialog).findByText(/Discord Community Mode required/i)).toBeInTheDocument();
    expect(
      within(dialog).getByText(/This setting requires a Forum channel/i)
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole('button', { name: /Create as Standard Text Channel/i })
    ).not.toBeInTheDocument();
  });

  it('does not wipe user form edits while open when metadata refreshes or inline preset changes reference', async () => {
    const user = userEvent.setup();
    const { rerender } = renderWithMeta(
      <ChannelPicker
        id="mod-log-stable"
        label="Mod Log"
        value=""
        onChange={vi.fn()}
        preset={{ purpose: 'mod_log', name: 'mod-log' }}
      />
    );

    await user.click(screen.getByRole('combobox', { name: 'Mod Log' }));
    await user.click(screen.getByRole('button', { name: /Let the bot set up #mod-log/i }));

    const dialog = await screen.findByRole('dialog');
    const nameInput = within(dialog).getByLabelText('Channel Name');
    const topicInput = within(dialog).getByLabelText('Channel Topic (optional)');

    await user.clear(nameInput);
    await user.type(nameInput, 'custom-audit-feed');
    await user.clear(topicInput);
    await user.type(topicInput, 'My custom topic');

    // Simulate background metadata refresh (new categories array) + new inline preset object reference
    const refreshedMeta = makeMetaValue({
      channels: [...MOCK_CHANNELS],
    });
    rerender(
      <ToastProvider>
        <GuildMetadataContext.Provider value={refreshedMeta}>
          <ChannelPicker
            id="mod-log-stable"
            label="Mod Log"
            value=""
            onChange={vi.fn()}
            preset={{ purpose: 'mod_log', name: 'mod-log' }}
          />
        </GuildMetadataContext.Provider>
      </ToastProvider>
    );

    expect(within(dialog).getByLabelText('Channel Name')).toHaveValue('custom-audit-feed');
    expect(within(dialog).getByLabelText('Channel Topic (optional)')).toHaveValue('My custom topic');
  });
});

describe('Rehearsal Mode staged pickers, GuildProvider sandbox, and ServerPicker', () => {
  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    resetSandboxState();
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('stages a channel in Rehearsal Mode, shows calm ochre Staged badges, and allows staging with missing Manage Channels', async () => {
    const user = userEvent.setup();
    api.setActiveGuildId('999999999999999999');

    vi.spyOn(api, 'getGuildMetadata').mockResolvedValue({
      bot_connected: true,
      guild_id: '999999999999999999',
      guild_name: 'Existing Community',
      bot_permissions: { manage_channels: false, manage_roles: false },
      bot_top_role_position: 15,
      has_community: true,
      rehearsal_mode: true,
      rehearsal_started_at: '2026-12-08T00:00:00Z',
      staged_actions: [],
      channels: MOCK_CHANNELS,
      roles: MOCK_ROLES,
    });

    const stageSpy = vi.spyOn(api, 'stageRehearsalAction').mockResolvedValue({
      ok: true,
      staged_action: {
        id: 'stg-1',
        synthetic_id: 'staged:stg-1',
        action_type: 'create_channel',
        purpose: 'flag_alert',
        setting_key: 'flag_alert_channel_id',
        display_name: '#flag-alerts',
        kind: 'text',
        payload: { name: 'flag-alerts', kind: 'text', privacy_preset: 'staff_only' },
        preview_summary: 'Creates private staff text channel #flag-alerts.',
        status: 'staged',
      },
      channel: {
        id: 'staged:stg-1',
        staged_action_id: 'stg-1',
        is_staged: true,
        name: 'flag-alerts',
        kind: 'text',
        bot_can_view: true,
        bot_can_send: true,
      },
      warnings: [],
    });

    const provisionSpy = vi.spyOn(api, 'provisionChannel');

    function RehearsalHarness() {
      const [val, setVal] = useState('');
      return (
        <GuildMetadataProvider enabled guildId="999999999999999999" botOnline>
          <ChannelPicker
            id="rehearsal-flag-ch"
            label="Flag Alerts Channel"
            value={val}
            onChange={setVal}
            preset="flag_alert"
            bindToSetting
          />
          <div data-testid="staged-val">{val}</div>
        </GuildMetadataProvider>
      );
    }

    render(
      <ToastProvider>
        <RehearsalHarness />
      </ToastProvider>
    );

    await waitFor(() => {
      expect(api.getGuildMetadata).toHaveBeenCalledTimes(1);
    });

    const trigger = screen.getByRole('combobox', { name: 'Flag Alerts Channel' });
    await user.click(trigger);

    // Even with manage_channels: false, staging is allowed with a soft Go-Live note
    const stageBtn = screen.getByRole('button', {
      name: /\+ Stage #flag-alerts in Rehearsal Plan/i,
    });
    expect(stageBtn).not.toBeDisabled();
    expect(screen.getByText('Will need Manage Channels when you Go Live.')).toBeInTheDocument();

    await user.click(stageBtn);
    const dialog = await screen.findByRole('dialog', {
      name: 'Stage a channel in Rehearsal Plan',
    });
    expect(within(dialog).getByText(/Rehearsal Mode: nothing is created in Discord yet/i)).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/[—–]/);

    await user.click(within(dialog).getByRole('button', { name: 'Stage & Select Channel' }));

    await waitFor(() => {
      expect(stageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          action_type: 'create_channel',
          purpose: 'flag_alert',
          setting_key: 'flag_alert_channel_id',
        }),
        '999999999999999999'
      );
    });
    expect(provisionSpy).not.toHaveBeenCalled();

    await waitFor(() => {
      expect(screen.getByTestId('staged-val')).toHaveTextContent('staged:stg-1');
    });
    expect(trigger).toHaveTextContent('#flag-alerts');
    expect(trigger).toHaveTextContent('Staged');
    expect(screen.getByText('Staged for Go Live')).toBeInTheDocument();

    // Opening dropdown also shows calm ochre Staged badge on the staged option
    await user.click(trigger);
    const stagedOpt = screen.getByRole('option', { name: /#flag-alerts/i });
    expect(within(stagedOpt).getByText('Staged')).toBeInTheDocument();
  });

  it('supports staged RolePicker and CategoryPicker actions and respects forceLive override', async () => {
    const user = userEvent.setup();
    renderWithMeta(
      <>
        <RolePicker
          id="stg-role"
          label="Supporter Role"
          value="staged:role-1"
          onChange={vi.fn()}
          preset="supporter"
        />
        <CategoryPicker
          id="stg-cat"
          label="Help Category"
          value="staged:cat-1"
          onChange={vi.fn()}
        />
        <ChannelPicker
          id="force-live-ch"
          label="Live Override Channel"
          value=""
          onChange={vi.fn()}
          preset="mod_log"
          forceLive
        />
      </>,
      {
        rehearsalMode: true,
        botPermissions: { manage_channels: false, manage_roles: false },
        channels: [
          ...MOCK_CHANNELS,
          { id: 'staged:cat-1', name: 'Help Desk', kind: 'category', is_staged: true },
        ],
        roles: [
          ...MOCK_ROLES,
          { id: 'staged:role-1', name: 'Patron', color: 0xf1c40f, is_staged: true, bot_can_manage: true },
        ],
      }
    );

    expect(screen.getByRole('combobox', { name: 'Supporter Role' })).toHaveTextContent('Staged');
    expect(screen.getByRole('combobox', { name: 'Help Category' })).toHaveTextContent('Staged');

    await user.click(screen.getByRole('combobox', { name: 'Supporter Role' }));
    expect(
      screen.getByRole('button', { name: /\+ Stage @Supporter in Rehearsal Plan/i })
    ).not.toBeDisabled();
    expect(screen.getByText('Will need Manage Roles when you Go Live.')).toBeInTheDocument();
    await user.keyboard('{Escape}');

    await user.click(screen.getByRole('combobox', { name: 'Live Override Channel' }));
    expect(
      screen.getByRole('button', { name: /Let the bot set up #mod-log/i })
    ).toBeDisabled();
  });

  it('GuildProvider enters Sandbox without persisting SANDBOX_GUILD_ID to localStorage', async () => {
    const user = userEvent.setup();
    window.localStorage.setItem('wlm_last_guild_id', '111111111111111111');

    function Probe() {
      const { activeGuild, isSandboxActive, enterSandbox, exitSandbox } = useGuilds();
      return (
        <div>
          <div data-testid="active-name">{activeGuild?.name || 'none'}</div>
          <div data-testid="is-sandbox">{String(isSandboxActive)}</div>
          <button type="button" onClick={enterSandbox}>
            Enter
          </button>
          <button type="button" onClick={exitSandbox}>
            Exit
          </button>
        </div>
      );
    }

    render(
      <GuildProvider user={null} enabled={false}>
        <Probe />
      </GuildProvider>
    );

    await user.click(screen.getByRole('button', { name: 'Enter' }));
    expect(screen.getByTestId('active-name')).toHaveTextContent('Northwind Makers');
    expect(screen.getByTestId('is-sandbox')).toHaveTextContent('true');
    // Real server ID in localStorage must remain untouched!
    expect(window.localStorage.getItem('wlm_last_guild_id')).toBe('111111111111111111');

    await user.click(screen.getByRole('button', { name: 'Exit' }));
    expect(screen.getByTestId('is-sandbox')).toHaveTextContent('false');
  });

  it('ServerPicker renders the 2,500-Member Sandbox entry card and Rehearsal badge on connected servers', () => {
    render(
      <MemoryRouter>
        <PreferencesProvider>
          <ToastProvider>
            <GuildContext.Provider
              value={{
                connectedGuilds: [
                  {
                    guild_id: '222222222222222222',
                    name: 'Maple Workshop',
                    setup_completed: false,
                    rehearsal_mode: true,
                    capabilities: { is_admin: true, is_moderator: true, is_welcome_wagon: true },
                  },
                ],
                invitableGuilds: [],
                botClientId: null,
                allowlistEnabled: false,
                isBotOwner: false,
                loading: false,
                error: null,
                refreshGuilds: vi.fn(),
              }}
            >
              <ServerPicker />
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    expect(screen.getByRole('heading', { name: 'Practice in the 2,500-Member Sandbox' })).toBeInTheDocument();
    expect(screen.getByText(/Northwind Makers, a sample server in this browser. Changes stay in the sandbox/i)).toBeInTheDocument();
    const launchLink = screen.getByRole('link', { name: /Launch Sandbox/i });
    expect(launchLink).toHaveAttribute('href', `/g/${SANDBOX_GUILD_ID}/configuration`);
    expect(screen.getByText('Rehearsal')).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('RolePicker with showColorShadowWarning never crashes on staged:<id> roles sharing position 1', () => {
    const stagedRoleA = {
      id: 'staged:stg_alpha',
      name: 'Splatted One',
      color: 0xe74c3c,
      position: 1,
      managed: false,
      bot_can_manage: true,
      cosmetic_eligible: true,
      is_staged: true,
    };
    const stagedRoleB = {
      id: 'staged:stg_beta',
      name: 'Splatted Two',
      color: 0x2ecc71,
      position: 1,
      managed: false,
      bot_can_manage: true,
      cosmetic_eligible: true,
      is_staged: true,
    };
    const realPos1Role = {
      id: '555555555555555555',
      name: 'Real Cosmetic',
      color: 0x3498db,
      position: 1,
      managed: false,
      bot_can_manage: true,
      cosmetic_eligible: true,
      is_staged: false,
    };

    const { rerender } = renderWithMeta(
      <RolePicker
        id="staged-shadow-check"
        label="Tomato Splatted Role"
        value="staged:stg_alpha"
        onChange={vi.fn()}
        showColorShadowWarning
      />,
      {
        rehearsalMode: true,
        roles: [...MOCK_ROLES, stagedRoleA, stagedRoleB, realPos1Role],
      }
    );

    expect(screen.getByRole('combobox', { name: 'Tomato Splatted Role' })).toHaveTextContent(
      '@Splatted One'
    );

    // Selecting a real colored role at position 1 alongside staged roles at position 1 also must not crash
    rerender(
      <ToastProvider>
        <GuildMetadataContext.Provider
          value={makeMetaValue({
            rehearsalMode: true,
            roles: [...MOCK_ROLES, stagedRoleA, stagedRoleB, realPos1Role],
          })}
        >
          <RolePicker
            id="staged-shadow-check"
            label="Tomato Splatted Role"
            value="555555555555555555"
            onChange={vi.fn()}
            showColorShadowWarning
          />
        </GuildMetadataContext.Provider>
      </ToastProvider>
    );

    expect(screen.getByRole('combobox', { name: 'Tomato Splatted Role' })).toHaveTextContent(
      '@Real Cosmetic'
    );
  });

  it('InlineProvisionModal sends private_to_staff: true when staging a staff_only category', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'getGuildMetadata').mockResolvedValue({
      bot_connected: true,
      guild_id: '999999999999999999',
      guild_name: 'Existing Community',
      bot_permissions: { manage_channels: true, manage_roles: true },
      bot_top_role_position: 15,
      has_community: true,
      rehearsal_mode: true,
      staged_actions: [],
      channels: MOCK_CHANNELS,
      roles: MOCK_ROLES,
    });
    const stageSpy = vi.spyOn(api, 'stageRehearsalAction').mockResolvedValue({
      ok: true,
      staged_action: {
        id: 'stg-cat-priv',
        synthetic_id: 'staged:stg-cat-priv',
        action_type: 'create_category',
        purpose: 'custom',
        setting_key: null,
        display_name: 'Mod HQ',
        kind: 'category',
        payload: { name: 'Mod HQ', kind: 'category', privacy_preset: 'staff_only', private_to_staff: true },
        status: 'staged',
      },
      channel: {
        id: 'staged:stg-cat-priv',
        name: 'Mod HQ',
        kind: 'category',
        is_private: true,
        is_staged: true,
      },
      warnings: [],
    });

    render(
      <ToastProvider>
        <GuildMetadataProvider enabled guildId="999999999999999999" botOnline>
          <CategoryPicker id="cat-priv-test" label="Staff Category" value="" onChange={vi.fn()} />
        </GuildMetadataProvider>
      </ToastProvider>
    );

    await waitFor(() => expect(api.getGuildMetadata).toHaveBeenCalledTimes(1));
    await user.click(screen.getByRole('combobox', { name: 'Staff Category' }));
    await user.click(screen.getByRole('button', { name: /\+ Stage category in Rehearsal Plan/i }));

    const dialog = await screen.findByRole('dialog', { name: /Stage a category in Rehearsal Plan/i });
    const nameInput = within(dialog).getByLabelText(/Category Name/i);
    await user.clear(nameInput);
    await user.type(nameInput, 'Mod HQ');
    await user.selectOptions(within(dialog).getByLabelText(/Category Visibility/i), 'staff_only');
    await user.click(within(dialog).getByRole('button', { name: /Stage & Select Category/i }));

    await waitFor(() => {
      expect(stageSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          action_type: 'create_category',
          display_name: 'Mod HQ',
          payload: expect.objectContaining({
            name: 'Mod HQ',
            privacy_preset: 'staff_only',
            private_to_staff: true,
          }),
        }),
        '999999999999999999'
      );
    });
  });

  it('GuildMetadataProvider preserves multiple stagedBindings for multi-value role settings', async () => {
    vi.spyOn(api, 'getGuildMetadata').mockResolvedValue({
      bot_connected: true,
      guild_id: '999999999999999999',
      guild_name: 'Existing Community',
      bot_permissions: { manage_channels: true, manage_roles: true },
      bot_top_role_position: 15,
      has_community: true,
      rehearsal_mode: true,
      staged_actions: [
        {
          id: 'stg-mod-1',
          synthetic_id: 'staged:stg-mod-1',
          action_type: 'create_role',
          setting_key: 'flag_moderator_role_ids',
          display_name: 'Trust Mod',
          payload: { name: 'Trust Mod' },
          status: 'staged',
        },
        {
          id: 'stg-mod-2',
          synthetic_id: 'staged:stg-mod-2',
          action_type: 'create_role',
          setting_key: 'flag_moderator_role_ids',
          display_name: 'Safety Mod',
          payload: { name: 'Safety Mod' },
          status: 'staged',
        },
        {
          id: 'stg-res-1',
          synthetic_id: 'staged:stg-res-1',
          action_type: 'create_role',
          setting_key: 'restricted_role_ids',
          display_name: 'Cooldown',
          payload: { name: 'Cooldown' },
          status: 'staged',
        },
      ],
      channels: MOCK_CHANNELS,
      roles: MOCK_ROLES,
    });

    function BindingProbe() {
      const { stagedBindings, getStagedBindingIds } = useGuildMetadata();
      return (
        <div>
          <div data-testid="flag-mods">{JSON.stringify(stagedBindings.flag_moderator_role_ids)}</div>
          <div data-testid="restricted">{JSON.stringify(stagedBindings.restricted_role_ids)}</div>
          <div data-testid="helper-mods">
            {JSON.stringify(getStagedBindingIds('flag_moderator_role_ids'))}
          </div>
        </div>
      );
    }

    render(
      <GuildMetadataProvider enabled guildId="999999999999999999" botOnline>
        <BindingProbe />
      </GuildMetadataProvider>
    );

    await waitFor(() => {
      expect(screen.getByTestId('flag-mods')).toHaveTextContent(
        JSON.stringify(['staged:stg-mod-1', 'staged:stg-mod-2'])
      );
    });
    expect(screen.getByTestId('restricted')).toHaveTextContent(JSON.stringify(['staged:stg-res-1']));
    expect(screen.getByTestId('helper-mods')).toHaveTextContent(
      JSON.stringify(['staged:stg-mod-1', 'staged:stg-mod-2'])
    );
  });
});
