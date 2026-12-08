import { describe, expect, it } from 'vitest';
import { evaluateChannelCascade, evaluateDesiredOutcome } from './permissionCascade';
import { DISCORD_PERMS } from './permissionDefs';

const GUILD_ID = '100000000000000001';
const MEMBER_ROLE_ID = '200000000000000001';
const VIP_ROLE_ID = '200000000000000002';
const ADMIN_ROLE_ID = '200000000000000003';

function makeRoles({ everyonePerms = DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.SEND_MESSAGES } = {}) {
  return [
    {
      id: GUILD_ID,
      name: '@everyone',
      is_everyone: true,
      position: 0,
      color: 0,
      hoist: false,
      permissions: everyonePerms.toString(),
    },
    {
      id: MEMBER_ROLE_ID,
      name: 'Member',
      is_everyone: false,
      position: 5,
      color: 0x3b82f6,
      hoist: false,
      permissions: '0',
    },
    {
      id: VIP_ROLE_ID,
      name: 'VIP',
      is_everyone: false,
      position: 10,
      color: 0x10b981,
      hoist: true,
      permissions: '0',
    },
    {
      id: ADMIN_ROLE_ID,
      name: 'Admin',
      is_everyone: false,
      position: 20,
      color: 0xef4444,
      hoist: true,
      permissions: DISCORD_PERMS.ADMINISTRATOR.toString(),
    },
  ];
}

function makeChannel({ id = '300000000000000001', name = 'staff-lounge', kind = 'text', access = {} } = {}) {
  return {
    id,
    name,
    kind,
    access,
  };
}

function collectOpenOverwriteFixes(issuesOrOutcome) {
  const fixes = Array.isArray(issuesOrOutcome)
    ? issuesOrOutcome.flatMap((issue) => issue.fixes || [])
    : issuesOrOutcome?.fixes || [];
  return fixes.filter((fix) => fix.action_kind === 'open_overwrite');
}

describe('permissionCascade [STUDIO-08] private channel & member overwrite safety', () => {
  it('never falls back to @everyone when a direct per-member overwrite is blocked by missing VIEW_CHANNEL on a private channel', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'secret-staff',
      access: {
        [GUILD_ID]: {
          overwrite_allow: '0',
          overwrite_deny: DISCORD_PERMS.VIEW_CHANNEL.toString(),
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [MEMBER_ROLE_ID],
      memberOverwrite: {
        allow: DISCORD_PERMS.SEND_MESSAGES.toString(),
        deny: '0',
      },
    });

    expect(cascade.isPrivateChannel).toBe(true);
    expect(cascade.summary.canView).toBe(false);
    expect(cascade.summary.canSend).toBe(false);

    const prereqIssues = cascade.mixIssues.filter((i) => i.id.startsWith('mix:prereq:'));
    expect(prereqIssues.length).toBeGreaterThan(0);

    // Must NEVER emit a 1-click open_overwrite targeting @everyone
    const openFixes = collectOpenOverwriteFixes(prereqIssues);
    expect(openFixes.filter((f) => f.role_id === GUILD_ID)).toHaveLength(0);

    const sendIssue = prereqIssues.find((i) => i.permKey === 'SEND_MESSAGES');
    expect(sendIssue).toBeDefined();
    expect(sendIssue.id).toBe('mix:prereq:SEND_MESSAGES:member');
    expect(sendIssue.privateChannelWarning).toBe(true);
    expect(sendIssue.summary).toMatch(/direct per-member overwrite/i);
    expect(sendIssue.fixes).toHaveLength(1);
    expect(sendIssue.fixes[0].action_kind).toBe('discord_manual');
    expect(sendIssue.fixes[0].label).toMatch(/direct per-member overwrite/i);
  });

  it('never falls back to @everyone for non-VIEW_CHANNEL prerequisites sourced from a direct member overwrite', () => {
    const roles = makeRoles({
      everyonePerms: DISCORD_PERMS.VIEW_CHANNEL,
    });
    const channel = makeChannel({
      name: 'announcements',
      access: {
        [GUILD_ID]: {
          overwrite_allow: '0',
          overwrite_deny: DISCORD_PERMS.SEND_MESSAGES.toString(),
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [],
      memberOverwrite: {
        allow: DISCORD_PERMS.ATTACH_FILES.toString(),
        deny: '0',
      },
    });

    expect(cascade.isPrivateChannel).toBe(false);
    const attachIssue = cascade.mixIssues.find((i) => i.permKey === 'ATTACH_FILES');
    expect(attachIssue).toBeDefined();
    expect(attachIssue.id).toBe('mix:prereq:ATTACH_FILES:member');
    expect(attachIssue.fixes).toHaveLength(1);
    expect(attachIssue.fixes[0].action_kind).toBe('discord_manual');
    expect(collectOpenOverwriteFixes(cascade.mixIssues)).toHaveLength(0);
  });

  it('activates private-channel guard when @everyone itself allows SEND_MESSAGES but denies VIEW_CHANNEL', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'private-archive',
      access: {
        [GUILD_ID]: {
          overwrite_allow: DISCORD_PERMS.SEND_MESSAGES.toString(),
          overwrite_deny: DISCORD_PERMS.VIEW_CHANNEL.toString(),
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [],
    });

    expect(cascade.isPrivateChannel).toBe(true);
    const sendIssue = cascade.mixIssues.find((i) => i.permKey === 'SEND_MESSAGES');
    expect(sendIssue).toBeDefined();
    expect(sendIssue.id).toBe('mix:prereq:SEND_MESSAGES:everyone_private_guard');
    expect(sendIssue.privateChannelWarning).toBe(true);
    expect(sendIssue.summary).toMatch(/private channel/i);
    expect(sendIssue.summary).toMatch(/expose/i);
    expect(sendIssue.fixes).toHaveLength(1);
    expect(sendIssue.fixes[0].action_kind).toBe('discord_manual');
    expect(sendIssue.fixes[0].private_channel_guard).toBe(true);
    expect(collectOpenOverwriteFixes(cascade.mixIssues)).toHaveLength(0);
  });

  it('activates private-channel guard even when @everyone lacks base VIEW_CHANNEL without an explicit deny', () => {
    const roles = makeRoles({
      everyonePerms: 0n,
    });
    const channel = makeChannel({
      name: 'default-hidden-room',
      access: {
        [GUILD_ID]: {
          overwrite_allow: DISCORD_PERMS.SEND_MESSAGES.toString(),
          overwrite_deny: '0',
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [],
    });

    expect(cascade.isPrivateChannel).toBe(true);
    const sendIssue = cascade.mixIssues.find((i) => i.permKey === 'SEND_MESSAGES');
    expect(sendIssue).toBeDefined();
    expect(sendIssue.privateChannelWarning).toBe(true);
    expect(sendIssue.fixes[0].action_kind).toBe('discord_manual');
    expect(collectOpenOverwriteFixes(cascade.mixIssues)).toHaveLength(0);
  });

  it('still offers a targeted 1-click fix for a specific non-@everyone role on a private channel', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'vip-lounge',
      access: {
        [GUILD_ID]: {
          overwrite_allow: '0',
          overwrite_deny: DISCORD_PERMS.VIEW_CHANNEL.toString(),
        },
        [VIP_ROLE_ID]: {
          overwrite_allow: DISCORD_PERMS.SEND_MESSAGES.toString(),
          overwrite_deny: '0',
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [VIP_ROLE_ID],
    });

    expect(cascade.isPrivateChannel).toBe(true);
    const sendIssue = cascade.mixIssues.find((i) => i.permKey === 'SEND_MESSAGES');
    expect(sendIssue).toBeDefined();
    expect(sendIssue.fixes).toHaveLength(1);
    expect(sendIssue.fixes[0].action_kind).toBe('open_overwrite');
    expect(sendIssue.fixes[0].role_id).toBe(VIP_ROLE_ID);
    expect(
      BigInt(sendIssue.fixes[0].suggested_allow) & DISCORD_PERMS.VIEW_CHANNEL
    ).toBe(DISCORD_PERMS.VIEW_CHANNEL);
  });

  it('still offers @everyone prerequisite fix for non-VIEW_CHANNEL prerequisites on a public channel', () => {
    const roles = makeRoles({
      everyonePerms: DISCORD_PERMS.VIEW_CHANNEL,
    });
    const channel = makeChannel({
      name: 'public-media',
      access: {
        [GUILD_ID]: {
          overwrite_allow: DISCORD_PERMS.ATTACH_FILES.toString(),
          overwrite_deny: DISCORD_PERMS.SEND_MESSAGES.toString(),
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [],
    });

    expect(cascade.isPrivateChannel).toBe(false);
    const attachIssue = cascade.mixIssues.find((i) => i.permKey === 'ATTACH_FILES');
    expect(attachIssue).toBeDefined();
    expect(attachIssue.fixes[0].action_kind).toBe('open_overwrite');
    expect(attachIssue.fixes[0].role_id).toBe(GUILD_ID);
    expect(
      BigInt(attachIssue.fixes[0].suggested_allow) & DISCORD_PERMS.SEND_MESSAGES
    ).toBe(DISCORD_PERMS.SEND_MESSAGES);
  });

  it('never suggests 1-click @everyone Allow VIEW_CHANNEL in evaluateDesiredOutcome for private channels', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'mod-only',
      access: {
        [GUILD_ID]: {
          overwrite_allow: '0',
          overwrite_deny: DISCORD_PERMS.VIEW_CHANNEL.toString(),
        },
      },
    });

    // No specific roles selected -> fallback targetRole would have been @everyone!
    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [],
    });

    for (const goal of ['read_only', 'read_write']) {
      const outcome = evaluateDesiredOutcome(cascade, goal);
      expect(outcome.matches).toBe(false);
      expect(collectOpenOverwriteFixes(outcome)).toHaveLength(0);
      expect(outcome.fixes).toHaveLength(1);
      expect(outcome.fixes[0].action_kind).toBe('discord_manual');
      expect(outcome.fixes[0].private_channel_guard).toBe(true);
      expect(outcome.fixes[0].detail).toMatch(/private channel/i);
    }

    // With a specific role selected, evaluateDesiredOutcome still suggests granting VIEW_CHANNEL on that role (not @everyone)
    const vipCascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [VIP_ROLE_ID],
    });
    const vipOutcome = evaluateDesiredOutcome(vipCascade, 'read_only');
    expect(vipOutcome.matches).toBe(false);
    const vipOpenFixes = collectOpenOverwriteFixes(vipOutcome);
    expect(vipOpenFixes).toHaveLength(1);
    expect(vipOpenFixes[0].role_id).toBe(VIP_ROLE_ID);
  });

  it('handles direct member VIEW_CHANNEL deny in evaluateDesiredOutcome read_only cleanly', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'general',
      access: {},
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [MEMBER_ROLE_ID],
      memberOverwrite: {
        allow: '0',
        deny: DISCORD_PERMS.VIEW_CHANNEL.toString(),
      },
    });

    const outcome = evaluateDesiredOutcome(cascade, 'read_only');
    expect(outcome.matches).toBe(false);
    expect(collectOpenOverwriteFixes(outcome)).toHaveLength(0);
    expect(outcome.fixes).toHaveLength(1);
    expect(outcome.fixes[0].action_kind).toBe('discord_manual');
    expect(outcome.fixes[0].label).toMatch(/direct per-member Deny/i);
  });
});

describe('permissionCascade core Discord evaluation semantics', () => {
  it('resolves peer-role Allow overriding peer-role Deny regardless of hierarchy position', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'general',
      access: {
        [VIP_ROLE_ID]: {
          overwrite_allow: '0',
          overwrite_deny: DISCORD_PERMS.SEND_MESSAGES.toString(),
        },
        [MEMBER_ROLE_ID]: {
          overwrite_allow: DISCORD_PERMS.SEND_MESSAGES.toString(),
          overwrite_deny: '0',
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [VIP_ROLE_ID, MEMBER_ROLE_ID],
    });

    expect(cascade.summary.canSend).toBe(true);
    expect(cascade.stages.roleAllows.overriddenCount).toBe(1);
    expect(cascade.mixIssues.some((i) => i.id.startsWith('mix:clash:SEND_MESSAGES:'))).toBe(true);
  });

  it('applies administrator bypass over channel denies and timeouts', () => {
    const roles = makeRoles();
    const channel = makeChannel({
      name: 'locked',
      access: {
        [GUILD_ID]: {
          overwrite_allow: '0',
          overwrite_deny: (DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.SEND_MESSAGES).toString(),
        },
      },
    });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [ADMIN_ROLE_ID],
      isTimedOut: true,
    });

    expect(cascade.adminBypass).toBe(true);
    expect(cascade.summary.level).toBe('admin');
    expect(cascade.summary.canView).toBe(true);
    expect(cascade.summary.canSend).toBe(true);
    expect(cascade.timeoutApplied).toBe(false);
  });
});
