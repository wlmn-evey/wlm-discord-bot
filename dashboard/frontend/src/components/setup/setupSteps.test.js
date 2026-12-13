import { describe, expect, it } from 'vitest';
import { DEFAULT_BOT_NAME, resolveServerLabels } from '../../utils/format';
import {
  buildAutoFillPatch,
  extractSuggestion,
  normalizeModules,
  normalizePreflight,
} from './discoveryUtils';
import { PRONOUN_PRESETS, SETUP_STEPS, evaluateStepReadiness } from './setupSteps';

function makeBaseForm(overrides = {}) {
  return {
    onboarding_mode: 'existing_server',
    organization_name: '',
    approval_enabled: false,
    approval_waiting_room_channel_id: '',
    approval_unapproved_role_id: '',
    approval_member_role_id: '',
    approval_existing_member_policy: 'new_joins_only',
    approval_grandfathered_before: null,
    welcome_wagon_enabled: false,
    welcome_wagon_role_id: '',
    welcome_new_in_town_role_id: '',
    flag_moderator_role_ids: [],
    restricted_role_ids: [],
    flag_notify_user_ids: [],
    welcome_graduation_threshold: '50',
    welcome_wagon_report_channel_id: '',
    welcome_celebration_channel_id: '',
    pronoun_regex: PRONOUN_PRESETS[0].regex,
    pronoun_format_hint: PRONOUN_PRESETS[0].hint,
    mod_log_channel_id: '',
    flag_alert_channel_id: '',
    level_up_channel_id: '',
    level_up_announcements: false,
    level_up_overflow_only: false,
    tomato_enabled: false,
    sam_enabled: false,
    sam_excluded_channel_ids: [],
    sam_excluded_category_ids: [],
    sam_report_channel_id: '',
    sam_digest_cadence: 'off',
    tomato_splatted_role_id: 'auto',
    tomato_chat_drops_enabled: false,
    busy_mode: 'balanced',
    busy_exempt_channel_ids: [],
    busy_exempt_category_ids: [],
    ...overrides,
  };
}

function makeGuildMeta(overrides = {}) {
  const channels = overrides.channels || [
    {
      id: '101',
      name: 'waiting-room',
      kind: 'text',
      bot_can_view: true,
      bot_can_send: true,
      bot_can_embed_links: true,
    },
    {
      id: '102',
      name: 'mod-log',
      kind: 'text',
      bot_can_view: true,
      bot_can_send: true,
      bot_can_embed_links: true,
    },
  ];
  const roles = overrides.roles || [
    { id: '201', name: 'Waiting Room', position: 2, bot_can_manage: true, managed: false },
    { id: '202', name: 'Member', position: 3, bot_can_manage: true, managed: false },
    { id: '203', name: 'High Role', position: 15, bot_can_manage: false, managed: false },
    { id: '204', name: 'Greeters', position: 5, bot_can_manage: true, managed: false },
    { id: '205', name: 'Fresh Faces', position: 4, bot_can_manage: true, managed: false },
  ];
  const chMap = new Map(channels.map((c) => [String(c.id), c]));
  const roleMap = new Map(roles.map((r) => [String(r.id), r]));
  return {
    guildId: '999000111222333444',
    guildName: 'Oakridge Makers',
    botConnected: true,
    botTopPosition: 10,
    botTopRoleId: '900',
    botCeilingCompressed: false,
    botPermissions: {
      manage_roles: true,
      manage_channels: true,
      manage_nicknames: true,
      create_private_threads: true,
      manage_threads: true,
      moderate_members: true,
      embed_links: true,
      view_audit_log: true,
    },
    memberCount: 2500,
    channels,
    roles,
    getChannel: (id) => (id ? chMap.get(String(id)) || null : null),
    getRole: (id) => (id ? roleMap.get(String(id)) || null : null),
    channelPermissionStatus: (id, reqs = ['view', 'send']) => {
      if (!id) return 'unassigned';
      const ch = chMap.get(String(id));
      if (!ch) return 'missing';
      if (reqs.includes('view') && ch.bot_can_view === false) return 'missing_view';
      if (reqs.includes('send') && ch.bot_can_send === false) return 'missing_send';
      if (reqs.includes('embed_links') && ch.bot_can_embed_links === false) {
        return 'missing_embed_links';
      }
      return 'ok';
    },
    ...overrides,
  };
}

describe('setupSteps honest readiness & DESIGN.md copy discipline', () => {
  it('contains zero em dashes in PRONOUN_PRESETS hints and SETUP_STEPS copy', () => {
    for (const preset of PRONOUN_PRESETS) {
      expect(preset.label).not.toContain('—');
      expect(preset.hint).not.toContain('—');
      expect(preset.example).not.toContain('—');
    }
    for (const step of SETUP_STEPS) {
      expect(step.title).not.toContain('—');
      expect(step.subtitle).not.toContain('—');
      expect(step.whatItDoes).not.toContain('—');
      expect(step.safetyNote).not.toContain('—');
    }
  });

  it('reports 0/7 ready steps on a fresh unconfigured server instead of false readiness', () => {
    const form = makeBaseForm();
    const meta = makeGuildMeta();
    const activeGuild = { guild_id: meta.guildId, setup_completed: false };
    const statuses = SETUP_STEPS.map((s) =>
      evaluateStepReadiness(s.id, form, {}, meta, null, activeGuild)
    );
    const readyCount = statuses.filter((r) => r.status === 'ready').length;
    expect(readyCount).toBe(0);
  });

  it('flags role collisions, roles above bot ceiling, and un-grandfathered enforce_all on large servers', () => {
    const meta = makeGuildMeta();

    // Role collision
    const collisionForm = makeBaseForm({
      approval_enabled: true,
      approval_waiting_room_channel_id: '101',
      approval_unapproved_role_id: '202',
      approval_member_role_id: '202',
    });
    expect(evaluateStepReadiness('onboarding', collisionForm, {}, meta)).toEqual({
      status: 'attention',
      label: 'Role collision',
    });

    // Role above bot ceiling
    const aboveBotForm = makeBaseForm({
      approval_enabled: true,
      approval_waiting_room_channel_id: '101',
      approval_unapproved_role_id: '201',
      approval_member_role_id: '203',
    });
    expect(evaluateStepReadiness('onboarding', aboveBotForm, {}, meta)).toEqual({
      status: 'attention',
      label: 'Role sits above bot',
    });

    // enforce_all on a 2,500-member server without grandfathering
    const unsafeEnforceForm = makeBaseForm({
      approval_enabled: true,
      approval_waiting_room_channel_id: '101',
      approval_unapproved_role_id: '201',
      approval_member_role_id: '202',
      approval_existing_member_policy: 'enforce_all',
      approval_grandfathered_before: null,
    });
    expect(evaluateStepReadiness('onboarding', unsafeEnforceForm, {}, meta)).toEqual({
      status: 'attention',
      label: 'Review existing members',
    });

    // Safe new_joins_only -> ready
    const safeForm = makeBaseForm({
      approval_enabled: true,
      approval_waiting_room_channel_id: '101',
      approval_unapproved_role_id: '201',
      approval_member_role_id: '202',
      approval_existing_member_policy: 'new_joins_only',
    });
    expect(evaluateStepReadiness('onboarding', safeForm, {}, meta)).toEqual({
      status: 'ready',
      label: 'Ready',
    });
  });

  it('validates welcome team role collisions, SAM opt-in, and module readiness', () => {
    const meta = makeGuildMeta();
    expect(
      evaluateStepReadiness(
        'welcome',
        makeBaseForm({
          welcome_wagon_enabled: true,
          welcome_wagon_role_id: '204',
          welcome_new_in_town_role_id: '204',
        }),
        {},
        meta
      )
    ).toEqual({ status: 'attention', label: 'Role collision' });

    expect(
      evaluateStepReadiness('sam', makeBaseForm({ sam_enabled: false }), {}, meta).status
    ).toBe('optional');

    expect(
      evaluateStepReadiness(
        'sam',
        makeBaseForm({ sam_enabled: true, sam_digest_cadence: 'daily', sam_report_channel_id: '' }),
        {},
        meta
      )
    ).toEqual({ status: 'attention', label: 'Digest channel needed' });

    expect(
      evaluateStepReadiness(
        'modules',
        makeBaseForm(),
        {},
        meta,
        {
          modules: [
            { id: 'ask_mod', enabled: true, status: 'needs_setup', missing_fields: ['host channel'] },
            { id: 'qa', enabled: true, status: 'configured' },
          ],
        }
      )
    ).toEqual({ status: 'attention', label: '1 need setup' });
  });
});

describe('discoveryUtils & dynamic resolveServerLabels', () => {
  it('normalizes multiple suggestion payload shapes and fills only empty draft fields safely', () => {
    const discovery = {
      suggestions: {
        mod_log_channel_id: {
          candidates: [
            { id: '102', name: 'mod-log', confidence: 'high', reason: 'Private staff log channel' },
          ],
        },
        approval_waiting_room_channel_id: {
          id: '101',
          name: 'waiting-room',
          confidence: 'high',
          reason: 'Matched waiting-room slug',
        },
        approval_member_role_id: [
          {
            id: '203',
            name: 'High Role',
            confidence: 'high',
            reason: 'Held by 82% of members',
            manageable_by_bot: false,
          },
        ],
        approval_unapproved_role_id: {
          id: '203', // Intentional collision with member role to test guard
          name: 'High Role',
          confidence: 'medium',
        },
        level_up_channel_id: {
          id: '199',
          name: 'random-low',
          confidence: 'low',
        },
      },
    };

    expect(extractSuggestion(discovery.suggestions, 'mod_log_channel_id')?.id).toBe('102');

    // mod_log_channel_id already explicitly set to '777' -> must NOT be overwritten
    const form = makeBaseForm({ mod_log_channel_id: '777' });
    const meta = makeGuildMeta();
    const { patch, appliedFields, skippedWarnings } = buildAutoFillPatch(form, discovery, meta);

    expect(patch.mod_log_channel_id).toBeUndefined();
    expect(patch.approval_waiting_room_channel_id).toBe('101');
    expect(patch.level_up_channel_id).toBeUndefined(); // low confidence ignored
    // Collision guard ensures unapproved and member roles never receive the same ID
    expect(
      patch.approval_unapproved_role_id &&
        patch.approval_member_role_id &&
        patch.approval_unapproved_role_id === patch.approval_member_role_id
    ).toBeFalsy();
    expect(patch.approval_unapproved_role_id).toBeUndefined();
    expect(patch.approval_member_role_id).toBeUndefined();
    expect(appliedFields.map((field) => field.key)).toEqual(['approval_waiting_room_channel_id']);
    expect(skippedWarnings.length).toBeGreaterThanOrEqual(1);
  });

  it('merges preflight permissions and detects bot hierarchy ceiling issues', () => {
    const meta = makeGuildMeta({
      botTopPosition: 4,
      botPermissions: {
        manage_roles: true,
        manage_channels: true,
        manage_nicknames: true,
        create_private_threads: false,
        manage_threads: false,
        moderate_members: true,
        embed_links: true,
        view_audit_log: true,
      },
    });
    const preflight = normalizePreflight(
      {
        preflight: {
          human_members: 2487,
          roles_above_bot_count: 3,
          roles_above_bot_sample: ['Admin', 'Moderator', 'Member'],
          reinvite_url: 'https://discord.com/oauth2/authorize?client_id=123&permissions=1633094593750',
        },
      },
      meta
    );

    expect(preflight.recommendedMode).toBe('existing_server');
    expect(preflight.missingPermissions.map((p) => p.key)).toEqual([
      'create_private_threads',
      'manage_threads',
    ]);
    expect(preflight.rolesAboveBotCount).toBe(3);
    expect(preflight.rolesAboveBotSample).toContain('Member');
  });

  it('surfaces all 18 backend missing_permissions labels without duplicating Timeout / Moderate Members', () => {
    const meta = makeGuildMeta();
    const preflight = normalizePreflight(
      {
        preflight: {
          permissions: {
            manage_roles: true,
            manage_channels: true,
            manage_nicknames: true,
            create_private_threads: true,
            manage_threads: true,
            moderate_members: false,
            embed_links: true,
            view_audit_log: true,
          },
          missing_permissions: [
            'Timeout / Moderate Members',
            'Manage Messages',
            'Kick Members',
            'Attach Files',
          ],
        },
      },
      meta
    );

    expect(preflight.extraMissingPermissions.map((p) => p.label)).toEqual([
      'Manage Messages',
      'Kick Members',
      'Attach Files',
    ]);
    expect(preflight.missingPermissions.map((p) => p.key)).toEqual([
      'moderate_members',
      'manage_messages',
      'kick_members',
      'attach_files',
    ]);
  });

  it('reads backend SuggestionCandidate.manageable and SuggestionSlot.current_id', () => {
    const discovery = {
      suggestions: {
        approval_member_role_id: {
          entity_type: 'role',
          multi: false,
          current_id: '202',
          status: 'configured',
          candidates: [
            {
              id: '203',
              name: 'High Role',
              confidence: 'high',
              score: 90,
              reason: 'Held by many members',
              manageable: false,
            },
          ],
        },
      },
    };

    const sug = extractSuggestion(discovery.suggestions, 'approval_member_role_id');
    expect(sug.manageable).toBe(false);
    expect(sug.alreadyBoundId).toBe('202');

    // Also verifies buildAutoFillPatch flags unmanageable BE candidate when guildMeta is null
    const { patch, skippedWarnings } = buildAutoFillPatch(makeBaseForm(), discovery, null);
    expect(patch.approval_member_role_id).toBeUndefined();
    expect(skippedWarnings.some((w) => w.includes('cannot be assigned by the bot'))).toBe(true);
  });

  it('normalizes backend OnboardingModuleReadinessDto payloads (issues, ready, xp/birthdays routes, filters core steps)', () => {
    const guildId = '999000111222333444';
    const mods = normalizeModules(
      {
        modules: [
          // Core wizard steps should be filtered out of Step 6 Optional Modules Hub
          { key: 'approval', label: 'Member Approval', enabled: true, configured: false, ready: false, issues: ['Waiting room channel not selected'] },
          { key: 'welcome_wagon', label: 'Welcome Wagon', enabled: false, configured: false, ready: false, issues: [] },
          { key: 'moderation', label: 'Moderation', enabled: true, configured: false, ready: false, issues: ['Moderation log channel not selected'] },
          { key: 'sam', label: 'SAM Channel Health', enabled: false, configured: false, ready: false, issues: [] },
          { key: 'tomato', label: 'Tomato Game', enabled: false, configured: true, ready: false, issues: [] },
          // Optional modules in backend shape
          { key: 'ask_mod', label: 'Ask a Mod', enabled: true, configured: true, ready: false, issues: ['Bot is missing Create Private Threads permission'] },
          { key: 'qa', label: 'Community Q&A', enabled: true, configured: false, ready: false, issues: ['Default Q&A Forum channel not selected'] },
          { key: 'suggestions', label: 'Suggestion Box', enabled: false, configured: true, ready: false, issues: [] },
          { key: 'xp', label: 'XP & Leveling', enabled: true, configured: true, ready: true, issues: [] },
          { key: 'birthdays', label: 'Birthdays & Announcements', enabled: true, configured: false, ready: false, issues: ['Birthday announcement channel not selected'] },
        ],
      },
      guildId
    );

    expect(mods.map((m) => m.id)).toEqual(['ask_mod', 'qa', 'suggestions', 'xp', 'birthdays']);
    const byId = Object.fromEntries(mods.map((m) => [m.id, m]));

    expect(byId.ask_mod.status).toBe('needs_setup');
    expect(byId.ask_mod.missingSummary).toContain('Create Private Threads');
    expect(byId.qa.status).toBe('needs_setup');
    expect(byId.suggestions.status).toBe('off');
    expect(byId.xp.status).toBe('configured');
    expect(byId.xp.href).toBe(`/g/${guildId}/community?tab=xp-settings`);
    expect(byId.xp.description).toBeTruthy();
    expect(byId.birthdays.status).toBe('needs_setup');
    expect(byId.birthdays.href).toBe(`/g/${guildId}/announcements`);
    expect(byId.birthdays.description).toBeTruthy();

    // Ensure zero module cards fall back to bare /g/{guildId}
    for (const m of mods) {
      expect(m.href).not.toBe(`/g/${guildId}`);
    }
  });

  it('hides donations module when share_givebutter_supporters is false', () => {
    const mods = normalizeModules(
      {
        modules: [
          { id: 'ask_mod', enabled: false, status: 'off' },
          { id: 'donations', enabled: false, status: 'off' },
        ],
      },
      '999000111222333444',
      { share_givebutter_supporters: false }
    );
    expect(mods.map((m) => m.id)).toEqual(['ask_mod']);
  });

  it('resolves dynamic server role/channel/organization labels with neutral fallbacks', () => {
    const meta = makeGuildMeta();
    const custom = resolveServerLabels({
      guildMeta: meta,
      config: {
        organization_name: 'Oakridge Makers Collective',
        welcome_new_in_town_role_id: '205',
        welcome_wagon_role_id: '204',
        mod_log_channel_id: '102',
      },
    });
    expect(custom.organizationName).toBe('Oakridge Makers Collective');
    expect(custom.newcomerRole).toBe('Fresh Faces');
    expect(custom.welcomeTeamRole).toBe('Greeters');
    expect(custom.modLogChannel).toBe('#mod-log');

    const fallback = resolveServerLabels({});
    expect(DEFAULT_BOT_NAME).toBe('Community Bot');
    expect(fallback.newcomerRole).toBe('Newcomer Role');
    expect(fallback.welcomeTeamRole).toBe('Welcome Team');
    expect(fallback.modLogChannel).toBe('the moderation log');
    expect(fallback.organizationName).not.toMatch(/WLM/i);
  });

  it('provides plain-English structured explainers for all 7 setup steps without em/en dashes', () => {
    expect(SETUP_STEPS).toHaveLength(7);
    for (const step of SETUP_STEPS) {
      expect(step.requirementLabel).toBeTruthy();
      expect(step.whatItDoes).toBeTruthy();
      expect(Array.isArray(step.howItWorks)).toBe(true);
      expect(step.howItWorks.length).toBeGreaterThanOrEqual(2);
      expect(step.existingServerTip).toBeTruthy();
      expect(step.newServerTip).toBeTruthy();
      expect(step.whatItDoesNotTouch).toBeTruthy();

      const allCopy = [
        step.title,
        step.subtitle,
        step.requirementLabel,
        step.whatItDoes,
        ...step.howItWorks,
        step.existingServerTip,
        step.newServerTip,
        step.whatItDoesNotTouch,
      ].join(' ');
      expect(allCopy).not.toMatch(/[—–]/);
    }
  });
});
