import React from 'react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { GuildContext } from '../context/GuildContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import Configuration from './Configuration';
import ServerPicker from './ServerPicker';

const GUILD_ID = '555111222333444555';

const UNCONFIGURED_GUILD = {
  guild_id: GUILD_ID,
  name: 'Oakridge Makers',
  is_primary: false,
  setup_completed: false,
  share_givebutter_supporters: true,
  capabilities: {
    is_admin: true,
    is_moderator: true,
    is_welcome_wagon: true,
  },
};

const BASE_CONFIG = {
  guild_id: GUILD_ID,
  onboarding_mode: 'existing_server',
  organization_name: null,
  approval_enabled: false,
  approval_waiting_room_channel_id: null,
  approval_unapproved_role_id: null,
  approval_member_role_id: null,
  approval_existing_member_policy: 'new_joins_only',
  approval_grandfathered_before: null,
  welcome_wagon_enabled: false,
  welcome_wagon_role_id: null,
  welcome_new_in_town_role_id: null,
  flag_moderator_role_ids: [],
  restricted_role_ids: [],
  flag_notify_user_ids: [],
  welcome_graduation_threshold: 50,
  welcome_wagon_report_channel_id: null,
  welcome_celebration_channel_id: null,
  pronoun_regex: '(?i)\\([a-zA-Z]+/[a-zA-Z]+\\)',
  pronoun_format_hint: 'Name (pronoun/pronoun)',
  mod_log_channel_id: '102',
  flag_alert_channel_id: null,
  level_up_channel_id: null,
  level_up_announcements: false,
  level_up_overflow_only: false,
  tomato_enabled: false,
  sam_enabled: false,
  sam_excluded_channel_ids: [],
  sam_excluded_category_ids: [],
  sam_report_channel_id: null,
  sam_digest_cadence: 'off',
  tomato_splatted_role_id: null,
  tomato_splatted_role_disabled: false,
  tomato_chat_drops_enabled: false,
  busy_mode: 'balanced',
  busy_exempt_channel_ids: [],
  busy_exempt_category_ids: [],
  bot_nickname: null,
  bot_display_name: 'Community Bot',
  bot_global_name: 'Community Bot',
  bot_can_change_nickname: true,
  updated_at: null,
};

const SAMPLE_DISCOVERY = {
  guild_id: GUILD_ID,
  guild_name: 'Oakridge Makers',
  setup_completed: false,
  onboarding_mode: 'existing_server',
  preflight: {
    guild_size_class: 'established',
    total_members: 2510,
    human_members: 2487,
    cached_members: 2487,
    staff_members: 18,
    has_community: true,
    has_news_feature: true,
    bot_top_role_position: 5,
    bot_top_role_id: '900',
    bot_ceiling_compressed: false,
    roles_above_bot_count: 2,
    roles_above_bot_sample: ['Moderator', 'Founder'],
    permissions: {
      manage_roles: true,
      manage_channels: true,
      manage_nicknames: true,
      create_private_threads: false,
      manage_threads: false,
      moderate_members: true,
      embed_links: true,
      view_audit_log: true,
    },
    missing_permissions: [
      { key: 'create_private_threads', label: 'Create Private Threads', severity: 'warning' },
      { key: 'manage_threads', label: 'Manage Threads', severity: 'warning' },
    ],
    reinvite_url: 'https://discord.com/oauth2/authorize?client_id=999&permissions=1633094593750',
  },
  suggestions: {
    approval_waiting_room_channel_id: {
      candidates: [
        { id: '101', name: 'lobby-verify', confidence: 'high', reason: 'Matched verify channel' },
      ],
    },
    approval_unapproved_role_id: {
      candidates: [
        { id: '201', name: 'New Arrival', confidence: 'high', reason: 'Matched waiting role', manageable_by_bot: true },
      ],
    },
    approval_member_role_id: {
      candidates: [
        { id: '202', name: 'Verified Maker', confidence: 'high', reason: 'Held by 2,110 members', manageable_by_bot: true },
      ],
    },
    mod_log_channel_id: {
      candidates: [
        { id: '103', name: 'audit-archive', confidence: 'high', reason: 'Private staff channel' },
      ],
    },
  },
  member_impact: {
    candidate_member_role_id: '202',
    candidate_member_role_name: 'Verified Maker',
    holding_member_role: 2110,
    missing_member_role_non_staff: 359,
    matching_pronoun_regex: 645,
    missing_pronoun_regex: 1842,
    approval_grandfathered_before: null,
    approval_existing_member_policy: 'new_joins_only',
  },
  modules: [
    {
      id: 'ask_mod',
      name: 'Ask a Mod',
      description: 'Private help threads.',
      enabled: true,
      status: 'needs_setup',
      missing_fields: ['Private Thread Host Channel'],
    },
    {
      id: 'qa',
      name: 'Community Q&A',
      description: 'Forum-backed Q&A.',
      enabled: true,
      status: 'configured',
    },
    {
      id: 'suggestions',
      name: 'Suggestion Box',
      description: 'Idea voting board.',
      enabled: false,
      status: 'off',
    },
  ],
};

function makeJsonResponse(body, { status = 200 } = {}) {
  const textBody = typeof body === 'string' ? body : JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: status === 200 ? 'OK' : 'Error',
    headers: new Headers({ 'content-type': 'application/json' }),
    json: async () => (typeof body === 'string' ? JSON.parse(body) : body),
    text: async () => textBody,
  };
}

function makeGuildMetaValue(overrides = {}) {
  const channels = [
    { id: '101', name: 'lobby-verify', kind: 'text', parent_name: 'Welcome', bot_can_view: true, bot_can_send: true, bot_can_embed_links: true },
    { id: '102', name: 'existing-mod-log', kind: 'text', parent_name: 'Staff', bot_can_view: true, bot_can_send: true, bot_can_embed_links: true },
    { id: '103', name: 'audit-archive', kind: 'text', parent_name: 'Staff', bot_can_view: true, bot_can_send: true, bot_can_embed_links: true },
  ];
  const roles = [
    { id: '201', name: 'New Arrival', position: 2, color: 0xd97706, managed: false, bot_can_manage: true },
    { id: '202', name: 'Verified Maker', position: 3, color: 0x2ecc71, managed: false, bot_can_manage: true, member_count: 2110 },
    { id: '203', name: 'Moderator', position: 8, color: 0xe74c3c, managed: false, bot_can_manage: false, member_count: 12 },
  ];
  const chMap = new Map(channels.map((c) => [c.id, c]));
  const roleMap = new Map(roles.map((r) => [r.id, r]));

  return {
    guildId: GUILD_ID,
    guildName: 'Oakridge Makers',
    botConnected: true,
    botDisplayName: 'Community Bot',
    botGlobalName: 'Community Bot',
    botCanChangeNickname: true,
    botTopPosition: 5,
    botTopRoleId: '900',
    botCeilingCompressed: false,
    botPermissions: SAMPLE_DISCOVERY.preflight.permissions,
    hasCommunity: true,
    hasNewsFeature: true,
    memberCount: 2487,
    channels,
    textChannels: channels,
    standardTextChannels: channels,
    forumChannels: [],
    voiceChannels: [],
    categories: [],
    roles,
    getChannel: (id) => (id ? chMap.get(String(id)) || null : null),
    getRole: (id) => (id ? roleMap.get(String(id)) || null : null),
    getMappedLabel: (type, id, fallback = '') => {
      if (!id) return fallback;
      if (type === 'role') return roleMap.get(String(id)) ? `@${roleMap.get(String(id)).name}` : fallback;
      return chMap.get(String(id)) ? `#${chMap.get(String(id)).name}` : fallback;
    },
    channelPermissionStatus: (id) => (id && chMap.has(String(id)) ? 'ok' : 'unassigned'),
    refreshMetadata: vi.fn().mockResolvedValue(null),
    applyBotNicknameUpdate: vi.fn(),
    upsertChannel: vi.fn(),
    upsertRole: vi.fn(),
    ...overrides,
  };
}

function renderConfiguration({
  guild = UNCONFIGURED_GUILD,
  metaOverrides = {},
  guildCtxOverrides = {},
  onSkipSetup = vi.fn(),
} = {}) {
  const refreshGuilds = vi.fn().mockResolvedValue({});
  const guildMeta = makeGuildMetaValue(metaOverrides);
  const guildCtx = {
    connectedGuilds: [guild],
    invitableGuilds: [],
    primaryGuildId: null,
    botClientId: '999',
    allowlistEnabled: false,
    isBotOwner: false,
    selectedGuildId: guild.guild_id,
    activeGuild: guild,
    loading: false,
    loadedOnce: true,
    guildsLoaded: true,
    error: null,
    selectGuild: vi.fn(),
    resolveDefaultGuildId: () => guild.guild_id,
    refreshGuilds,
    ...guildCtxOverrides,
  };

  const utils = render(
    <MemoryRouter initialEntries={[`/g/${guild.guild_id}/configuration`]}>
      <PreferencesProvider>
        <ToastProvider>
          <GuildContext.Provider value={guildCtx}>
            <GuildMetadataContext.Provider value={guildMeta}>
              <Routes>
                <Route
                  path="/g/:guildId/configuration"
                  element={
                    <Configuration
                      user={{ user_id: '1', is_bot_owner: false }}
                      activeGuild={guild}
                      onSkipSetup={onSkipSetup}
                    />
                  }
                />
                <Route
                  path="/g/:guildId"
                  element={<div data-testid="dashboard-landed">Dashboard Home</div>}
                />
              </Routes>
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );

  return { ...utils, guildMeta, refreshGuilds, onSkipSetup };
}

describe('Configuration onboarding wizard (preflight, discovery, grandfathering, modules, completion)', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    api.setActiveGuildId(GUILD_ID);
    globalThis.fetch = vi.fn();
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    globalThis.fetch = originalFetch;
  });

  it('keeps the active panel in focus between steps and confirms before resuming live actions', async () => {
    const user = userEvent.setup();
    globalThis.fetch.mockImplementation(async (url) => {
      if (url.endsWith('/config')) return makeJsonResponse(BASE_CONFIG);
      if (url.endsWith('/onboarding/discovery')) return makeJsonResponse(SAMPLE_DISCOVERY);
      return makeJsonResponse({});
    });
    renderConfiguration({ metaOverrides: { rehearsalMode: true, stagedActionCount: 2 } });
    const toggle = await screen.findByLabelText(/Start in Rehearsal Mode/i);
    await user.click(toggle);
    const dialog = screen.getByRole('dialog');
    expect(dialog).toHaveTextContent(/automated actions in Oakridge Makers/);
    expect(dialog).toHaveTextContent(/2 staged items will stay pending/);
    await user.click(within(dialog).getByRole('button', { name: 'Keep Rehearsing' }));
    expect(toggle).toBeChecked();
    expect(globalThis.fetch.mock.calls.some(([url]) => url.endsWith('/rehearsal/mode'))).toBe(false);

    await user.click(screen.getByRole('button', { name: /Next: Welcome Team/i }));
    await waitFor(() => expect(screen.getByRole('tabpanel')).toHaveFocus());
    await user.click(screen.getByRole('button', { name: 'Back' }));
    await waitFor(() => expect(screen.getByRole('tabpanel')).toHaveFocus());
    expect(screen.getByRole('button', { name: /Next: Welcome Team/i })).toBeEnabled();
  });

  it('preserves edits made while a refresh or save is in flight and resets to the saved value', async () => {
    const user = userEvent.setup();
    let resolveRefresh;
    let resolveSave;
    let loaded = false;
    globalThis.fetch.mockImplementation(async (url, init) => {
      if (url.endsWith('/config')) {
        if (init?.method === 'PUT') return new Promise((resolve) => { resolveSave = resolve; });
        if (loaded) return new Promise((resolve) => { resolveRefresh = resolve; });
        loaded = true;
        return makeJsonResponse(BASE_CONFIG);
      }
      if (url.endsWith('/onboarding/discovery')) return makeJsonResponse(SAMPLE_DISCOVERY);
      return makeJsonResponse({});
    });

    renderConfiguration();
    const name = await screen.findByLabelText(/Community \/ Organization Display Name/i);
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    fireEvent.change(name, { target: { value: 'Oakridge Makers' } });
    await act(async () => {
      resolveRefresh(makeJsonResponse({ ...BASE_CONFIG, organization_name: 'Server copy' }));
    });
    expect(name).toHaveValue('Oakridge Makers');
    await user.click(screen.getAllByRole('button', { name: 'Save Changes' })[0]);
    fireEvent.change(name, { target: { value: 'Oakridge Makers Club' } });
    await act(async () => {
      resolveSave(makeJsonResponse({ ...BASE_CONFIG, organization_name: 'Oakridge Makers' }));
    });
    expect(name).toHaveValue('Oakridge Makers Club');
    expect(screen.getAllByRole('button', { name: 'Save Changes' })[0]).toBeEnabled();
    await user.click(screen.getAllByRole('button', { name: 'Reset' })[0]);
    expect(name).toHaveValue('Oakridge Makers');
  });

  it('defaults the live preview guide open on first run, renders preflight + hierarchy warnings, and applies suggested matches only to empty fields', async () => {
    const user = userEvent.setup();
    globalThis.fetch.mockImplementation(async (url) => {
      if (url.endsWith('/config')) return makeJsonResponse(BASE_CONFIG);
      if (url.endsWith('/onboarding/discovery')) return makeJsonResponse(SAMPLE_DISCOVERY);
      if (url.endsWith('/config/test-pronoun-regex')) {
        return makeJsonResponse({ valid: true, sample_results: [{ input: 'Alex (she/her)', matches: true }] });
      }
      return makeJsonResponse({});
    });

    const { guildMeta } = renderConfiguration();

    // Live Discord preview rail is OPEN by default on first-run setup
    expect(await screen.findByText(/Live Discord Preview/i)).toBeInTheDocument();

    // Preflight permission strip & bot hierarchy warning rendered
    expect(screen.getByText(/2 missing/i)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Update Bot Permissions/i })).toHaveAttribute(
      'href',
      SAMPLE_DISCOVERY.preflight.reinvite_url
    );
    expect(screen.getByText(/2 server roles sit above the bot role/i)).toBeInTheDocument();

    // Re-check Discord calls refreshMetadata({ fresh: true })
    await user.click(screen.getByRole('button', { name: /Re-check Discord/i }));
    await waitFor(() => {
      expect(guildMeta.refreshMetadata).toHaveBeenCalledWith({ fresh: true });
    });

    expect(await screen.findByText(/The Discord check was incomplete/i)).toBeInTheDocument();
    expect(screen.queryByText(/Re-checked live Discord/i)).not.toBeInTheDocument();

    // Smart Auto-Discovery Bar applies only empty fields (keeps existing mod_log_channel_id = '102')
    const applyBtn = screen.getByRole('button', { name: /Apply 3 Suggested Matches/i });
    await user.click(applyBtn);

    // Waiting room channel & roles got populated, while existing mod_log was NOT overwritten
    expect(await screen.findByText(/Target channel: #lobby-verify/i)).toBeInTheDocument();
    await user.click(screen.getByRole('tab', { name: /Moderation/i }));
    expect(screen.getByText(/#existing-mod-log/i)).toBeInTheDocument();
  });

  it('runs existing-member safety preview, instant grandfather cutoff, paced backfill job with cancel, and one-click Save & Post Panel', async () => {
    const user = userEvent.setup();
    let currentConfig = { ...BASE_CONFIG };
    let jobCalls = 0;

    globalThis.fetch.mockImplementation(async (url, init) => {
      const method = init?.method || 'GET';
      if (url.endsWith('/config') && method === 'GET') {
        return makeJsonResponse(currentConfig);
      }
      if (url.endsWith('/config') && method === 'PUT') {
        const body = JSON.parse(init.body);
        currentConfig = { ...currentConfig, ...body, updated_at: '2026-12-08T15:00:00Z' };
        return makeJsonResponse(currentConfig);
      }
      if (url.endsWith('/onboarding/discovery')) {
        return makeJsonResponse(SAMPLE_DISCOVERY);
      }
      if (url.endsWith('/config/test-pronoun-regex')) {
        const body = JSON.parse(init.body);
        return makeJsonResponse({
          valid: true,
          sample_results: [],
          guild_checked: 2487,
          guild_would_fail_count: body.scope === 'all_non_staff' ? 1842 : 120,
          total_non_staff_humans: 2469,
          holding_member_role: 2110,
          missing_member_role: 359,
          sample_failing_members: ['OldTimer1', 'LegacyUser2'],
        });
      }
      if (url.endsWith('/onboarding/grandfather/preview')) {
        return makeJsonResponse({
          affected_members: 359,
          already_have_role: 2110,
          skipped_unapproved: 12,
          skipped_staff: 18,
          estimated_duration_seconds: 240,
          hierarchy_ok: true,
        });
      }
      if (url.endsWith('/onboarding/grandfather') && method === 'POST') {
        const body = JSON.parse(init.body);
        if (body.strategy === 'set_cutoff_only') {
          return makeJsonResponse({
            ok: true,
            strategy: 'set_cutoff_only',
            cutoff_before: '2026-12-08T15:05:00Z',
            policy: 'new_joins_only',
            marked_approved_count: 2469,
          });
        }
        return makeJsonResponse({
          ok: true,
          cutoff_before: '2026-12-08T15:06:00Z',
          policy: 'new_joins_only',
          marked_approved_count: 0,
          job: {
            id: 'job-42',
            status: 'running',
            cutoff_before: '2026-12-08T15:06:00Z',
            total_targets: 359,
            processed: 40,
            succeeded: 38,
            skipped: 2,
            failed: 0,
          },
        });
      }
      if (url.endsWith('/onboarding/grandfather/job-42') && method === 'GET') {
        jobCalls += 1;
        return makeJsonResponse({
          id: 'job-42',
          status: 'running',
          total_targets: 359,
          processed: 80 + jobCalls * 10,
          succeeded: 78,
          skipped: 2,
          failed: 0,
        });
      }
      if (url.endsWith('/onboarding/grandfather/job-42') && method === 'DELETE') {
        return makeJsonResponse({ ok: true, status: 'cancelled' });
      }
      if (url.endsWith('/actions/setup-waiting-room') && method === 'POST') {
        return makeJsonResponse({ ok: true, message: 'Posted panel to #lobby-verify!' });
      }
      return makeJsonResponse({});
    });

    renderConfiguration();

    // Apply suggested waiting room + roles, then enable Pronoun Approval
    await user.click(await screen.findByRole('button', { name: /Apply 3 Suggested Matches/i }));
    await user.click(screen.getByLabelText(/Enable Pronoun Approval/i));

    // Existing-Member Safety & Grandfathering card appears automatically
    const safetySection = screen.getByRole('region', {
      name: /Existing-member safety and grandfathering/i,
    });
    expect(safetySection).toBeInTheDocument();

    // Check Live Member Impact calls testPronounRegex with candidate_member_role_id & scope
    await user.click(within(safetySection).getByRole('button', { name: /Check Live Member Impact/i }));
    expect(await screen.findByText(/OldTimer1, LegacyUser2/i)).toBeInTheDocument();

    const regexCall = globalThis.fetch.mock.calls.find(
      ([u, opts]) =>
        u.endsWith('/config/test-pronoun-regex') &&
        JSON.parse(opts.body).scope === 'all_non_staff'
    );
    expect(regexCall).toBeTruthy();
    expect(JSON.parse(regexCall[1].body).candidate_member_role_id).toBe('202');

    // Preview Instant Cutoff
    await user.click(within(safetySection).getByRole('button', { name: /Preview Instant Cutoff/i }));
    expect(
      await within(safetySection).findByText(/Preview: Instant Grandfather Cutoff/i)
    ).toBeInTheDocument();

    const previewCall = globalThis.fetch.mock.calls.find(
      ([u]) => u.endsWith('/onboarding/grandfather/preview')
    );
    expect(JSON.parse(previewCall[1].body)).toEqual(
      expect.objectContaining({
        exclude_unapproved: true,
        unapproved_role_id: '201',
      })
    );
    expect(JSON.parse(previewCall[1].body)).not.toHaveProperty('exclude_unapproved_role');

    // Apply Instant Grandfather Cutoff (0 Discord calls) -> reads marked_approved_count
    await user.click(
      within(safetySection).getByRole('button', {
        name: /Grandfather Existing Members \(Instant, 0 Discord Calls\)/i,
      })
    );
    expect(await within(safetySection).findByText(/Grandfathered before/i)).toBeInTheDocument();
    expect(await screen.findByText(/Grandfathered 2,469 existing members/i)).toBeInTheDocument();

    // Launch paced backfill job via ConfirmDialog & cancel it
    await user.click(
      within(safetySection).getByRole('button', { name: /Backfill @Verified Maker Role/i })
    );
    const confirmDialog = await screen.findByRole('dialog');
    await user.click(within(confirmDialog).getByRole('button', { name: /Start @Verified Maker Backfill/i }));

    expect(await within(safetySection).findByText(/Role Backfill Job:/i)).toBeInTheDocument();
    await user.click(within(safetySection).getByRole('button', { name: /Cancel Job/i }));
    await waitFor(() => {
      expect(
        globalThis.fetch.mock.calls.some(
          ([u, opts]) => u.endsWith('/onboarding/grandfather/job-42') && opts?.method === 'DELETE'
        )
      ).toBe(true);
    });

    // One-click Save & Post Pronoun Panel saves dirty config first (preserving backfill cutoff_before!) then posts panel
    await user.click(screen.getByRole('button', { name: /Save & Post Pronoun Panel/i }));
    await waitFor(() => {
      expect(
        globalThis.fetch.mock.calls.some(
          ([u, opts]) => u.endsWith('/actions/setup-waiting-room') && opts?.method === 'POST'
        )
      ).toBe(true);
    });
    const saveCall = globalThis.fetch.mock.calls.find(
      ([u, opts]) => u.endsWith('/config') && opts?.method === 'PUT'
    );
    expect(saveCall).toBeTruthy();
    expect(JSON.parse(saveCall[1].body).approval_grandfathered_before).toBe('2026-12-08T15:06:00Z');
  });

  it('hydrates active_job, displays hierarchy_warning, resets stale preview on role change, and surfaces extra missing permissions', async () => {
    const user = userEvent.setup();
    const extraPermDiscovery = {
      ...SAMPLE_DISCOVERY,
      preflight: {
        ...SAMPLE_DISCOVERY.preflight,
        permissions: {
          manage_roles: true,
          manage_channels: true,
          manage_nicknames: true,
          create_private_threads: true,
          manage_threads: true,
          moderate_members: true,
          embed_links: true,
          view_audit_log: true,
        },
        missing_permissions: ['Manage Messages', 'Kick Members'],
      },
    };

    globalThis.fetch.mockImplementation(async (url, init) => {
      const method = init?.method || 'GET';
      if (url.endsWith('/config') && method === 'GET') {
        return makeJsonResponse({
          ...BASE_CONFIG,
          approval_enabled: true,
          approval_waiting_room_channel_id: '101',
          approval_unapproved_role_id: '201',
          approval_member_role_id: '203', // Above bot role
        });
      }
      if (url.endsWith('/onboarding/discovery')) {
        return makeJsonResponse(extraPermDiscovery);
      }
      if (url.endsWith('/onboarding/grandfather/preview')) {
        return makeJsonResponse({
          affected_members: 359,
          already_have_role: 10,
          skipped_unapproved: 2,
          skipped_staff: 4,
          estimated_duration_seconds: 120,
          hierarchy_ok: false,
          hierarchy_warning: 'Bot needs the Manage Roles permission before backfilling member roles.',
          active_job: {
            id: 'job-resumed',
            status: 'running',
            cutoff_before: '2026-12-08T14:00:00Z',
            total_targets: 100,
            processed: 25,
            succeeded: 25,
            skipped: 0,
            failed: 0,
          },
        });
      }
      if (url.endsWith('/onboarding/grandfather/job-resumed') && method === 'GET') {
        return makeJsonResponse({
          id: 'job-resumed',
          status: 'completed',
          cutoff_before: '2026-12-08T14:00:00Z',
          total_targets: 100,
          processed: 100,
          succeeded: 100,
          skipped: 0,
          failed: 0,
        });
      }
      if (url.endsWith('/onboarding/grandfather/job-resumed') && method === 'DELETE') {
        return makeJsonResponse({ ok: true, status: 'cancelled' });
      }
      return makeJsonResponse({});
    });

    renderConfiguration();

    // Extra missing recommended permissions appear in OnboardingPreflightCard
    expect(await screen.findByText(/Additional recommended permissions missing:/i)).toBeInTheDocument();
    expect(screen.getByText('Manage Messages')).toBeInTheDocument();
    expect(screen.getByText('Kick Members')).toBeInTheDocument();
    expect(screen.getByText(/2 missing/i)).toBeInTheDocument();

    const safetySection = screen.getByRole('region', {
      name: /Existing-member safety and grandfathering/i,
    });

    // Preview hydrates active_job and shows exact hierarchy_warning
    await user.click(
      within(safetySection).getByRole('button', { name: /Preview @Moderator Backfill/i })
    );
    expect(
      await within(safetySection).findByText(
        /Bot needs the Manage Roles permission before backfilling member roles\./i
      )
    ).toBeInTheDocument();
    expect(within(safetySection).getByText(/Role Backfill Job:/i)).toBeInTheDocument();
    expect(within(safetySection).getByText(/25 \/ 100 \(25%\)/i)).toBeInTheDocument();

    // Cancel resumed job so only hierarchy_ok: false blocks backfill button
    await user.click(within(safetySection).getByRole('button', { name: /Cancel Job/i }));
    const backfillBtn = within(safetySection).getByRole('button', {
      name: /Backfill @Moderator Role/i,
    });
    expect(backfillBtn).toBeDisabled();

    // Switching Approved Member Role resets stale grandfatherPreview and re-enables Backfill
    const memberRoleCombo = screen.getByRole('combobox', { name: /Approved Member Role/i });
    await user.click(memberRoleCombo);
    await user.click(screen.getByRole('option', { name: /@Verified Maker/i }));

    expect(
      within(safetySection).queryByText(/Bot needs the Manage Roles permission/i)
    ).not.toBeInTheDocument();
    expect(
      within(safetySection).getByRole('button', { name: /Backfill @Verified Maker Role/i })
    ).not.toBeDisabled();
  });

  it('displays Optional Modules Hub and completes setup explicitly via POST /api/onboarding/complete', async () => {
    const user = userEvent.setup();
    globalThis.fetch.mockImplementation(async (url, init) => {
      const method = init?.method || 'GET';
      if (url.endsWith('/config') && method === 'GET') return makeJsonResponse(BASE_CONFIG);
      if (url.endsWith('/config') && method === 'PUT') {
        return makeJsonResponse({ ...BASE_CONFIG, ...JSON.parse(init.body), updated_at: '2026-12-08T15:10:00Z' });
      }
      if (url.endsWith('/onboarding/discovery')) return makeJsonResponse(SAMPLE_DISCOVERY);
      if (url.endsWith('/admin/sessions')) return makeJsonResponse({ sessions: [] });
      if (url.endsWith('/onboarding/complete') && method === 'POST') {
        return makeJsonResponse({ ok: true, setup_completed: true });
      }
      return makeJsonResponse({});
    });

    const { refreshGuilds } = renderConfiguration();

    // Update Community / Organization display name
    const orgInput = await screen.findByLabelText(/Community \/ Organization Display Name/i);
    await user.type(orgInput, 'Oakridge Collective');

    // Step 6: Optional Modules Hub
    await user.click(screen.getByRole('tab', { name: /Modules/i }));
    expect(screen.getByText('Ask a Mod')).toBeInTheDocument();
    expect(screen.getByText('Needs setup')).toBeInTheDocument();
    expect(screen.getByText('Community Q&A')).toBeInTheDocument();
    expect(screen.getByText('Configured')).toBeInTheDocument();

    // Step 7: Review & Finish -> Complete Setup & Open Dashboard
    await user.click(screen.getByRole('tab', { name: /Review & Finish/i }));
    await user.click(screen.getByRole('button', { name: /Complete Setup & Open Dashboard/i }));

    expect(await screen.findByTestId('dashboard-landed')).toBeInTheDocument();
    expect(refreshGuilds).toHaveBeenCalled();

    const completeCall = globalThis.fetch.mock.calls.find(
      ([u, opts]) => u.endsWith('/onboarding/complete') && opts?.method === 'POST'
    );
    expect(completeCall).toBeTruthy();
    expect(JSON.parse(completeCall[1].body)).toEqual({ onboarding_mode: 'existing_server' });
  });

  it('toggles Stage 0 Rehearsal Mode in OnboardingPreflightCard and links ExistingMemberSafetyCard to Simulator', async () => {
    const user = userEvent.setup();
    const setRehearsalModeLocal = vi.fn();

    globalThis.fetch.mockImplementation(async (url, init) => {
      const method = init?.method || 'GET';
      if (url.endsWith('/config') && method === 'GET') {
        return makeJsonResponse({ ...BASE_CONFIG, approval_enabled: true });
      }
      if (url.endsWith('/onboarding/discovery')) return makeJsonResponse(SAMPLE_DISCOVERY);
      if (url.endsWith('/rehearsal/mode') && method === 'PUT') {
        const body = JSON.parse(init.body);
        return makeJsonResponse({
          ok: true,
          rehearsal_mode: body.enabled,
          rehearsal_started_at: '2026-12-08T18:00:00Z',
          rehearsal_ended_at: null,
          staged_count: 0,
          warning: null,
        });
      }
      return makeJsonResponse({});
    });

    renderConfiguration({
      metaOverrides: {
        rehearsalMode: false,
        stagedActionCount: 0,
        setRehearsalModeLocal,
      },
    });

    const toggle = await screen.findByLabelText(
      /Start in Rehearsal Mode \(recommended for existing servers\)/i
    );
    expect(toggle).not.toBeChecked();

    await user.click(toggle);

    await waitFor(() => {
      expect(setRehearsalModeLocal).toHaveBeenCalledWith(true, '2026-12-08T18:00:00Z');
    });

    const modeCall = globalThis.fetch.mock.calls.find(
      ([u, opts]) => u.endsWith('/rehearsal/mode') && opts?.method === 'PUT'
    );
    expect(modeCall).toBeTruthy();
    expect(JSON.parse(modeCall[1].body)).toEqual({ enabled: true });

    // ExistingMemberSafetyCard links straight to the Sweep & Persona Simulator
    const simLink = screen.getByRole('link', { name: /Run Full Sweep & Persona Simulator/i });
    expect(simLink).toHaveAttribute('href', `/g/${GUILD_ID}/rehearsal?tab=simulator`);
  });

  it('hydrates staged:<id> bindings (including multi-role arrays), passes staged IDs through PUT /api/config, and guards ExistingMemberSafetyCard', async () => {
    const user = userEvent.setup();
    let savedPayload = null;
    let grandfatherPreviewPayload = null;

    globalThis.fetch.mockImplementation(async (url, init) => {
      const method = init?.method || 'GET';
      if (url.endsWith('/config') && method === 'GET') {
        return makeJsonResponse({ ...BASE_CONFIG, approval_enabled: true });
      }
      if (url.endsWith('/config') && method === 'PUT') {
        savedPayload = JSON.parse(init.body);
        return makeJsonResponse({
          ...BASE_CONFIG,
          approval_enabled: true,
          organization_name: savedPayload.organization_name,
          updated_at: '2026-12-08T19:00:00Z',
        });
      }
      if (url.endsWith('/onboarding/discovery')) return makeJsonResponse(SAMPLE_DISCOVERY);
      if (url.endsWith('/onboarding/grandfather/preview')) {
        grandfatherPreviewPayload = JSON.parse(init.body);
        return makeJsonResponse({
          strategy: grandfatherPreviewPayload.strategy,
          affected_members: 410,
          already_have_role: 0,
          skipped_unapproved: 2,
          skipped_staff: 4,
          hierarchy_ok: true,
        });
      }
      return makeJsonResponse({});
    });

    const stagedRole = {
      id: 'staged:stg-role',
      name: 'Staged Member',
      position: 1,
      color: 0x2ecc71,
      managed: false,
      bot_can_manage: true,
      is_staged: true,
      staged_action_id: 'stg-role',
    };
    const stagedMod1 = {
      id: 'staged:stg-mod-1',
      name: 'Safety Mod',
      position: 1,
      color: 0x3498db,
      managed: false,
      bot_can_manage: true,
      is_staged: true,
      staged_action_id: 'stg-mod-1',
    };
    const stagedMod2 = {
      id: 'staged:stg-mod-2',
      name: 'Trust Mod',
      position: 1,
      color: 0x9b59b6,
      managed: false,
      bot_can_manage: true,
      is_staged: true,
      staged_action_id: 'stg-mod-2',
    };
    const stagedChannel = {
      id: 'staged:stg-flag',
      name: 'flag-alerts',
      kind: 'text',
      parent_name: 'Staff',
      bot_can_view: true,
      bot_can_send: true,
      bot_can_embed_links: true,
      is_staged: true,
      staged_action_id: 'stg-flag',
    };

    const baseMeta = makeGuildMetaValue();
    const allChannels = [...baseMeta.channels, stagedChannel];
    const allRoles = [...baseMeta.roles, stagedRole, stagedMod1, stagedMod2];
    const chMap = new Map(allChannels.map((c) => [c.id, c]));
    const roleMap = new Map(allRoles.map((r) => [r.id, r]));

    renderConfiguration({
      metaOverrides: {
        rehearsalMode: true,
        stagedActionCount: 4,
        stagedActions: [
          { id: 'stg-role', synthetic_id: 'staged:stg-role', setting_key: 'approval_member_role_id', status: 'staged' },
          { id: 'stg-flag', synthetic_id: 'staged:stg-flag', setting_key: 'flag_alert_channel_id', status: 'staged' },
          { id: 'stg-mod-1', synthetic_id: 'staged:stg-mod-1', setting_key: 'flag_moderator_role_ids', status: 'staged' },
          { id: 'stg-mod-2', synthetic_id: 'staged:stg-mod-2', setting_key: 'flag_moderator_role_ids', status: 'staged' },
        ],
        stagedBindings: {
          approval_member_role_id: 'staged:stg-role',
          flag_alert_channel_id: 'staged:stg-flag',
          flag_moderator_role_ids: ['staged:stg-mod-1', 'staged:stg-mod-2'],
        },
        channels: allChannels,
        textChannels: allChannels,
        standardTextChannels: allChannels,
        roles: allRoles,
        getChannel: (id) => (id ? chMap.get(String(id)) || null : null),
        getRole: (id) => (id ? roleMap.get(String(id)) || null : null),
        channelPermissionStatus: (id) => (id && chMap.has(String(id)) ? 'ok' : 'unassigned'),
      },
    });

    // Stage 0 Rehearsal active copy and Open Rehearsal Studio link are shown
    expect(
      await screen.findByText(
        /New channels and roles go into your plan.*Manual staff actions can still reach Discord/i
      )
    ).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Open Rehearsal Studio/i })).toHaveAttribute(
      'href',
      `/g/${GUILD_ID}/rehearsal`
    );

    // Staged Approved Member Role hydrated cleanly without marking the form dirty
    const memberRolePicker = screen.getByRole('combobox', { name: /Approved Member Role/i });
    expect(memberRolePicker).toHaveTextContent('@Staged Member');
    expect(screen.getAllByRole('button', { name: /Save Changes/i })[0]).toBeDisabled();

    // #8 (FE): ExistingMemberSafetyCard disables grant_member_role backfill while Member role is staged,
    // explains plainly, and strips staged:<id> to null on Instant Cutoff preview
    expect(
      screen.getByText(/paced role backfill becomes available after Go Live creates the role/i)
    ).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Preview @Staged Member Backfill/i })).toBeDisabled();
    expect(screen.getByRole('button', { name: /Backfill @Staged Member Role/i })).toBeDisabled();

    // StepExplainerCard renders structured plain-English guidance and Rehearsal Mode safety guarantee
    expect(screen.getByText('How this step works')).toBeInTheDocument();
    expect(screen.getByText('Optional, safe to skip')).toBeInTheDocument();
    expect(screen.getByText('Safe in Rehearsal Mode')).toBeInTheDocument();
    const toggleBtn = screen.getByRole('button', { name: /Hide details/i });
    fireEvent.click(toggleBtn);
    expect(screen.getByRole('button', { name: /Show details/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Show details/i }));
    expect(screen.getByText(/For your existing server/i)).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Preview Instant Cutoff/i }));
    await waitFor(() => {
      expect(grandfatherPreviewPayload).not.toBeNull();
    });
    expect(grandfatherPreviewPayload.member_role_id).toBeNull();
    expect(grandfatherPreviewPayload.strategy).toBe('set_cutoff_only');

    // Edit a real config field and save
    const orgInput = screen.getByLabelText(/Community \/ Organization Display Name/i);
    fireEvent.change(orgInput, { target: { value: 'Northwind Collective' } });

    const saveButtons = screen.getAllByRole('button', { name: /Save Changes/i });
    await user.click(saveButtons[0]);

    await waitFor(() => {
      expect(savedPayload).not.toBeNull();
    });

    // #7 & #18: Staged synthetic IDs (including multi-role array bindings) pass straight through
    // on PUT /api/config so the backend preserves DB bindings and exempts staged SAM channels
    expect(savedPayload.organization_name).toBe('Northwind Collective');
    expect(savedPayload.approval_member_role_id).toBe('staged:stg-role');
    expect(savedPayload.flag_alert_channel_id).toBe('staged:stg-flag');
    expect(savedPayload.flag_moderator_role_ids).toEqual(['staged:stg-mod-1', 'staged:stg-mod-2']);

    // Staged binding stays hydrated in the picker after saving
    expect(screen.getByRole('combobox', { name: /Approved Member Role/i })).toHaveTextContent(
      '@Staged Member'
    );
  });
});

describe('ServerPicker first-run CTA priority and focus auto-refresh', () => {
  it('promotes Start Setup as primary CTA for unconfigured guilds and auto-refreshes on window focus', async () => {
    vi.useFakeTimers();
    const refreshGuilds = vi.fn().mockResolvedValue({});
    const configuredGuild = {
      guild_id: '777888999000111222',
      name: 'Ready Guild',
      setup_completed: true,
      is_primary: true,
      capabilities: { is_admin: true, is_moderator: true, is_welcome_wagon: true },
    };

    try {
      render(
        <MemoryRouter initialEntries={['/servers']}>
          <PreferencesProvider>
            <ToastProvider>
              <GuildContext.Provider
                value={{
                  connectedGuilds: [UNCONFIGURED_GUILD, configuredGuild],
                  invitableGuilds: [],
                  primaryGuildId: configuredGuild.guild_id,
                  botClientId: '999',
                  allowlistEnabled: false,
                  isBotOwner: false,
                  selectedGuildId: null,
                  activeGuild: null,
                  loading: false,
                  loadedOnce: true,
                  guildsLoaded: true,
                  error: null,
                  selectGuild: vi.fn(),
                  resolveDefaultGuildId: () => configuredGuild.guild_id,
                  refreshGuilds,
                }}
              >
                <ServerPicker />
              </GuildContext.Provider>
            </ToastProvider>
          </PreferencesProvider>
        </MemoryRouter>
      );

      const startSetupLink = screen.getByRole('link', { name: /Start Setup/i });
      expect(startSetupLink).toHaveAttribute('href', `/g/${GUILD_ID}/configuration`);

      const previewDashLink = screen.getByRole('link', { name: /Preview Dashboard/i });
      expect(previewDashLink).toHaveAttribute('href', `/g/${GUILD_ID}?preview=1`);

      const openDashLink = screen.getByRole('link', { name: /Open Dashboard/i });
      expect(openDashLink).toHaveAttribute('href', `/g/${configuredGuild.guild_id}`);

      // Generic Discord invite link uses the exact backend RECOMMENDED_BOT_PERMISSIONS bitmask
      const genericInviteLink = screen.getByRole('link', { name: /Open Discord Invite Link/i });
      expect(genericInviteLink.getAttribute('href')).toContain('permissions=1633094593750');

      // Trigger window focus -> debounced refreshGuilds fires
      fireEvent(window, new Event('focus'));
      act(() => {
        vi.advanceTimersByTime(700);
      });
      expect(refreshGuilds).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });
});
