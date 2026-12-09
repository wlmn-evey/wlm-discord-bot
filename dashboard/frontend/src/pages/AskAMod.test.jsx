import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { GuildContext } from '../context/GuildContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { DossierContext } from '../context/DossierContext';
import AskAMod from './AskAMod';

const GUILD_ID = '111111111111111111';
const CH_HOST = '222222222222222221';
const CH_SLA_ALERTS = '222222222222222222';
const CH_MOD_LOG = '222222222222222223';
const ROLE_MOD = '333333333333333331';
const ROLE_ONCALL = '333333333333333332';

function makeSettingsResponse(overrides = {}) {
  return {
    guild_id: GUILD_ID,
    enabled: true,
    parent_channel_id: CH_HOST,
    staff_alert_channel_id: null,
    ping_role_ids: JSON.stringify([ROLE_MOD]),
    ping_role_ids_list: [ROLE_MOD],
    fallback_mod_role_ids: [ROLE_MOD],
    fallback_mod_log_channel_id: CH_MOD_LOG,
    max_open_per_user: 2,
    cooldown_minutes: 5,
    auto_archive_minutes: 4320,
    welcome_message: 'Thanks for reaching out!',
    dm_on_close: true,
    sla_reminder_enabled: true,
    sla_minutes: 60,
    sla_alert_channel_id: null,
    sla_alert_role_id: null,
    ...overrides,
  };
}

function makeInquiriesResponse(inquiries) {
  return {
    counts: {
      open: inquiries.filter((i) => i.status === 'open').length,
      claimed: inquiries.filter((i) => i.status === 'claimed').length,
      active: inquiries.filter((i) => i.status === 'open' || i.status === 'claimed').length,
      awaiting_staff: inquiries.filter((i) => i.awaiting_staff).length,
      resolved: 0,
      closed: 0,
      total: inquiries.length,
    },
    inquiries,
    total: inquiries.length,
    limit: 25,
    offset: 0,
  };
}

const SAMPLE_INQUIRIES = [
  {
    id: 101,
    guild_id: GUILD_ID,
    author_id: '444444444444444401',
    author_name: 'Alex',
    author_in_guild: true,
    author_active_warnings: 0,
    topic: 'rule_clarification',
    subject: 'Overdue unclaimed event rule question',
    initial_message: 'Can I share a free community meetup flyer?',
    status: 'open',
    parent_channel_id: CH_HOST,
    thread_id: '555555555555555501',
    claimed_by: null,
    claimed_by_name: null,
    closed_by: null,
    closed_by_name: null,
    close_summary: null,
    internal_note: null,
    message_count: 1,
    last_message_at: '2026-12-09T10:00:00Z',
    created_at: '2026-12-09T10:00:00Z',
    updated_at: '2026-12-09T10:00:00Z',
    thread_url: `https://discord.com/channels/${GUILD_ID}/555555555555555501`,
    awaiting_staff: true,
    sla_reminded_at: '2026-12-09T11:05:00Z',
    sla_breached: true,
  },
  {
    id: 102,
    guild_id: GUILD_ID,
    author_id: '444444444444444402',
    author_name: 'Jordan',
    author_in_guild: true,
    author_active_warnings: 0,
    topic: 'question',
    subject: 'Fresh unclaimed question',
    initial_message: 'Just opened 10 minutes ago.',
    status: 'open',
    parent_channel_id: CH_HOST,
    thread_id: '555555555555555502',
    claimed_by: null,
    claimed_by_name: null,
    closed_by: null,
    closed_by_name: null,
    close_summary: null,
    internal_note: null,
    message_count: 1,
    last_message_at: '2026-12-09T11:50:00Z',
    created_at: '2026-12-09T11:50:00Z',
    updated_at: '2026-12-09T11:50:00Z',
    thread_url: `https://discord.com/channels/${GUILD_ID}/555555555555555502`,
    awaiting_staff: true,
    sla_reminded_at: null,
    sla_breached: false,
  },
  {
    id: 103,
    guild_id: GUILD_ID,
    author_id: '444444444444444403',
    author_name: 'Sam',
    author_in_guild: true,
    author_active_warnings: 0,
    topic: 'role_access',
    subject: 'Old claimed inquiry',
    initial_message: 'Already claimed by Taylor.',
    status: 'claimed',
    parent_channel_id: CH_HOST,
    thread_id: '555555555555555503',
    claimed_by: '777777777777777701',
    claimed_by_name: 'Taylor (Mod)',
    closed_by: null,
    closed_by_name: null,
    close_summary: null,
    internal_note: null,
    message_count: 2,
    last_message_at: '2026-12-09T09:00:00Z',
    created_at: '2026-12-09T09:00:00Z',
    updated_at: '2026-12-09T09:00:00Z',
    thread_url: `https://discord.com/channels/${GUILD_ID}/555555555555555503`,
    awaiting_staff: false,
    sla_reminded_at: null,
    sla_breached: false,
  },
];

function renderAskAMod({ isAdmin = true } = {}) {
  const guildCtx = {
    activeGuild: { guild_id: GUILD_ID, name: 'Northwind Makers', is_primary: true },
    connectedGuilds: [
      {
        guild_id: GUILD_ID,
        name: 'Northwind Makers',
        is_primary: true,
        capabilities: { is_admin: isAdmin, is_moderator: true },
      },
    ],
    loading: false,
    switching: false,
    setActiveGuild: vi.fn(),
    refreshGuilds: vi.fn(),
  };

  const channels = [
    {
      id: CH_HOST,
      name: 'ask-a-mod',
      kind: 'text',
      bot_can_view: true,
      bot_can_send: true,
      bot_can_create_private_threads: true,
      bot_can_manage_threads: true,
    },
    {
      id: CH_SLA_ALERTS,
      name: 'sla-alerts',
      kind: 'text',
      bot_can_view: true,
      bot_can_send: true,
    },
    {
      id: CH_MOD_LOG,
      name: 'mod-log',
      kind: 'text',
      bot_can_view: true,
      bot_can_send: true,
    },
  ];
  const roles = [
    { id: ROLE_MOD, name: 'Moderators', color: 0x0f7681, position: 5, managed: false },
    { id: ROLE_ONCALL, name: 'On-Call Mods', color: 0x8e580a, position: 4, managed: false },
  ];

  const metaCtx = {
    guildId: GUILD_ID,
    channels,
    textChannels: channels,
    forumChannels: [],
    categories: [],
    roles,
    botConnected: true,
    botTopPosition: 10,
    botPermissions: { manage_channels: true, manage_roles: true },
    loading: false,
    rehearsalMode: false,
    refreshMetadata: vi.fn(),
  };

  const user = {
    user_id: '777777777777777702',
    display_name: 'Admin Ada',
    capabilities: { is_admin: isAdmin, is_moderator: true },
  };

  return render(
    <MemoryRouter>
      <PreferencesProvider>
        <ToastProvider>
          <GuildContext.Provider value={guildCtx}>
            <GuildMetadataContext.Provider value={metaCtx}>
              <DossierContext.Provider value={{ openDossier: vi.fn() }}>
                <AskAMod user={user} />
              </DossierContext.Provider>
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('AskAMod SLA Breach Reminders UI', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('displays the non-color Over SLA badge only on overdue unclaimed threads and inside the detail modal', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
      const method = (options.method || 'GET').toUpperCase();
      if (path === '/api/ask-mod/settings' && method === 'GET') {
        return makeSettingsResponse();
      }
      if (path.startsWith('/api/ask-mod/inquiries?') && method === 'GET') {
        return makeInquiriesResponse(SAMPLE_INQUIRIES);
      }
      if (path === '/api/ask-mod/inquiries/101' && method === 'GET') {
        return {
          inquiry: SAMPLE_INQUIRIES[0],
          messages: [
            {
              id: 1,
              inquiry_id: 101,
              author_id: '444444444444444401',
              author_name: 'Alex',
              is_staff: false,
              via_dashboard: false,
              content: 'Can I share a free community meetup flyer?',
              attachments: [],
              created_at: '2026-12-09T10:00:00Z',
            },
          ],
          messages_total: 1,
          total_count: 1,
          limit: 200,
          offset: 0,
          has_more: false,
        };
      }
      throw new Error(`Unexpected apiFetch: ${method} ${path}`);
    });

    renderAskAMod();

    await waitFor(() => {
      expect(screen.getByText('Overdue unclaimed event rule question')).toBeInTheDocument();
    });

    // Exactly one Over SLA badge in the list (only thread #101, never #102 or #103).
    const slaBadges = screen.getAllByText('Over SLA');
    expect(slaBadges).toHaveLength(1);
    expect(slaBadges[0].parentElement?.textContent).toContain('⏰');

    // Opening thread #101 shows Over SLA badge and SLA alert sent timestamp in detail dialog.
    await user.click(screen.getByText('Overdue unclaimed event rule question'));
    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('Over SLA')).toBeInTheDocument();
    expect(within(dialog).getByText(/SLA alert sent/i)).toBeInTheDocument();
  });

  it('saves SLA reminder settings using shared ChannelPicker and RolePicker controls', async () => {
    const user = userEvent.setup();
    let savedPayload = null;
    let currentSettings = makeSettingsResponse({
      sla_reminder_enabled: false,
      sla_minutes: 60,
      sla_alert_channel_id: null,
      sla_alert_role_id: null,
      fallback_mod_log_channel_id: null,
    });

    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
      const method = (options.method || 'GET').toUpperCase();
      if (path === '/api/ask-mod/settings' && method === 'GET') {
        return currentSettings;
      }
      if (path === '/api/ask-mod/settings' && method === 'PUT') {
        savedPayload = JSON.parse(options.body);
        currentSettings = makeSettingsResponse({
          ...savedPayload,
          fallback_mod_log_channel_id: null,
        });
        return currentSettings;
      }
      if (path.startsWith('/api/ask-mod/inquiries?') && method === 'GET') {
        return makeInquiriesResponse([]);
      }
      throw new Error(`Unexpected apiFetch: ${method} ${path}`);
    });

    renderAskAMod({ isAdmin: true });

    await user.click(await screen.findByRole('tab', { name: /Settings & Panel/i }));

    // Enable SLA reminders -> shows helpful warning because neither SLA alert channel nor mod log is set.
    const slaToggle = await screen.findByLabelText(/Enable SLA breach reminders/i);
    expect(slaToggle).not.toBeChecked();
    await user.click(slaToggle);
    expect(slaToggle).toBeChecked();
    expect(
      screen.getByText(/No SLA Alert Channel or Server Mod Log channel is configured yet/i)
    ).toBeInTheDocument();

    // Update SLA response target minutes.
    const minutesInput = screen.getByLabelText(/SLA Response Target \(minutes\)/i);
    await user.clear(minutesInput);
    await user.type(minutesInput, '90');

    // Pick SLA Alert Channel via shared ChannelPicker combobox.
    const channelCombobox = screen.getByLabelText(/SLA Alert Channel \(Optional\)/i);
    await user.click(channelCombobox);
    await user.click(await screen.findByRole('option', { name: /#sla-alerts/i }));

    // Warning disappears once an SLA alert channel is chosen.
    expect(
      screen.queryByText(/No SLA Alert Channel or Server Mod Log channel is configured yet/i)
    ).not.toBeInTheDocument();

    // Pick SLA Alert Role Ping via shared RolePicker combobox.
    const roleCombobox = screen.getByLabelText(/SLA Alert Role Ping \(Optional\)/i);
    await user.click(roleCombobox);
    await user.click(await screen.findByRole('option', { name: /@On-Call Mods/i }));

    // Save settings and verify PUT payload includes all 4 SLA fields.
    await user.click(screen.getByRole('button', { name: /Save Ask a Mod Settings/i }));

    await waitFor(() => {
      expect(savedPayload).not.toBeNull();
    });
    expect(savedPayload).toMatchObject({
      sla_reminder_enabled: true,
      sla_minutes: 90,
      sla_alert_channel_id: CH_SLA_ALERTS,
      sla_alert_role_id: ROLE_ONCALL,
    });
  });
});
