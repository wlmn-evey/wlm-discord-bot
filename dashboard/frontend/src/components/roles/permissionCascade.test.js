import { describe, expect, it } from 'vitest';
import {
  CONNECT_PREREQ_KEYS,
  SEND_MESSAGES_PREREQ_KEYS,
  TIMEOUT_RETAINED_MASK,
  TIMEOUT_STRIPPED_MASK,
  evaluateChannelCascade,
  evaluateDesiredOutcome,
} from './permissionCascade';
import { DISCORD_PERMS, parseBitfield } from './permissionDefs';
import {
  buildChannelPositionUpdates,
  moveChannelInTree,
  reorderCategoryInTree,
  reorderChannelWithinContainer,
} from '../channels/channelConstants';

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

describe('permissionCascade [STUDIO-07 & STUDIO-10] exact Rust <-> JS parity', () => {
  it('enforces Discord exact timeout allowlist (VIEW_CHANNEL | READ_MESSAGE_HISTORY only)', () => {
    expect(TIMEOUT_RETAINED_MASK).toBe(
      DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.READ_MESSAGE_HISTORY
    );
    expect(TIMEOUT_STRIPPED_MASK & TIMEOUT_RETAINED_MASK).toBe(0n);
    expect(TIMEOUT_STRIPPED_MASK & DISCORD_PERMS.MANAGE_MESSAGES).toBe(
      DISCORD_PERMS.MANAGE_MESSAGES
    );
    expect(TIMEOUT_STRIPPED_MASK & DISCORD_PERMS.SEND_POLLS).toBe(DISCORD_PERMS.SEND_POLLS);
    expect(TIMEOUT_STRIPPED_MASK & DISCORD_PERMS.MUTE_MEMBERS).toBe(DISCORD_PERMS.MUTE_MEMBERS);

    const richPerms =
      DISCORD_PERMS.VIEW_CHANNEL |
      DISCORD_PERMS.READ_MESSAGE_HISTORY |
      DISCORD_PERMS.MANAGE_MESSAGES |
      DISCORD_PERMS.MUTE_MEMBERS |
      DISCORD_PERMS.SEND_POLLS |
      DISCORD_PERMS.CREATE_PRIVATE_THREADS |
      DISCORD_PERMS.USE_APPLICATION_COMMANDS;

    const roles = makeRoles({ everyonePerms: richPerms });
    const channel = makeChannel({ name: 'general', kind: 'text', access: {} });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [MEMBER_ROLE_ID],
      isTimedOut: true,
      botTopPosition: 50,
    });

    expect(cascade.timeoutApplied).toBe(true);
    expect(cascade.summary.level).toBe('timed_out');
    expect(cascade.summary.canView).toBe(true);
    expect(cascade.summary.canReadHistory).toBe(true);
    expect(cascade.summary.canSend).toBe(false);
    expect(cascade.stages.prerequisites.effectiveBits).toBe(TIMEOUT_RETAINED_MASK);
  });

  it('marks timeoutApplied even when only non-modal permissions like SEND_POLLS are stripped', () => {
    const roles = makeRoles({
      everyonePerms:
        DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.READ_MESSAGE_HISTORY | DISCORD_PERMS.SEND_POLLS,
    });
    const channel = makeChannel({ name: 'polls', kind: 'text', access: {} });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [MEMBER_ROLE_ID],
      isTimedOut: true,
      botTopPosition: 50,
    });

    expect(cascade.timeoutApplied).toBe(true);
    expect(cascade.summary.level).toBe('timed_out');
    expect(cascade.stages.prerequisites.effectiveBits).toBe(TIMEOUT_RETAINED_MASK);
  });

  it('strips all SEND_MESSAGES dependent bits when SEND_MESSAGES is off', () => {
    let everyonePerms = DISCORD_PERMS.VIEW_CHANNEL;
    for (const key of SEND_MESSAGES_PREREQ_KEYS) {
      everyonePerms |= DISCORD_PERMS[key];
    }
    const roles = makeRoles({ everyonePerms });
    const textChannel = makeChannel({ name: 'readonly', kind: 'text', access: {} });
    const voiceChannel = makeChannel({ name: 'voice-chat', kind: 'voice', access: {} });

    for (const channel of [textChannel, voiceChannel]) {
      const cascade = evaluateChannelCascade({
        channel,
        roles,
        selectedRoleIds: [],
        botTopPosition: 50,
      });
      for (const key of SEND_MESSAGES_PREREQ_KEYS) {
        expect(cascade.stages.prerequisites.effectiveBits & DISCORD_PERMS[key]).toBe(0n);
      }
    }
  });

  it('strips all CONNECT dependent voice bits when CONNECT is off in voice/stage channels', () => {
    let everyonePerms = DISCORD_PERMS.VIEW_CHANNEL;
    for (const key of CONNECT_PREREQ_KEYS) {
      everyonePerms |= DISCORD_PERMS[key];
    }
    const roles = makeRoles({ everyonePerms });

    for (const kind of ['voice', 'stage']) {
      const channel = makeChannel({ name: `room-${kind}`, kind, access: {} });
      const cascade = evaluateChannelCascade({
        channel,
        roles,
        selectedRoleIds: [],
        botTopPosition: 50,
      });
      expect(cascade.summary.canConnect).toBe(false);
      expect(cascade.summary.canSpeak).toBe(false);
      expect(cascade.summary.canRequestToSpeak).toBe(false);
      for (const key of CONNECT_PREREQ_KEYS) {
        expect(cascade.stages.prerequisites.effectiveBits & DISCORD_PERMS[key]).toBe(0n);
      }
    }
  });

  it('treats Stage channels with CONNECT + REQUEST_TO_SPEAK as read_write (matching Rust)', () => {
    const roles = makeRoles({
      everyonePerms:
        DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.CONNECT | DISCORD_PERMS.REQUEST_TO_SPEAK,
    });
    const stageChannel = makeChannel({ name: 'town-hall', kind: 'stage', access: {} });

    const withRequest = evaluateChannelCascade({
      channel: stageChannel,
      roles,
      selectedRoleIds: [],
      botTopPosition: 50,
    });
    expect(withRequest.summary.canConnect).toBe(true);
    expect(withRequest.summary.canSpeak).toBe(false);
    expect(withRequest.summary.canRequestToSpeak).toBe(true);
    expect(withRequest.summary.level).toBe('read_write');

    const listenOnlyRoles = makeRoles({
      everyonePerms: DISCORD_PERMS.VIEW_CHANNEL | DISCORD_PERMS.CONNECT,
    });
    const listenOnly = evaluateChannelCascade({
      channel: stageChannel,
      roles: listenOnlyRoles,
      selectedRoleIds: [],
      botTopPosition: 50,
    });
    expect(listenOnly.summary.level).toBe('read_only');
  });

  it('fails closed on unmanageableRoles when botTopPosition is null', () => {
    const roles = makeRoles();
    const channel = makeChannel({ name: 'general', kind: 'text', access: {} });

    const cascade = evaluateChannelCascade({
      channel,
      roles,
      selectedRoleIds: [MEMBER_ROLE_ID, VIP_ROLE_ID],
      botTopPosition: null,
    });

    expect(cascade.hierarchyCascade.unmanageableRoles.map((r) => r.id)).toEqual([
      VIP_ROLE_ID,
      MEMBER_ROLE_ID,
    ]);
  });

  it('rejects negative and malformed inputs in parseBitfield', () => {
    expect(parseBitfield('3072')).toBe(3072n);
    expect(parseBitfield(1024)).toBe(1024n);
    expect(parseBitfield(2048n)).toBe(2048n);
    expect(parseBitfield('-1')).toBe(0n);
    expect(parseBitfield('-1024')).toBe(0n);
    expect(parseBitfield(-5n)).toBe(0n);
    expect(parseBitfield(-10)).toBe(0n);
    expect(parseBitfield('0x10')).toBe(0n);
    expect(parseBitfield('12.5')).toBe(0n);
    expect(parseBitfield('not-a-number')).toBe(0n);
    expect(parseBitfield('')).toBe(0n);
    expect(parseBitfield(null)).toBe(0n);
    expect(parseBitfield(undefined)).toBe(0n);
  });
});

describe('channelConstants [STUDIO-09] unmanageable & unchanged sibling filtering', () => {
  it('omits unmanageable and unchanged siblings while preserving fixed slots', () => {
    const originalTree = {
      uncategorized: [],
      categories: [
        {
          category: {
            id: 'cat-1',
            name: 'General',
            kind: 'category',
            position: 0,
            actor_can_manage: true,
            bot_can_manage: true,
          },
          channels: [
            {
              id: 'ch-locked',
              name: 'admin-only',
              kind: 'text',
              position: 0,
              parent_id: 'cat-1',
              actor_can_manage: false,
              bot_can_manage: true,
            },
            {
              id: 'ch-a',
              name: 'chat-a',
              kind: 'text',
              position: 1,
              parent_id: 'cat-1',
              actor_can_manage: true,
              bot_can_manage: true,
            },
            {
              id: 'ch-b',
              name: 'chat-b',
              kind: 'text',
              position: 2,
              parent_id: 'cat-1',
              actor_can_manage: true,
              bot_can_manage: true,
            },
            {
              id: 'ch-c',
              name: 'chat-c',
              kind: 'text',
              position: 3,
              parent_id: 'cat-1',
              actor_can_manage: true,
              bot_can_manage: true,
            },
          ],
        },
      ],
    };

    // Unmanageable channel refuses reorder / move
    expect(reorderChannelWithinContainer(originalTree, 'ch-locked', 1)).toBe(originalTree);
    expect(moveChannelInTree(originalTree, 'ch-locked', null)).toBe(originalTree);

    // Swap ch-b and ch-c while ch-locked stays at fixed slot 0 and ch-a stays unchanged at slot 1
    const draftTree = reorderChannelWithinContainer(originalTree, 'ch-c', -1);
    const diff = buildChannelPositionUpdates(originalTree, draftTree);

    expect(diff.hasChanges).toBe(true);
    expect(diff.updates).toEqual([
      { id: 'ch-c', position: 2 },
      { id: 'ch-b', position: 3 },
    ]);
    // Neither unmanageable ch-locked nor unchanged ch-a is emitted
    expect(diff.updates.some((u) => u.id === 'ch-locked')).toBe(false);
    expect(diff.updates.some((u) => u.id === 'ch-a')).toBe(false);
  });

  it('refuses to reorder unmanageable categories', () => {
    const tree = {
      uncategorized: [],
      categories: [
        {
          category: { id: 'cat-1', name: 'Locked', kind: 'category', position: 0, bot_can_manage: false },
          channels: [],
        },
        {
          category: { id: 'cat-2', name: 'Open', kind: 'category', position: 1, bot_can_manage: true },
          channels: [],
        },
      ],
    };
    expect(reorderCategoryInTree(tree, 'cat-1', 1)).toBe(tree);
  });
});
