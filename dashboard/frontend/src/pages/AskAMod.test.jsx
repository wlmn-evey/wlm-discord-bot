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

function renderAskAMod({ isAdmin = true, onDirtyChange, address = '/' } = {}) {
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
    <MemoryRouter initialEntries={[address]}>
      <PreferencesProvider>
        <ToastProvider>
          <GuildContext.Provider value={guildCtx}>
            <GuildMetadataContext.Provider value={metaCtx}>
              <DossierContext.Provider value={{ openDossier: vi.fn() }}>
                <AskAMod user={user} onDirtyChange={onDirtyChange} />
              </DossierContext.Provider>
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('Ask a Mod queue and settings recovery', () => {
  afterEach(() => { vi.restoreAllMocks(); });

  it('hides stale results, recovers from a failed search, and clears the filtered empty state', async () => {
    const user = userEvent.setup();
    let fail = true;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/ask-mod/settings') return makeSettingsResponse({ parent_channel_id: null });
      if (path.includes('q=other')) {
        if (fail) throw new Error('Search unavailable');
        return makeInquiriesResponse([]);
      }
      return makeInquiriesResponse(SAMPLE_INQUIRIES);
    });

    renderAskAMod({ isAdmin: false });
    const subject = SAMPLE_INQUIRIES[0].subject;
    expect(await screen.findByText(subject)).toBeInTheDocument();
    expect(screen.getByText(/Ask a server admin/)).toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: /Settings/ })).toBeNull();
    const search = screen.getByLabelText(/Search Ask a Mod threads/);
    await user.type(search, 'other');
    expect(screen.queryByText(subject)).toBeNull();
    expect(await screen.findByRole('alert')).toHaveTextContent(/Search unavailable/);
    expect(screen.queryByText(/Loading Ask a Mod threads/)).toBeNull();
    fail = false;
    await user.click(screen.getByRole('button', { name: /Try again/i }));
    expect(await screen.findByText(/No threads match these filters/)).toBeInTheDocument();
    expect(screen.queryByText(/All caught up/)).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Clear filters' }));
    expect(search).toHaveValue('');
    expect(await screen.findByText(subject)).toBeInTheDocument();
  });

  it('opens with the members who wait for a reply when a link asks for them', async () => {
    const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => (
      path === '/api/ask-mod/settings' ? makeSettingsResponse() : makeInquiriesResponse(SAMPLE_INQUIRIES)
    ));
    renderAskAMod({ address: '/ask-a-mod?show=awaiting_staff' });
    expect(await screen.findByText(SAMPLE_INQUIRIES[0].subject)).toBeInTheDocument();
    const lists = fetch.mock.calls.map(([path]) => path).filter((path) => path.includes('/inquiries?'));
    expect(lists).not.toHaveLength(0);
    for (const path of lists) expect(path).toContain('status=awaiting_staff');
  });

  it('retries failed settings and keeps only edited fields across refresh and tab changes', async () => {
    const user = userEvent.setup();
    const onDirtyChange = vi.fn();
    let latest = null;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/ask-mod/settings') {
        if (!latest) throw new Error('Settings unavailable');
        return latest;
      }
      return makeInquiriesResponse([]);
    });

    renderAskAMod({ onDirtyChange });
    await user.click(screen.getByRole('tab', { name: /Settings & Panel/ }));
    expect(await screen.findByRole('alert')).toHaveTextContent(/Settings unavailable/);
    expect(screen.queryByText(/Loading Ask a Mod settings/)).toBeNull();
    latest = makeSettingsResponse();
    await user.click(screen.getByRole('button', { name: 'Retry settings' }));
    const note = await screen.findByLabelText(/Custom Welcome Note/);
    await user.clear(note);
    await user.type(note, 'Local draft');
    expect(onDirtyChange).toHaveBeenLastCalledWith(true);
    await user.click(screen.getByRole('tab', { name: /Active Threads/ }));
    latest = makeSettingsResponse({ welcome_message: 'Remote change', max_open_per_user: 4 });
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    await user.click(screen.getByRole('tab', { name: /Settings & Panel \(unsaved\)/ }));
    expect(screen.getByLabelText(/Custom Welcome Note/)).toHaveValue('Local draft');
    expect(screen.getByLabelText(/Max Open Threads/)).toHaveValue(4);
    await user.click(screen.getByRole('button', { name: 'Discard changes' }));
    expect(screen.getByLabelText(/Custom Welcome Note/)).toHaveValue('Remote change');
    expect(onDirtyChange).toHaveBeenLastCalledWith(false);
  });

  it('withholds erased thread content and the actions that can no longer be used', async () => {
    const user = userEvent.setup();
    const inquiry = { ...SAMPLE_INQUIRIES[0], author_id: '0', status: 'closed', internal_note: 'Old note' };
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/ask-mod/settings') return makeSettingsResponse();
      if (path.endsWith('/inquiries/101')) {
        return { inquiry, messages: [{ id: 1, content: 'Old content' }] };
      }
      return makeInquiriesResponse(path.includes('closed_all') ? [inquiry] : []);
    });

    renderAskAMod();
    await user.click(screen.getByRole('tab', { name: /Archive/ }));
    await user.click(await screen.findByRole('button', { name: 'Erased thread' }));
    const dialog = await screen.findByRole('dialog');
    expect(dialog).toHaveTextContent(/cannot be reopened/);
    expect(dialog).not.toHaveTextContent(/Old content|Old note|Reopen Thread|Save Internal Note/);
    expect(screen.queryByText(inquiry.subject)).toBeNull();
    expect(screen.queryByText(inquiry.author_name)).toBeNull();
    expect(screen.queryByRole('link', { name: /Discord/ })).toBeNull();
  });
});

describe('AskAMod SLA Breach Reminders UI', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it.each([
    ['sent', /SLA alert sent/i],
    ['failed', /SLA alert delivery failed/i],
    ['unconfirmed', /SLA alert delivery unconfirmed/i],
  ])('shows overdue badges and reports the %s delivery state', async (status, deliveryText) => {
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
          inquiry: {
            ...SAMPLE_INQUIRIES[0],
            sla_delivery_status: status,
            sla_reminded_at: status === 'sent' ? SAMPLE_INQUIRIES[0].sla_reminded_at : null,
          },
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

    await user.click(screen.getByText('Overdue unclaimed event rule question'));
    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('Over SLA')).toBeInTheDocument();
    expect(within(dialog).getByText(deliveryText)).toBeInTheDocument();
    if (status !== 'sent') {
      expect(within(dialog).queryByText(/SLA alert sent/i)).not.toBeInTheDocument();
    }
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

describe('Ask a Mod transcript and reply privacy', () => {
  afterEach(() => { vi.restoreAllMocks(); });

  it('hides deleted content and retries an unconfirmed draft with the original request ID', async () => {
    const user = userEvent.setup();
    const attempts = [];
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
      if (path === '/api/ask-mod/settings') return makeSettingsResponse();
      if (path.startsWith('/api/ask-mod/inquiries?')) return makeInquiriesResponse(SAMPLE_INQUIRIES);
      if (path === '/api/ask-mod/inquiries/101') {
        return {
          inquiry: SAMPLE_INQUIRIES[0],
          messages: [{
            id: 2,
            author_name: 'Deleted contributor',
            content: 'Deleted original text',
            attachments: [{ filename: 'private.txt', url: 'https://example.invalid/private.txt' }],
            deleted_at: '2026-12-09T10:01:00Z',
            created_at: '2026-12-09T10:00:00Z',
          }],
          messages_total: 1,
          total_count: 1,
          offset: 0,
        };
      }
      if (path === '/api/ask-mod/inquiries/101/reply') {
        attempts.push(JSON.parse(options.body));
        if (attempts.length === 1) throw new Error('Lost response');
        return { transcript_pending: true, discord_message_id: '123456789012345678' };
      }
      throw new Error('Unexpected route');
    });

    renderAskAMod();
    await user.click(await screen.findByText(SAMPLE_INQUIRIES[0].subject));
    const dialog = within(await screen.findByRole('dialog'));
    expect(dialog.getByText(/deleted in Discord/i)).toBeInTheDocument();
    expect(dialog.queryByText('Deleted original text')).not.toBeInTheDocument();
    expect(dialog.queryByText('Deleted contributor')).not.toBeInTheDocument();
    expect(dialog.queryByRole('link', { name: 'private.txt' })).not.toBeInTheDocument();
    const input = dialog.getByLabelText('Reply into Private Discord Thread');
    const send = dialog.getByRole('button', { name: 'Send Reply to Thread' });
    await user.type(input, 'Thanks for letting us know.');
    await user.click(send);
    expect(await screen.findByText(/Delivery is unconfirmed/)).toBeInTheDocument();
    expect(input).toHaveValue('Thanks for letting us know.');
    await user.click(send);
    expect(await screen.findByText(/Posted to Discord.*Do not resend/)).toBeInTheDocument();
    expect(attempts).toHaveLength(2);
    expect(attempts[0].request_id).toMatch(/^[0-9a-f]{32}$/);
    expect(attempts[1]).toEqual(attempts[0]);
    expect(input).toHaveValue('');
    await user.type(input, 'A new reply.');
    await user.click(send);
    expect(attempts[2].request_id).not.toEqual(attempts[1].request_id);
  });
});
