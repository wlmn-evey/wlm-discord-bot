import React from 'react';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import ChannelOverwriteModal from './ChannelOverwriteModal';
import { DISCORD_PERMS } from './permissionDefs';

const EVERYONE_ROLE = {
  id: '100',
  name: '@everyone',
  color: 0,
  position: 0,
  is_everyone: true,
  role_kind: 'everyone',
  permissions: (
    DISCORD_PERMS.VIEW_CHANNEL |
    DISCORD_PERMS.SEND_MESSAGES |
    DISCORD_PERMS.READ_MESSAGE_HISTORY |
    DISCORD_PERMS.ADD_REACTIONS
  ).toString(),
};

const MEMBER_ROLE = {
  id: '200',
  name: 'Member',
  color: 0x1f7a82,
  position: 2,
  is_everyone: false,
  role_kind: 'cosmetic',
  permissions: (
    DISCORD_PERMS.VIEW_CHANNEL |
    DISCORD_PERMS.SEND_MESSAGES |
    DISCORD_PERMS.READ_MESSAGE_HISTORY |
    DISCORD_PERMS.ADD_REACTIONS
  ).toString(),
};

const MUTED_ROLE = {
  id: '300',
  name: 'Quiet Timeout',
  color: 0xc8523b,
  position: 3,
  is_everyone: false,
  role_kind: 'cosmetic',
  permissions: '0',
};

const ADMIN_ROLE = {
  id: '400',
  name: 'Server Admin',
  color: 0x8a5a44,
  position: 9,
  is_everyone: false,
  role_kind: 'staff',
  permissions: DISCORD_PERMS.ADMINISTRATOR.toString(),
};

function makeTextChannel(overrides = {}) {
  return {
    id: '5001',
    name: 'general-chat',
    kind: 'text',
    parent_id: '5000',
    parent_name: 'Community',
    bot_can_manage: true,
    access: {
      '100': {
        level: 'read_write',
        can_view: true,
        can_send: true,
        can_read_history: true,
        can_react: true,
        has_explicit_overwrite: false,
        overwrite_allow: '0',
        overwrite_deny: '0',
        effective_permissions: EVERYONE_ROLE.permissions,
      },
      '200': {
        level: 'read_write',
        can_view: true,
        can_send: true,
        can_read_history: true,
        can_react: true,
        has_explicit_overwrite: true,
        overwrite_allow: '0',
        overwrite_deny: '0',
        effective_permissions: MEMBER_ROLE.permissions,
      },
      '300': {
        level: 'read_only',
        can_view: true,
        can_send: false,
        can_read_history: true,
        can_react: true,
        has_explicit_overwrite: true,
        overwrite_allow: '0',
        overwrite_deny: DISCORD_PERMS.SEND_MESSAGES.toString(),
        effective_permissions: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      },
      '400': {
        level: 'admin',
        can_view: true,
        can_send: true,
        can_read_history: true,
        can_react: true,
        has_explicit_overwrite: false,
        overwrite_allow: '0',
        overwrite_deny: '0',
        effective_permissions: DISCORD_PERMS.ADMINISTRATOR.toString(),
      },
    },
    ...overrides,
  };
}

function renderModal(props = {}) {
  const channel = props.channel || makeTextChannel();
  const role = props.role || MEMBER_ROLE;
  const roles = props.roles || [EVERYONE_ROLE, MEMBER_ROLE, MUTED_ROLE, ADMIN_ROLE];
  const access = props.access || channel.access[role.id];

  return render(
    <PreferencesProvider>
      <ChannelOverwriteModal
        open={true}
        channel={channel}
        role={role}
        roles={roles}
        access={access}
        canEdit={true}
        onClose={vi.fn()}
        onSave={vi.fn().mockResolvedValue({})}
        onReset={vi.fn().mockResolvedValue({})}
        {...props}
      />
    </PreferencesProvider>
  );
}

describe('ChannelOverwriteModal', () => {
  it('toggles 3-way Deny/Inherit/Allow controls, updates live preview, and submits bitfields via onSave', async () => {
    const user = userEvent.setup();
    const onSave = vi.fn().mockResolvedValue({});
    const onClose = vi.fn();

    renderModal({ onSave, onClose });

    const dialog = screen.getByRole('dialog', {
      name: /Permissions for Member in general-chat/i,
    });
    const saveBtn = within(dialog).getByRole('button', { name: /Save Overwrite/i });
    expect(saveBtn).toBeDisabled();
    expect(within(dialog).getByText('✓ Can Send Messages')).toBeInTheDocument();

    // Explicitly Deny Send Messages
    await user.click(within(dialog).getByRole('button', { name: 'Explicitly Deny Send Messages' }));
    expect(within(dialog).getByText('✕ Read-Only / No Send')).toBeInTheDocument();
    expect(within(dialog).getByText(/Previewing changes/i)).toBeInTheDocument();
    expect(saveBtn).toBeEnabled();

    // Switch back to Inherit -> clean again
    await user.click(
      within(dialog).getByRole('button', {
        name: 'Inherit from role / @everyone Send Messages',
      })
    );
    expect(saveBtn).toBeDisabled();

    // Explicitly Allow Attach Files and Deny Send Messages
    await user.click(within(dialog).getByRole('button', { name: 'Explicitly Allow Attach Files' }));
    await user.click(within(dialog).getByRole('button', { name: 'Explicitly Deny Send Messages' }));
    await user.click(saveBtn);

    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith(
        '5001',
        '200',
        DISCORD_PERMS.ATTACH_FILES.toString(),
        DISCORD_PERMS.SEND_MESSAGES.toString()
      );
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });

  it('keeps draft open when onSave fails so edits are not lost', async () => {
    const user = userEvent.setup();
    const onSave = vi.fn().mockRejectedValue(new Error('Discord rate limited'));
    const onClose = vi.fn();

    renderModal({ onSave, onClose });

    await user.click(screen.getByRole('button', { name: 'Explicitly Deny Send Messages' }));
    await user.click(screen.getByRole('button', { name: /Save Overwrite/i }));

    await waitFor(() => {
      expect(onSave).toHaveBeenCalledTimes(1);
    });
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByText('✕ Read-Only / No Send')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Save Overwrite/i })).toBeEnabled();
  });

  it('warns on live cross-role Allow-beats-Deny clashes and prerequisite blocks when VIEW_CHANNEL is denied', async () => {
    const user = userEvent.setup();
    renderModal();

    // Allowing Send Messages on @Member clashes with @Quiet Timeout's explicit Deny on Send Messages
    await user.click(screen.getByRole('button', { name: 'Explicitly Allow Send Messages' }));
    expect(screen.getByText(/Cascade Warnings for This Overwrite/i)).toBeInTheDocument();
    expect(
      screen.getByText(
        /Setting Allow for Send Messages will override @Quiet Timeout's explicit Deny in #general-chat/i
      )
    ).toBeInTheDocument();

    // Private channel guard: denying View Channel blocks Send Messages as a prerequisite
    await user.click(screen.getByRole('button', { name: 'Explicitly Deny View Channel' }));
    expect(screen.getByText('✕ Hidden (Cannot View)')).toBeInTheDocument();
    expect(screen.getAllByText(/Blocked \(View Channel\)/i).length).toBeGreaterThanOrEqual(1);
  });

  it('loads suggested fix changes into the draft and requires ConfirmDialog before resetting overwrites', async () => {
    const user = userEvent.setup();
    const onReset = vi.fn().mockResolvedValue({});
    const onClose = vi.fn();

    const suggestedFix = {
      label: 'Grant View Channel to restore access',
      detail: 'Adds View Channel so Send Messages takes effect.',
      allow: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      deny: '0',
    };

    renderModal({ suggestedFix, onReset, onClose });

    expect(screen.getByText(/Suggested Fix: Grant View Channel to restore access/i)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /Load Suggested Changes/i }));

    expect(screen.getByText(/Loaded in draft\. Click Save Overwrite\./i)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Save Overwrite/i })).toBeEnabled();

    // Reset Overwrite opens ConfirmDialog and calls onReset upon confirmation
    await user.click(screen.getByRole('button', { name: /Reset Overwrite to Inherit/i }));
    const confirmDialog = await screen.findByRole('dialog', {
      name: /Reset overwrite for @Member in #general-chat\?/i,
    });
    await user.click(within(confirmDialog).getByRole('button', { name: 'Reset to Inherit' }));

    await waitFor(() => {
      expect(onReset).toHaveBeenCalledWith('5001', '200');
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });

  it('shows active /lock warning banner and disables overwrite edits, Save, and Reset while locked', () => {
    renderModal({
      lockStatus: {
        channel_id: '5001',
        locked_by_name: 'ModAlex',
        reason: 'Brigade cooldown',
      },
    });

    const alert = screen.getByRole('alert');
    expect(within(alert).getByText('Channel Locked via /lock')).toBeInTheDocument();
    expect(within(alert).getByText(/by ModAlex \(Brigade cooldown\)/i)).toBeInTheDocument();

    expect(screen.getByRole('button', { name: 'Explicitly Deny Send Messages' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: /Save Overwrite/i })).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: /Reset Overwrite to Inherit/i })
    ).not.toBeInTheDocument();
  });

  it('renders Administrator Bypass read-only state and supports voice channel preview pills', () => {
    const { rerender } = renderModal({ role: ADMIN_ROLE });
    expect(screen.getByText('Administrator Bypass')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Explicitly Deny View Channel' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: /Save Overwrite/i })).not.toBeInTheDocument();

    const voiceChannel = makeTextChannel({
      id: '5009',
      name: 'lounge-vc',
      kind: 'voice',
      access: {
        '200': {
          level: 'read_write',
          can_view: true,
          can_connect: true,
          can_speak: true,
          has_explicit_overwrite: false,
          overwrite_allow: '0',
          overwrite_deny: '0',
          effective_permissions: (
            DISCORD_PERMS.VIEW_CHANNEL |
            DISCORD_PERMS.CONNECT |
            DISCORD_PERMS.SPEAK
          ).toString(),
        },
      },
    });

    const voiceMemberRole = {
      ...MEMBER_ROLE,
      permissions: (
        DISCORD_PERMS.VIEW_CHANNEL |
        DISCORD_PERMS.CONNECT |
        DISCORD_PERMS.SPEAK
      ).toString(),
    };

    rerender(
      <PreferencesProvider>
        <ChannelOverwriteModal
          open={true}
          channel={voiceChannel}
          role={voiceMemberRole}
          roles={[EVERYONE_ROLE, voiceMemberRole]}
          access={voiceChannel.access['200']}
          canEdit={true}
          onClose={vi.fn()}
          onSave={vi.fn()}
          onReset={vi.fn()}
        />
      </PreferencesProvider>
    );

    expect(screen.getByText('✓ Can Connect')).toBeInTheDocument();
    expect(screen.getByText('✓ Can Speak')).toBeInTheDocument();
  });
});
