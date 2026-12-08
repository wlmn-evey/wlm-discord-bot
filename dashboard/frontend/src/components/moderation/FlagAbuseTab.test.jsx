import React from 'react';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { PreferencesProvider } from '../../context/PreferencesProvider';
import { ToastProvider } from '../../context/ToastProvider';
import { FlagAbuseTab } from './FlagAbuseTab';
import { ResolveFlagModal } from './ModerationModals';

const apiFetchMock = vi.fn();

vi.mock('../../api', () => ({
  apiFetch: (...args) => apiFetchMock(...args),
  isAbortError: (err) => Boolean(err && err.name === 'AbortError'),
}));

const BASE_SETTINGS = {
  guild_id: '123456789012345678',
  daily_flag_cap: 5,
  velocity_escalation_enabled: true,
  velocity_window_minutes: 10,
  velocity_threshold: 3,
  velocity_distinct_reporters_min: 2,
  velocity_cooldown_minutes: 15,
  repeat_pattern_enabled: true,
  burst_window_minutes: 30,
  burst_threshold: 3,
  cross_channel_window_minutes: 60,
  cross_channel_threshold: 3,
  false_alarm_window_days: 14,
  false_alarm_threshold: 3,
  pattern_alert_cooldown_minutes: 60,
  auto_restrict_enabled: true,
  auto_restrict_false_alarm_threshold: 5,
  auto_restrict_burst_threshold: 5,
  auto_restrict_duration_hours: 24,
  default_manual_restriction_hours: 24,
  dm_on_restriction_change: true,
  updated_at: '2026-12-07T12:00:00Z',
};

const ACTIVE_RESTRICTION = {
  id: 101,
  guild_id: '123456789012345678',
  user_id: '900000000000000001',
  user_name: 'Riley',
  user_avatar_url: null,
  source: 'manual',
  moderator_id: '800000000000000001',
  moderator_name: 'ModAlex',
  reason: 'Repeated non-emergency flags in general chat',
  trigger_summary: null,
  case_id: 42,
  expires_at: '2026-12-08T12:00:00Z',
  is_active: true,
  lifted_at: null,
  lifted_by: null,
  lifted_by_name: null,
  lifted_reason: null,
  restore_notified: false,
  created_at: '2026-12-07T12:00:00Z',
};

const BASE_EVENTS = [
  {
    id: 201,
    guild_id: '123456789012345678',
    event_type: 'channel_velocity_escalation',
    channel_id: '700000000000000001',
    channel_name: '#general',
    user_id: null,
    user_name: null,
    user_avatar_url: null,
    trigger_flag_id: 55,
    window_count: 4,
    distinct_count: 3,
    threshold: 3,
    summary: '4 yellow flags from 3 distinct reporters in 10m.',
    auto_restricted: false,
    created_at: '2026-12-07T11:30:00Z',
  },
  {
    id: 202,
    guild_id: '123456789012345678',
    event_type: 'member_false_alarm_pattern',
    channel_id: '700000000000000001',
    channel_name: '#general',
    user_id: '900000000000000002',
    user_name: 'Casey',
    user_avatar_url: null,
    trigger_flag_id: 56,
    window_count: 3,
    distinct_count: 2,
    threshold: 3,
    summary: '3 false-alarm channel flags in 14 days.',
    auto_restricted: false,
    created_at: '2026-12-07T11:45:00Z',
  },
  {
    id: 203,
    guild_id: '123456789012345678',
    event_type: 'member_burst_pattern',
    channel_id: '700000000000000001',
    channel_name: '#general',
    user_id: null,
    user_name: null,
    user_avatar_url: null,
    trigger_flag_id: 57,
    window_count: 4,
    distinct_count: 1,
    threshold: 3,
    summary: '[redacted]',
    auto_restricted: false,
    created_at: '2026-12-07T11:50:00Z',
  },
];

function renderWithProviders(ui) {
  return render(
    <PreferencesProvider>
      <ToastProvider>{ui}</ToastProvider>
    </PreferencesProvider>
  );
}

describe('FlagAbuseTab & ResolveFlagModal', () => {
  beforeEach(() => {
    apiFetchMock.mockReset();
    apiFetchMock.mockImplementation(async (url, opts = {}) => {
      if (url === '/api/flags/abuse/settings' && (!opts.method || opts.method === 'GET')) {
        return { ...BASE_SETTINGS };
      }
      if (url === '/api/flags/abuse/settings' && opts.method === 'PUT') {
        return { ...BASE_SETTINGS, ...JSON.parse(opts.body) };
      }
      if (url.startsWith('/api/flags/abuse/restrictions?')) {
        return {
          active_count: 1,
          total_count: 1,
          limit: 50,
          offset: 0,
          restrictions: [ACTIVE_RESTRICTION],
        };
      }
      if (url === '/api/flags/abuse/restrictions' && opts.method === 'POST') {
        const body = JSON.parse(opts.body);
        return {
          restriction: {
            ...ACTIVE_RESTRICTION,
            id: 102,
            user_id: body.user_id,
            user_name: `User ${body.user_id}`,
            reason: body.reason,
          },
          dm_sent: Boolean(body.dm_user),
          active_count: 2,
        };
      }
      if (url.startsWith('/api/flags/abuse/restrictions/') && opts.method === 'DELETE') {
        return {
          lifted: true,
          restriction: { ...ACTIVE_RESTRICTION, is_active: false },
          dm_sent: true,
          active_count: 0,
        };
      }
      if (url.startsWith('/api/flags/abuse/events?')) {
        const parsed = new URL(url, 'http://localhost');
        const filterType = parsed.searchParams.get('event_type');
        const filtered = filterType
          ? BASE_EVENTS.filter((e) => e.event_type === filterType)
          : BASE_EVENTS;
        return {
          total_count: filtered.length,
          limit: 50,
          offset: 0,
          events: filtered,
        };
      }
      if (url.startsWith('/api/members?')) {
        return { members: [] };
      }
      throw new Error(`Unexpected apiFetch call: ${url}`);
    });
  });

  it('shows read-only policy banner and disables threshold controls for non-admin moderators', async () => {
    renderWithProviders(
      <FlagAbuseTab
        user={{ capabilities: { is_admin: false, is_moderator: true } }}
        onOpenDossier={vi.fn()}
        onRestrictionsChanged={vi.fn()}
      />
    );

    expect(
      await screen.findByText(/only server administrators can modify safety flag abuse thresholds/i)
    ).toBeInTheDocument();

    const dailyCapInput = screen.getByLabelText(/daily member flag cap/i);
    expect(dailyCapInput).toBeDisabled();
    expect(screen.queryByRole('button', { name: /save policy/i })).not.toBeInTheDocument();
  });

  it('lets administrators edit and save policy thresholds via PUT /api/flags/abuse/settings', async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <FlagAbuseTab
        user={{ capabilities: { is_admin: true, is_moderator: true } }}
        onOpenDossier={vi.fn()}
        onRestrictionsChanged={vi.fn()}
      />
    );

    const dailyCapInput = await screen.findByLabelText(/daily member flag cap/i);
    expect(dailyCapInput).not.toBeDisabled();

    await user.clear(dailyCapInput);
    await user.type(dailyCapInput, '9');
    await user.click(screen.getByRole('button', { name: /save policy/i }));

    await waitFor(() => {
      expect(apiFetchMock).toHaveBeenCalledWith(
        '/api/flags/abuse/settings',
        expect.objectContaining({
          method: 'PUT',
        })
      );
    });

    const putCall = apiFetchMock.mock.calls.find(
      ([url, opts]) => url === '/api/flags/abuse/settings' && opts?.method === 'PUT'
    );
    expect(JSON.parse(putCall[1].body).daily_flag_cap).toBe(9);
  });

  it('supports imposing a manual restriction and lifting an active restriction early', async () => {
    const user = userEvent.setup();
    const onRestrictionsChanged = vi.fn();

    renderWithProviders(
      <FlagAbuseTab
        user={{ capabilities: { is_admin: true, is_moderator: true } }}
        onOpenDossier={vi.fn()}
        onRestrictionsChanged={onRestrictionsChanged}
      />
    );

    // Wait for initial active restriction row to render
    expect(await screen.findByText('Riley')).toBeInTheDocument();
    expect(onRestrictionsChanged).toHaveBeenCalledWith(1);

    // 1. Impose restriction flow via modal
    await user.click(screen.getByRole('button', { name: /restrict member/i }));
    const dialog = await screen.findByRole('dialog');
    await user.type(
      within(dialog).getByLabelText(/member or discord user id/i),
      '900000000000000099'
    );
    await user.click(within(dialog).getByRole('button', { name: '72h' }));
    await user.type(
      within(dialog).getByLabelText(/member-facing reason/i),
      'Repeated false alerts across multiple channels'
    );
    await user.click(within(dialog).getByRole('button', { name: /apply restriction/i }));

    await waitFor(() => {
      expect(apiFetchMock).toHaveBeenCalledWith(
        '/api/flags/abuse/restrictions',
        expect.objectContaining({ method: 'POST' })
      );
    });
    const postCall = apiFetchMock.mock.calls.find(
      ([url, opts]) => url === '/api/flags/abuse/restrictions' && opts?.method === 'POST'
    );
    expect(JSON.parse(postCall[1].body)).toEqual({
      user_id: '900000000000000099',
      duration_hours: 72,
      reason: 'Repeated false alerts across multiple channels',
      dm_user: true,
    });

    // 2. Lift early flow via ConfirmDialog
    await user.click(screen.getByRole('button', { name: /lift early/i }));
    const liftDialog = await screen.findByRole('dialog');
    await user.type(within(liftDialog).getByLabelText(/reason \(optional\)/i), 'Checked in');
    await user.click(within(liftDialog).getByRole('button', { name: /lift restriction/i }));

    await waitFor(() => {
      expect(apiFetchMock).toHaveBeenCalledWith(
        '/api/flags/abuse/restrictions/900000000000000001',
        expect.objectContaining({ method: 'DELETE' })
      );
    });
    expect(onRestrictionsChanged).toHaveBeenCalledWith(0);
  });

  it('renders anonymous reporters for velocity escalations, supports event filtering, and opens dossier', async () => {
    const user = userEvent.setup();
    const onOpenDossier = vi.fn();

    renderWithProviders(
      <FlagAbuseTab
        user={{ capabilities: { is_admin: false, is_moderator: true } }}
        onOpenDossier={onOpenDossier}
        onRestrictionsChanged={vi.fn()}
      />
    );

    expect(await screen.findByText('Anonymous reporters')).toBeInTheDocument();
    expect(screen.getByText('Anonymized member')).toBeInTheDocument();
    // Only Casey (non-velocity with non-null user_id) renders a Restrict row action button
    const restrictRowButtons = screen.getAllByRole('button', { name: 'Restrict' });
    expect(restrictRowButtons).toHaveLength(1);
    const caseyBtn = screen.getByRole('button', { name: 'Casey' });
    await user.click(caseyBtn);
    expect(onOpenDossier).toHaveBeenCalledWith('900000000000000002', 'Casey');

    // Filter to velocity escalations only
    const select = screen.getByLabelText(/filter abuse signal type/i);
    await user.selectOptions(select, 'channel_velocity_escalation');

    await waitFor(() => {
      expect(apiFetchMock).toHaveBeenCalledWith(
        expect.stringContaining('event_type=channel_velocity_escalation'),
        expect.objectContaining({ signal: expect.any(AbortSignal) })
      );
    });
    expect(screen.getByText('Anonymous reporters')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Casey' })).not.toBeInTheDocument();
  });

  it('displays distinct_count on cross-channel events, paginates restrictions and events, and preserves dirty settings across refreshTick', async () => {
    const user = userEvent.setup();
    apiFetchMock.mockImplementation(async (url, opts = {}) => {
      if (url === '/api/flags/abuse/settings' && (!opts.method || opts.method === 'GET')) {
        return { ...BASE_SETTINGS };
      }
      if (url.startsWith('/api/flags/abuse/restrictions?')) {
        const parsed = new URL(url, 'http://localhost');
        const offset = Number(parsed.searchParams.get('offset') || 0);
        return {
          active_count: 60,
          total_count: 60,
          limit: 50,
          offset,
          restrictions: [
            {
              ...ACTIVE_RESTRICTION,
              id: offset === 0 ? 101 : 151,
              user_name: offset === 0 ? 'Riley Page 1' : 'Jordan Page 2',
            },
          ],
        };
      }
      if (url.startsWith('/api/flags/abuse/events?')) {
        const parsed = new URL(url, 'http://localhost');
        const offset = Number(parsed.searchParams.get('offset') || 0);
        return {
          total_count: 75,
          limit: 50,
          offset,
          events: [
            {
              id: offset === 0 ? 301 : 351,
              guild_id: '123456789012345678',
              event_type: 'member_cross_channel_pattern',
              channel_id: null,
              channel_name: null,
              user_id: '900000000000000005',
              user_name: offset === 0 ? 'CrossModMember' : 'PageTwoMember',
              user_avatar_url: null,
              trigger_flag_id: 70,
              window_count: 9,
              distinct_count: 4,
              threshold: 3,
              summary: 'Flagged across 4 distinct channels in 60m.',
              auto_restricted: false,
              created_at: '2026-12-07T11:55:00Z',
            },
          ],
        };
      }
      if (url.startsWith('/api/members?')) {
        return {
          members: [
            {
              id: '900000000000000088',
              display_name: 'Autocomplete Alex',
              username: 'autoalex',
              avatar_url: null,
            },
          ],
        };
      }
      throw new Error(`Unexpected apiFetch call: ${url}`);
    });

    const { rerender } = renderWithProviders(
      <FlagAbuseTab
        user={{ capabilities: { is_admin: true, is_moderator: true } }}
        onOpenDossier={vi.fn()}
        onRestrictionsChanged={vi.fn()}
        refreshTick={0}
      />
    );

    // Cross-channel event renders distinct_count (4 / 3 ch threshold), not window_count (9)
    expect(await screen.findByText('4 / 3 ch threshold')).toBeInTheDocument();
    expect(screen.queryByText('9 / 3 threshold')).not.toBeInTheDocument();

    // Paginate restrictions to offset=50
    const restrictionsNav = screen.getByRole('navigation', { name: 'Restrictions pagination' });
    expect(within(restrictionsNav).getByText('Showing 1 to 50 of 60')).toBeInTheDocument();
    await user.click(within(restrictionsNav).getByRole('button', { name: 'Next' }));
    expect(await screen.findByText('Jordan Page 2')).toBeInTheDocument();
    expect(apiFetchMock).toHaveBeenCalledWith(
      expect.stringContaining('/api/flags/abuse/restrictions?status=active&limit=50&offset=50'),
      expect.objectContaining({ signal: expect.any(AbortSignal) })
    );

    // Paginate events to offset=50
    const eventsNav = screen.getByRole('navigation', { name: 'Abuse signals pagination' });
    await user.click(within(eventsNav).getByRole('button', { name: 'Next' }));
    expect(await screen.findByText('PageTwoMember')).toBeInTheDocument();
    expect(apiFetchMock).toHaveBeenCalledWith(
      expect.stringContaining('/api/flags/abuse/events?limit=50&offset=50'),
      expect.objectContaining({ signal: expect.any(AbortSignal) })
    );

    // Dirty settings edit is preserved across background refreshTick
    const dailyCapInput = screen.getByLabelText(/daily member flag cap/i);
    await user.clear(dailyCapInput);
    await user.type(dailyCapInput, '12');
    expect(dailyCapInput).toHaveValue(12);

    rerender(
      <PreferencesProvider>
        <ToastProvider>
          <FlagAbuseTab
            user={{ capabilities: { is_admin: true, is_moderator: true } }}
            onOpenDossier={vi.fn()}
            onRestrictionsChanged={vi.fn()}
            refreshTick={1}
          />
        </ToastProvider>
      </PreferencesProvider>
    );

    await waitFor(() => {
      const settingsCalls = apiFetchMock.mock.calls.filter(
        ([u, o]) => u === '/api/flags/abuse/settings' && (!o?.method || o.method === 'GET')
      );
      expect(settingsCalls.length).toBeGreaterThanOrEqual(2);
    });
    expect(screen.getByLabelText(/daily member flag cap/i)).toHaveValue(12);

    // Restrict modal disables confirm on invalid duration or short reason and supports autocomplete
    await user.click(screen.getByRole('button', { name: /restrict member/i }));
    const dialog = await screen.findByRole('dialog');
    await user.type(within(dialog).getByLabelText(/member or discord user id/i), 'autoalex');
    const matchBtn = await within(dialog).findByRole('button', { name: /Autocomplete Alex/i });
    await user.click(matchBtn);

    const hoursInput = within(dialog).getByLabelText(/duration \(1 to 720 hours\)/i);
    await user.clear(hoursInput);
    await user.type(hoursInput, '999');
    await user.type(within(dialog).getByLabelText(/member-facing reason/i), 'hi');
    expect(within(dialog).getByRole('button', { name: /apply restriction/i })).toBeDisabled();
  });

  it('ResolveFlagModal provides accessible Outcome buttons, channel-flag hint, and submits outcome', async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();

    renderWithProviders(
      <ResolveFlagModal
        flag={{ id: 88, user_id: null, warning_type: 'yellow' }}
        busy={false}
        onSubmit={onSubmit}
        onCancel={vi.fn()}
      />
    );

    const addressedBtn = screen.getByRole('button', { name: 'Addressed' });
    const falseAlarmBtn = screen.getByRole('button', { name: 'False Alarm' });
    const escalatedBtn = screen.getByRole('button', { name: 'Escalated' });

    expect(addressedBtn).toHaveAttribute('aria-pressed', 'true');
    expect(falseAlarmBtn).toHaveAttribute('aria-pressed', 'false');
    expect(escalatedBtn).toHaveAttribute('aria-pressed', 'false');
    expect(
      screen.getByText(/counts toward repeat false-alarm detection/i)
    ).toBeInTheDocument();

    await user.click(falseAlarmBtn);
    expect(falseAlarmBtn).toHaveAttribute('aria-pressed', 'true');
    expect(addressedBtn).toHaveAttribute('aria-pressed', 'false');

    await user.type(screen.getByLabelText(/resolution note/i), 'Everything looked calm');
    await user.click(screen.getByRole('button', { name: /mark resolved/i }));

    expect(onSubmit).toHaveBeenCalledWith(88, 'Everything looked calm', 'false_alarm');
  });
});
