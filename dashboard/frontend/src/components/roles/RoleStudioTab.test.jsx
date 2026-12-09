import React from 'react';
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../../api';
import { ApiError } from '../../api';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import { ToastProvider } from '../../context/ToastProvider';
import { DossierContext } from '../../context/DossierContext';
import { GuildMetadataContext } from '../../context/GuildMetadataContext';
import { PAGE_GUIDES } from '../../guides/pageGuides';
import RolesPermissions from '../../pages/RolesPermissions';
import RoleStudioTab from './RoleStudioTab';
import RoleEditorDrawer from './RoleEditorDrawer';
import RoleCloneModal from './RoleCloneModal';
import { DISCORD_PERMS } from './permissionDefs';

const SAMPLE_ROLES = [
  {
    id: '100000000000000010',
    name: 'WLMNOP Bot',
    color: 0x1f7a82,
    position: 10,
    managed: true,
    managed_source: 'bot',
    hoist: false,
    mentionable: false,
    is_everyone: false,
    is_bot_top_role: true,
    member_count: 1,
    permissions: (
      DISCORD_PERMS.VIEW_CHANNEL |
      DISCORD_PERMS.MANAGE_ROLES |
      DISCORD_PERMS.SEND_MESSAGES
    ).toString(),
    permission_tags: ['Manage Roles'],
    permission_count: 3,
    permission_groups: [
      { group: 'general', count: 2, total: 10 },
      { group: 'text', count: 1, total: 15 },
    ],
    dangerous_perms: ['MANAGE_ROLES'],
    channel_overwrite_count: 0,
    role_kind: 'bot',
    bot_badges: ['Bot Top Role'],
    bot_usages: [],
    can_reorder: false,
    reorder_blocked_reason: 'At or above the bot’s highest role',
    is_position_tied: false,
    viewable_channels_count: 2,
    writable_channels_count: 2,
    editable_by_bot: false,
    editable_by_actor: false,
    edit_blocked_reason: 'At or above the bot’s highest role.',
    deletable: false,
    delete_blocked_reason: 'Managed integration or booster roles are controlled by Discord.',
    cloneable: true,
    clone_blocked_reason: null,
  },
  {
    id: '100000000000000005',
    name: 'Community Mod',
    color: 0xc8523b,
    position: 5,
    managed: false,
    managed_source: null,
    hoist: true,
    mentionable: true,
    is_everyone: false,
    is_bot_top_role: false,
    member_count: 4,
    permissions: (
      DISCORD_PERMS.VIEW_CHANNEL |
      DISCORD_PERMS.SEND_MESSAGES |
      DISCORD_PERMS.BAN_MEMBERS
    ).toString(),
    permission_tags: ['Ban'],
    permission_count: 3,
    permission_groups: [
      { group: 'general', count: 1, total: 10 },
      { group: 'text', count: 1, total: 15 },
      { group: 'moderation', count: 1, total: 8 },
    ],
    dangerous_perms: ['BAN_MEMBERS'],
    channel_overwrite_count: 2,
    role_kind: 'staff',
    bot_badges: ['Flag Mod'],
    bot_usages: [{ key: 'flag_moderator_role', label: 'Flag Mod', module: 'Moderation & Flags' }],
    can_reorder: true,
    reorder_blocked_reason: null,
    is_position_tied: false,
    viewable_channels_count: 2,
    writable_channels_count: 2,
    editable_by_bot: true,
    editable_by_actor: true,
    edit_blocked_reason: null,
    deletable: true,
    delete_blocked_reason: null,
    cloneable: true,
    clone_blocked_reason: null,
  },
  {
    id: '100000000000000002',
    name: 'Spare Cosmetic',
    color: 0x2f7d57,
    position: 2,
    managed: false,
    managed_source: null,
    hoist: false,
    mentionable: false,
    is_everyone: false,
    is_bot_top_role: false,
    member_count: 0,
    permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
    permission_tags: [],
    permission_count: 1,
    permission_groups: [{ group: 'general', count: 1, total: 10 }],
    dangerous_perms: [],
    channel_overwrite_count: 1,
    role_kind: 'cosmetic',
    bot_badges: [],
    bot_usages: [],
    can_reorder: true,
    reorder_blocked_reason: null,
    is_position_tied: false,
    viewable_channels_count: 2,
    writable_channels_count: 1,
    editable_by_bot: true,
    editable_by_actor: true,
    edit_blocked_reason: null,
    deletable: true,
    delete_blocked_reason: null,
    cloneable: true,
    clone_blocked_reason: null,
  },
  {
    id: '100000000000000000',
    name: '@everyone',
    color: 0,
    position: 0,
    managed: false,
    managed_source: null,
    hoist: false,
    mentionable: false,
    is_everyone: true,
    is_bot_top_role: false,
    member_count: 25,
    permissions: (DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.SEND_MESSAGES).toString(),
    permission_tags: [],
    permission_count: 2,
    permission_groups: [
      { group: 'general', count: 1, total: 10 },
      { group: 'text', count: 1, total: 15 },
    ],
    dangerous_perms: [],
    channel_overwrite_count: 1,
    role_kind: 'everyone',
    bot_badges: [],
    bot_usages: [],
    can_reorder: false,
    reorder_blocked_reason: '@everyone always stays at the bottom',
    is_position_tied: false,
    viewable_channels_count: 2,
    writable_channels_count: 1,
    editable_by_bot: true,
    editable_by_actor: true,
    edit_blocked_reason: null,
    deletable: false,
    delete_blocked_reason: '@everyone cannot be deleted.',
    cloneable: false,
    clone_blocked_reason: '@everyone cannot be cloned.',
  },
];

const SAMPLE_CHANNELS = [
  {
    id: '5000',
    name: 'Community',
    kind: 'category',
    position: 0,
    parent_id: null,
    parent_name: null,
    nsfw: false,
    bot_can_manage: true,
    synced_with_parent: null,
    member_overwrite_count: 0,
    access: {},
  },
  {
    id: '5001',
    name: 'announcements',
    kind: 'text',
    position: 0,
    parent_id: '5000',
    parent_name: 'Community',
    nsfw: false,
    bot_can_manage: true,
    synced_with_parent: false,
    member_overwrite_count: 0,
    access: {
      '100000000000000000': {
        level: 'read_only',
        can_view: true,
        can_send: false,
        can_read_history: true,
        can_react: true,
        can_connect: false,
        can_speak: false,
        can_manage: false,
        has_explicit_overwrite: true,
        overwrite_allow: '0',
        overwrite_deny: DISCORD_PERMS.SEND_MESSAGES.toString(),
        effective_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      },
    },
  },
  {
    id: '5002',
    name: 'general-chat',
    kind: 'text',
    position: 1,
    parent_id: '5000',
    parent_name: 'Community',
    nsfw: false,
    bot_can_manage: true,
    synced_with_parent: true,
    member_overwrite_count: 0,
    access: {
      '100000000000000000': {
        level: 'read_write',
        can_view: true,
        can_send: true,
        can_read_history: true,
        can_react: true,
        can_connect: false,
        can_speak: false,
        can_manage: false,
        has_explicit_overwrite: false,
        overwrite_allow: '0',
        overwrite_deny: '0',
        effective_permissions: (DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.SEND_MESSAGES).toString(),
      },
    },
  },
];

function LocationProbe() {
  const location = useLocation();
  const navigate = useNavigate();
  return (
    <>
      <div data-testid="location-search">{location.search}</div>
      <button
        type="button"
        onClick={() => navigate('/roles-permissions?tab=matrix&channel=5001')}
      >
        Simulate Matrix Deep-Link
      </button>
    </>
  );
}

describe('RoleStudioTab, RoleEditorDrawer, RoleCloneModal, and RolesPermissions deep-links', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('filters roles, renders bot-usage badges, hierarchy ceiling divider, and matrix jump', async () => {
    const user = userEvent.setup();
    const onInspectRoleInMatrix = vi.fn();
    const onEditRole = vi.fn();

    render(
      <RoleStudioTab
        roles={SAMPLE_ROLES}
        botTopRoleId="100000000000000010"
        botTopPosition={10}
        botCanManageRoles={true}
        actorCanEdit={true}
        actorCanManageRoles={true}
        studioMode="inventory"
        onEditRole={onEditRole}
        onInspectRoleInMatrix={onInspectRoleInMatrix}
      />
    );

    // Bot hierarchy ceiling divider visible when unfiltered
    expect(screen.getByTestId('bot-hierarchy-ceiling-divider')).toBeInTheDocument();
    expect(screen.getByText('Flag Mod')).toHaveAttribute('title', 'Moderation & Flags: Flag Mod');

    // Filter to Bot-Used hides unlinked roles and hides ceiling divider
    await user.click(screen.getByRole('button', { name: /Bot-Used/i }));
    expect(screen.queryByTestId('bot-hierarchy-ceiling-divider')).not.toBeInTheDocument();
    expect(screen.getByText('Community Mod')).toBeInTheDocument();
    expect(screen.queryByText('Spare Cosmetic')).not.toBeInTheDocument();

    // Filter to Unused (0 members)
    await user.click(screen.getByRole('button', { name: /Unused \(0 members\)/i }));
    expect(screen.getByText('Spare Cosmetic')).toBeInTheDocument();
    expect(screen.queryByText('Community Mod')).not.toBeInTheDocument();

    // Clicking overwrites count jumps to Matrix focused on that role
    await user.click(screen.getByRole('button', { name: /1 overwrite/i }));
    expect(onInspectRoleInMatrix).toHaveBeenCalledWith('100000000000000002');
  });

  it('enforces delete exact-name confirmation for bot-linked roles and handles 409 bot-usage retry', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, opts) => {
      if (path === '/api/admin/step-up/request' && opts?.method === 'POST') {
        const parsed = JSON.parse(opts.body || '{}');
        return {
          confirmation_token: `step-up-${parsed.target_id}`,
          action_type: parsed.action_type,
          target_id: parsed.target_id,
          expires_at: new Date(Date.now() + 300_000).toISOString(),
          ttl_seconds: 300,
        };
      }
      throw new Error(`Unexpected apiFetch: ${path}`);
    });
    const onDeleteRole = vi
      .fn()
      .mockRejectedValueOnce(
        new ApiError('Role @Spare Cosmetic is linked to AutoMod (Spam Filter).', {
          status: 409,
          code: 'role_in_bot_use',
        })
      )
      .mockResolvedValueOnce({ ok: true, role_id: '100000000000000002', name: 'Spare Cosmetic' });

    render(
      <RoleStudioTab
        roles={SAMPLE_ROLES}
        botTopRoleId="100000000000000010"
        botTopPosition={10}
        botCanManageRoles={true}
        actorCanEdit={true}
        actorCanManageRoles={true}
        studioMode="inventory"
        onDeleteRole={onDeleteRole}
      />
    );

    // 1. Delete bot-linked Community Mod -> requires exact role name typing
    const modRow = screen.getByText('Community Mod').closest('tr');
    await user.click(within(modRow).getByRole('button', { name: /^Delete$/i }));

    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByText(/Linked to active bot configuration/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/Moderation & Flags/i)).toBeInTheDocument();

    const confirmBtn = within(dialog).getByRole('button', { name: /Delete Role/i });
    expect(confirmBtn).toBeDisabled();

    await user.type(within(dialog).getByLabelText(/Type Community Mod/i), 'Community Mod');
    await waitFor(() => expect(confirmBtn).toBeEnabled());

    await user.click(within(dialog).getByRole('button', { name: /^Cancel$/i }));

    // 2. Delete Spare Cosmetic (0 members, 0 usages) -> receives 409 role_in_bot_use -> forces name + acknowledge retry
    const spareRow = screen.getByText('Spare Cosmetic').closest('tr');
    await user.click(within(spareRow).getByRole('button', { name: /^Delete$/i }));

    const spareDialog = screen.getByRole('dialog');
    const spareDeleteBtn = within(spareDialog).getByRole('button', { name: /^Delete Role$/i });
    await waitFor(() => expect(spareDeleteBtn).toBeEnabled());
    await user.click(spareDeleteBtn);

    await waitFor(() => {
      expect(within(spareDialog).getByText(/Bot usage detected by server/i)).toBeInTheDocument();
    });
    expect(onDeleteRole).toHaveBeenNthCalledWith(1, SAMPLE_ROLES[2], {
      acknowledgeBotUsage: false,
      stepUpToken: 'step-up-100000000000000002',
    });

    const retryBtn = within(spareDialog).getByRole('button', {
      name: /Acknowledge & Delete Role/i,
    });
    expect(retryBtn).toBeDisabled();
    await user.type(within(spareDialog).getByLabelText(/Type Spare Cosmetic/i), 'Spare Cosmetic');
    await waitFor(() => expect(retryBtn).toBeEnabled());
    await user.click(retryBtn);

    await waitFor(() => {
      expect(onDeleteRole).toHaveBeenNthCalledWith(2, SAMPLE_ROLES[2], {
        acknowledgeBotUsage: true,
        stepUpToken: 'step-up-100000000000000002',
      });
    });
  });

  it('locks @everyone identity & Administrator, disables out-of-ceiling permissions, confirms Administrator, and guards dirty close', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, opts) => {
      if (path === '/api/admin/step-up/request' && opts?.method === 'POST') {
        const parsed = JSON.parse(opts.body || '{}');
        return {
          confirmation_token: `step-up-${parsed.target_id}`,
          action_type: parsed.action_type,
          target_id: parsed.target_id,
          expires_at: new Date(Date.now() + 300_000).toISOString(),
          ttl_seconds: 300,
        };
      }
      throw new Error(`Unexpected apiFetch: ${path}`);
    });
    const onSubmit = vi.fn().mockResolvedValue({});
    const onClose = vi.fn();

    // 1. @everyone lock & out-of-ceiling checkbox check
    const { rerender } = render(
      <RoleEditorDrawer
        open={true}
        mode="edit"
        role={SAMPLE_ROLES[3]}
        roles={SAMPLE_ROLES}
        grantablePermissions={(
          DISCORD_PERMS.VIEW_CHANNEL |
          DISCORD_PERMS.SEND_MESSAGES |
          DISCORD_PERMS.ADMINISTRATOR
        ).toString()}
        botTopPosition={10}
        onClose={onClose}
        onSubmit={onSubmit}
      />
    );

    expect(screen.getByText(/Identity settings are locked for @everyone/i)).toBeInTheDocument();
    expect(screen.queryByLabelText(/Role Name/i)).not.toBeInTheDocument();
    expect(screen.getByLabelText('Administrator')).toBeDisabled();
    expect(screen.getByLabelText('Manage Channels')).toBeDisabled();
    expect(screen.getByLabelText('View Channels')).toBeEnabled();

    // 2. Create mode: newly granting ADMINISTRATOR requires ConfirmDialog & dirty-state close guard works
    rerender(
      <RoleEditorDrawer
        open={true}
        mode="create"
        role={null}
        roles={SAMPLE_ROLES}
        grantablePermissions={(
          DISCORD_PERMS.VIEW_CHANNEL |
          DISCORD_PERMS.ADMINISTRATOR
        ).toString()}
        botTopPosition={10}
        actorUnrestricted={true}
        onClose={onClose}
        onSubmit={onSubmit}
      />
    );

    await user.type(screen.getByLabelText(/Role Name/i), 'Guild Steward');
    expect(screen.getByTestId('contrast-dark')).toBeInTheDocument();
    expect(screen.getByTestId('contrast-light')).toBeInTheDocument();

    // Closing while dirty triggers discard ConfirmDialog
    await user.click(screen.getByRole('button', { name: /Close role editor/i }));
    expect(screen.getByText(/Discard unsaved role changes\?/i)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /Keep Editing/i }));
    expect(onClose).not.toHaveBeenCalled();

    // Toggle Administrator and submit -> opens danger StepUpConfirmModal
    await user.click(screen.getByLabelText('Administrator'));
    await user.click(screen.getByRole('button', { name: /Create Role/i }));
    expect(screen.getByText(/Grant full Administrator access\?/i)).toBeInTheDocument();
    expect(onSubmit).not.toHaveBeenCalled();

    const grantBtn = screen.getByRole('button', { name: /Confirm & Grant Administrator/i });
    await waitFor(() => expect(grantBtn).toBeEnabled());
    await user.click(grantBtn);
    await waitFor(() => {
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({
          mode: 'create',
          stepUpToken: 'step-up-create:Guild Steward',
          payload: expect.objectContaining({
            name: 'Guild Steward',
            confirm_administrator: true,
          }),
        })
      );
    });
  });

  it('clones a role with overwrite-copy toggle and displays partial-failure report', async () => {
    const user = userEvent.setup();
    const onClone = vi.fn().mockResolvedValue({
      ok: true,
      role: { id: '999', name: 'Community Mod (Copy)' },
      overwrites_copied: 1,
      overwrites_skipped: 1,
      overwrite_failures: [
        {
          channel_id: '5099',
          channel_name: 'staff-vault',
          reason: 'Bot lacks View Channel, Manage Permissions, or an allowed permission in this channel.',
        },
      ],
      position_warning: null,
    });
    const onClose = vi.fn();

    render(
      <RoleCloneModal
        open={true}
        sourceRole={SAMPLE_ROLES[1]}
        roles={SAMPLE_ROLES}
        botTopPosition={10}
        actorUnrestricted={true}
        onClone={onClone}
        onClose={onClose}
      />
    );

    expect(screen.getByLabelText(/New Role Name/i)).toHaveValue('Community Mod (Copy)');
    const copyToggle = screen.getByLabelText(/Copy channel permission overwrites \(2\)/i);
    await user.click(copyToggle);
    await user.click(screen.getByRole('button', { name: /^Clone Role$/i }));

    await waitFor(() => {
      expect(onClone).toHaveBeenCalledWith(
        SAMPLE_ROLES[1].id,
        expect.objectContaining({
          name: 'Community Mod (Copy)',
          copy_overwrites: true,
        })
      );
    });

    // Partial failure report stays open listing #staff-vault
    expect(screen.getByText(/Skipped or Failed Channel Overwrites \(1\)/i)).toBeInTheDocument();
    expect(screen.getByText('#staff-vault')).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    await user.click(screen.getByRole('button', { name: /^Done$/i }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('honors ?tab=matrix&channel=<id> deep-link and cleans up stale ?channel= on tab switch', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockResolvedValue({
      bot_connected: true,
      guild_id: '100000000000000000',
      guild_name: 'Test Guild',
      bot_top_role_id: '100000000000000010',
      bot_top_position: 10,
      bot_is_admin: false,
      bot_can_manage_roles: true,
      bot_can_manage_channels: true,
      actor_can_edit: true,
      actor_top_position: 15,
      actor_can_manage_roles: true,
      actor_is_discord_admin: true,
      actor_is_guild_owner: true,
      actor_effective_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      bot_effective_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      grantable_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      role_limit_max: 250,
      splatted_role_id: null,
      recommended_splatted_position: null,
      has_tied_positions: false,
      bot_ceiling_compressed: false,
      available_manageable_slots: 9,
      manageable_role_count: 2,
      recommended_role_order: [],
      hidden_channel_count: 0,
      roles: SAMPLE_ROLES,
      channels: SAMPLE_CHANNELS,
      conflicts: [],
      role_combos: [],
    });

    render(
      <MemoryRouter initialEntries={['/roles-permissions?tab=matrix&channel=5001']}>
        <PreferencesProvider>
          <ToastProvider>
            <DossierContext.Provider value={{ openDossier: vi.fn() }}>
              <GuildMetadataContext.Provider value={{ refreshMetadata: vi.fn() }}>
                <Routes>
                  <Route
                    path="/roles-permissions"
                    element={
                      <>
                        <RolesPermissions
                          user={{ capabilities: { is_admin: true, is_moderator: true } }}
                        />
                        <LocationProbe />
                      </>
                    }
                  />
                </Routes>
              </GuildMetadataContext.Provider>
            </DossierContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    await waitFor(() => {
      expect(screen.getByRole('tab', { name: /Channel Access Matrix/i })).toHaveAttribute(
        'aria-selected',
        'true'
      );
    });

    // Focused directly on #announcements and hides unrelated #general-chat
    expect(screen.getByText(/Focused on channel/i)).toBeInTheDocument();
    expect(screen.getByText('announcements')).toBeInTheDocument();
    expect(screen.queryByText('general-chat')).not.toBeInTheDocument();

    // Switching back to Role Studio cleans up stale ?channel= and ?tab=
    await user.click(screen.getByRole('tab', { name: /Role Studio/i }));
    await waitFor(() => {
      expect(screen.getByTestId('location-search')).toHaveTextContent('');
    });

    // Verify pageGuides roles-permissions entry contains zero em/en dashes
    const guideText = JSON.stringify(PAGE_GUIDES['roles-permissions']);
    expect(guideText).not.toMatch(/[\u2014\u2013]/);
  });

  it('re-applies KPI telemetry filters on repeat clicks and clears ?tab & ?channel cleanly on dirty-reorder cancel', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockResolvedValue({
      bot_connected: true,
      guild_id: '100000000000000000',
      guild_name: 'Test Guild',
      bot_top_role_id: '100000000000000010',
      bot_top_position: 10,
      bot_is_admin: false,
      bot_can_manage_roles: true,
      bot_can_manage_channels: true,
      actor_can_edit: true,
      actor_top_position: 15,
      actor_can_manage_roles: true,
      actor_is_discord_admin: true,
      actor_is_guild_owner: true,
      actor_effective_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      bot_effective_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      grantable_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      role_limit_max: 250,
      splatted_role_id: null,
      recommended_splatted_position: null,
      has_tied_positions: false,
      bot_ceiling_compressed: false,
      available_manageable_slots: 9,
      manageable_role_count: 2,
      recommended_role_order: [],
      hidden_channel_count: 0,
      roles: SAMPLE_ROLES,
      channels: SAMPLE_CHANNELS,
      conflicts: [],
      role_combos: [],
    });

    render(
      <MemoryRouter initialEntries={['/roles-permissions']}>
        <PreferencesProvider>
          <ToastProvider>
            <DossierContext.Provider value={{ openDossier: vi.fn() }}>
              <GuildMetadataContext.Provider value={{ refreshMetadata: vi.fn() }}>
                <Routes>
                  <Route
                    path="/roles-permissions"
                    element={
                      <>
                        <RolesPermissions
                          user={{ capabilities: { is_admin: true, is_moderator: true } }}
                        />
                        <LocationProbe />
                      </>
                    }
                  />
                </Routes>
              </GuildMetadataContext.Provider>
            </DossierContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    await waitFor(() => {
      expect(screen.getByText('Community Mod')).toBeInTheDocument();
    });

    // 1. Repeat KPI filter click: Bot-Linked -> Custom chip -> Bot-Linked KPI tile again
    const overview = screen.getByLabelText('Roles and permissions overview');
    const botLinkedKpi = within(overview).getByRole('button', { name: /Bot-Linked/i });

    await user.click(botLinkedKpi);
    expect(screen.queryByText('Spare Cosmetic')).not.toBeInTheDocument();

    const filterGroup = screen.getByRole('group', { name: 'Role filters' });
    await user.click(within(filterGroup).getByRole('button', { name: /Custom/i }));
    expect(screen.getByText('Spare Cosmetic')).toBeInTheDocument();

    // Clicking Bot-Linked KPI tile a second time must re-apply the Bot-Used filter!
    await user.click(botLinkedKpi);
    expect(screen.queryByText('Spare Cosmetic')).not.toBeInTheDocument();
    expect(screen.getByText('Community Mod')).toBeInTheDocument();

    // 2. Dirty Reorder & Priority: cancel ?tab=matrix&channel=5001 clears BOTH params without re-opening dialog
    await user.click(screen.getByRole('button', { name: /Reorder & Priority/i }));
    const moveDownBtn = screen.getByRole('button', { name: /Move Community Mod down/i });
    await user.click(moveDownBtn);

    // Navigate to ?tab=matrix&channel=5001 while reorder has unsaved edits
    await user.click(screen.getByRole('button', { name: /Simulate Matrix Deep-Link/i }));
    expect(await screen.findByText(/Discard unsaved role priority edits\?/i)).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Stay Here/i }));
    await waitFor(() => {
      expect(screen.queryByText(/Discard unsaved role priority edits\?/i)).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('location-search')).toHaveTextContent('');
    expect(screen.getByRole('tab', { name: /Role Studio/i })).toHaveAttribute(
      'aria-selected',
      'true'
    );
  });

  it('submits minimal PATCH diffs in RoleEditorDrawer edit mode, validates hex, filters dangerous perms, and handles LIFO Escape on nested confirm', async () => {
    const user = userEvent.setup();
    const onSubmit = vi
      .fn()
      .mockRejectedValueOnce(new Error('Discord role rate limit'))
      .mockResolvedValueOnce({ role: { ...SAMPLE_ROLES[2], hoist: true } });
    const onClose = vi.fn();

    render(
      <RoleEditorDrawer
        open={true}
        mode="edit"
        role={SAMPLE_ROLES[2]}
        roles={SAMPLE_ROLES}
        grantablePermissions={(
          DISCORD_PERMS.VIEW_CHANNEL |
          DISCORD_PERMS.SEND_MESSAGES |
          DISCORD_PERMS.BAN_MEMBERS |
          DISCORD_PERMS.KICK_MEMBERS
        ).toString()}
        botTopPosition={10}
        actorUnrestricted={true}
        onClose={onClose}
        onSubmit={onSubmit}
      />
    );

    // Save disabled until dirty
    const saveBtn = screen.getByRole('button', { name: /Save Role Changes/i });
    expect(saveBtn).toBeDisabled();

    // Invalid hex color shows validation error without calling onSubmit
    const hexInput = screen.getByLabelText('Role Color');
    await user.clear(hexInput);
    await user.type(hexInput, 'not-a-hex');
    await user.click(saveBtn);
    expect(screen.getByRole('alert')).toHaveTextContent(/valid 6-digit hex color/i);
    expect(onSubmit).not.toHaveBeenCalled();

    // Pick a curated preset color and toggle Hoist + Mentionable
    await user.click(screen.getByRole('button', { name: /Color preset Lagoon/i }));
    await user.click(screen.getByRole('checkbox', { name: /Hoist in member list/i }));
    await user.click(screen.getByRole('checkbox', { name: /Allow anyone to @mention/i }));

    // Dangerous only filter narrows visible permissions to High-Privilege entries
    await user.click(screen.getByRole('button', { name: /Dangerous only/i }));
    expect(screen.getByLabelText('Ban Members')).toBeInTheDocument();
    expect(screen.queryByLabelText('View Channels')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /Dangerous only/i }));

    // LIFO Escape: opening discard confirm dialog and pressing Escape closes ONLY the confirm dialog
    await user.click(screen.getByRole('button', { name: /Close role editor/i }));
    expect(screen.getByText(/Discard unsaved role changes\?/i)).toBeInTheDocument();
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByText(/Discard unsaved role changes\?/i)).not.toBeInTheDocument();
    });
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole('heading', { name: '@Spare Cosmetic' })).toBeInTheDocument();

    // First submit rejects -> drawer remains open displaying API error
    await user.click(saveBtn);
    await waitFor(() => {
      expect(screen.getByRole('alert')).toHaveTextContent('Discord role rate limit');
    });
    expect(onClose).not.toHaveBeenCalled();

    // Second submit succeeds with minimal PATCH payload (omitting untouched name & permissions)
    await user.click(saveBtn);
    await waitFor(() => {
      expect(onSubmit).toHaveBeenLastCalledWith({
        mode: 'edit',
        role: SAMPLE_ROLES[2],
        payload: {
          color: 0x1f7a82,
          hoist: true,
          mentionable: true,
        },
      });
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });
});
