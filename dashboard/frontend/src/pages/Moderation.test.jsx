import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { DossierContext } from '../context/DossierContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import Moderation from './Moderation';
import { handleSupportingSandboxRoute } from '../sandbox/sandboxSupportingRoutes';
import CaseDetailModal from '../components/moderation/CaseDetailModal';
import { AppealsQueueTab } from '../components/moderation/ModerationExtendedTabs';

const CURRENT_MOD_ID = '800000000000000001';

const SAMPLE_FLAGS = [
  {
    id: 11,
    warning_type: 'yellow',
    user_id: CURRENT_MOD_ID,
    user_name: 'SelfMod',
    channel_id: '7001',
    channel_name: '#general',
    reason: 'Self-targeted warning should be locked for this moderator',
    moderator_name: 'AdminLead',
    is_active: true,
    created_at: '2026-12-07T10:00:00Z',
  },
  {
    id: 12,
    warning_type: 'red',
    user_id: '900000000000000099',
    user_name: 'MemberKai',
    channel_id: '7001',
    channel_name: '#general',
    reason: 'Repeated spam links in general chat',
    moderator_name: 'SelfMod',
    is_active: true,
    created_at: '2026-12-07T11:00:00Z',
  },
];

const SAMPLE_APPEAL = {
  id: 501,
  case_id: 901,
  action: 'timeout',
  appellant_id: '900000000000000099',
  appellant_name: 'MemberKai',
  original_moderator_id: '800000000000000002',
  original_moderator_name: 'OtherMod',
  reason: 'I misunderstood the topic guideline and deleted the post.',
  status: 'pending',
  result: 'waiting',
  cannot: { turn_down: null, accept: null, lift: null },
  timeout_at: '2026-12-09T11:00:00Z',
};

const BASE_ABUSE_SETTINGS = {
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
};

function renderModeration({
  initialEntry = '/g/100/moderation',
  user = {
    id: CURRENT_MOD_ID,
    user_id: CURRENT_MOD_ID,
    capabilities: { is_admin: true, is_moderator: true },
  },
} = {}) {
  return render(
    <MemoryRouter initialEntries={[initialEntry]}>
      <PreferencesProvider>
        <ToastProvider>
          <DossierContext.Provider
            value={{
              target: null,
              refreshTick: 0,
              openDossier: vi.fn(),
              closeDossier: vi.fn(),
              notifyMutation: vi.fn(),
            }}
          >
            <GuildMetadataContext.Provider
              value={{
                guildId: '100',
                textChannels: [{ id: '7001', name: 'general' }],
                roles: [{ id: '1', name: 'Member' }],
                getRole: vi.fn(),
                refreshMetadata: vi.fn(),
              }}
            >
              <Moderation user={user} />
            </GuildMetadataContext.Provider>
          </DossierContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('Moderation page, CaseDetailModal, and AppealsQueueTab', () => {
  let fetchSpy;

  beforeEach(() => {
    fetchSpy = vi.spyOn(api, 'apiFetch').mockImplementation(async (url) => {
      if (url.startsWith('/api/flags?')) {
        return {
          warnings: SAMPLE_FLAGS,
          active_count: 2,
          total_count: 2,
        };
      }
      if (url === '/api/flags/abuse/settings') {
        return { ...BASE_ABUSE_SETTINGS };
      }
      if (url.startsWith('/api/flags/abuse/restrictions?')) {
        return {
          active_count: 2,
          total_count: 0,
          limit: 50,
          offset: 0,
          restrictions: [],
        };
      }
      if (url.startsWith('/api/flags/abuse/events?')) {
        return {
          total_count: 0,
          limit: 50,
          offset: 0,
          events: [],
        };
      }
      if (url === '/api/moderation/locks') {
        return { locks: [] };
      }
      if (url.startsWith('/api/moderation/appeals?')) {
        return { appeals: [SAMPLE_APPEAL], total: 1 };
      }
      if (url === '/api/moderation/temp-bans') {
        return { temp_bans: [] };
      }
      if (url.startsWith('/api/moderation/logs?')) {
        return { logs: [], total_count: 0, available_actions: ['warn_yellow', 'purge'] };
      }
      if (url === '/api/moderation/templates') {
        return { templates: [] };
      }
      if (url.startsWith('/api/members?')) {
        return { members: [] };
      }
      if (url.startsWith('/api/moderation/bans')) {
        return { bot_connected: true, can_unban: true, bans: [] };
      }
      throw new Error(`Unexpected apiFetch in Moderation.test: ${url}`);
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('opens with the flags on channels when a link asks for them', async () => {
    renderModeration({ initialEntry: '/g/100/moderation?scope=channel' });
    expect(await screen.findByLabelText('Filter by scope')).toHaveValue('channel');
    const lists = fetchSpy.mock.calls.map(([path]) => path).filter((path) => path.startsWith('/api/flags?'));
    expect(lists).not.toHaveLength(0);
    for (const path of lists) expect(path).toContain('scope=channel');
  });

  it('recovers an incomplete policy and saves the full practice policy across tab changes', async () => {
    const user = userEvent.setup();
    const state = { modules: {} };
    let partial = true;
    fetchSpy.mockImplementation(async (url, options = {}) => {
      const { pathname, searchParams } = new URL(url, 'https://test.invalid');
      if (pathname === '/api/flags/abuse/settings' && partial) return { enabled: true };
      const result = handleSupportingSandboxRoute(state, {
        pathname, searchParams,
        method: options.method || 'GET',
        body: options.body ? JSON.parse(options.body) : null,
      });
      if (!result.handled) throw new Error('Unexpected practice route');
      return result.data;
    });

    renderModeration({ initialEntry: '/g/100/moderation?tab=flag_controls' });
    expect(await screen.findByRole('alert')).toHaveTextContent(/Some flag policy settings are missing/);
    expect(screen.queryByRole('button', { name: 'Save Policy' })).toBeNull();
    partial = false;
    await user.click(screen.getByRole('button', { name: 'Reload policy' }));
    const cap = await screen.findByLabelText(/Daily Member Flag Cap/);
    expect(cap).toHaveValue(5);
    await user.clear(cap);
    await user.type(cap, '9');
    await user.click(screen.getByRole('button', { name: 'Save Policy' }));
    expect(state.modules.flagPolicy).toMatchObject({ daily_flag_cap: 9, velocity_window_minutes: 10 });
    await user.click(screen.getByRole('tab', { name: /Queue & Warnings/ }));
    await user.click(screen.getByRole('tab', { name: /Flag Controls/ }));
    expect(await screen.findByLabelText(/Daily Member Flag Cap/)).toHaveValue(9);
    expect(screen.getByText('Queue clear')).toBeInTheDocument();
  });

  it('keeps deep-linked channel locks unavailable until a successful retry', async () => {
    const user = userEvent.setup();
    const backend = fetchSpy.getMockImplementation();
    let fail = true;
    fetchSpy.mockImplementation(async (url, options) => {
      if (url === '/api/moderation/locks' && fail) throw new Error('Discord unavailable');
      return backend(url, options);
    });

    renderModeration({ initialEntry: '/g/100/moderation?tab=locks' });
    const summary = within(screen.getByLabelText('Moderation queue summary'));
    const locks = summary.getByRole('button', { name: /Locked Channels/ });
    expect(locks).toHaveAttribute('aria-pressed', 'true');
    expect(locks).not.toHaveTextContent(/All open/);
    expect(await screen.findByRole('alert')).toHaveTextContent(/Could not load channel locks/);
    expect(locks).toHaveTextContent(/Unavailable/);
    expect(screen.queryByText(/No channels are locked/)).toBeNull();
    fail = false;
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByText(/No channels are locked/)).toBeInTheDocument();
    expect(locks).toHaveTextContent(/All open/);
  });

  it('discards stale flag results while filtering and retries the same search on failure', async () => {
    const user = userEvent.setup();
    const backend = fetchSpy.getMockImplementation();
    let fail = true;
    fetchSpy.mockImplementation(async (url, options) => {
      if (url.startsWith('/api/flags?') && url.includes('q=other')) {
        if (fail) throw new Error('Search unavailable');
        return { warnings: [], active_count: 2, total_count: 0 };
      }
      return backend(url, options);
    });

    renderModeration();
    const reason = SAMPLE_FLAGS[1].reason;
    expect(await screen.findByText(reason)).toBeInTheDocument();
    await user.type(screen.getByLabelText(/Search flag reasons/), 'other');
    expect(screen.queryByText(reason)).toBeNull();
    expect(await screen.findByRole('alert')).toHaveTextContent(/Search unavailable/);
    expect(screen.queryByText(/Queue clear/)).toBeNull();
    fail = false;
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByText(/No flags or warnings match/)).toBeInTheDocument();
    expect(screen.getByLabelText(/Search flag reasons/)).toHaveValue('other');
    expect(screen.getByText(/Needs review/)).toBeInTheDocument();
  });

  it('renders eyebrow-free header, 5 grouped tabs with roving Arrow/Home/End keyboard navigation, Flag Restrictions KPI, and FlagAbuseTab', async () => {
    const user = userEvent.setup();
    const { container } = renderModeration();

    expect(
      await screen.findByRole('heading', { name: 'Flags & Moderation', level: 1 })
    ).toBeInTheDocument();
    expect(screen.queryByText(/STAFF OPERATIONS/i)).not.toBeInTheDocument();
    expect(container.textContent).not.toMatch(/[\u2013\u2014]/);

    // Summary strip includes Flag Restrictions KPI cell
    const summary = screen.getByLabelText('Moderation queue summary');
    expect(within(summary).getByRole('button', { name: /Flag Restrictions/i })).toBeInTheDocument();
    await waitFor(() => {
      expect(within(summary).getByText('Active pauses')).toBeInTheDocument();
    });

    // Primary tablist has 5 clean grouped tabs
    const primaryTablist = screen.getByRole('tablist', { name: 'Moderation sections' });
    const primaryTabs = within(primaryTablist).getAllByRole('tab');
    expect(primaryTabs).toHaveLength(5);
    expect(primaryTabs[0]).toHaveAttribute('aria-selected', 'true');
    expect(primaryTabs[0]).toHaveAttribute('tabIndex', '0');
    expect(primaryTabs[1]).toHaveAttribute('tabIndex', '-1');

    // Keyboard roving navigation: ArrowRight -> Appeals, End -> Lookup & Templates, Home -> Flags & Warnings
    primaryTabs[0].focus();
    await user.keyboard('{ArrowRight}');
    await waitFor(() => {
      expect(primaryTabs[1]).toHaveAttribute('aria-selected', 'true');
      expect(primaryTabs[1]).toHaveFocus();
    });

    await user.keyboard('{End}');
    await waitFor(() => {
      expect(primaryTabs[4]).toHaveAttribute('aria-selected', 'true');
      expect(primaryTabs[4]).toHaveFocus();
    });

    await user.keyboard('{ArrowLeft}');
    await waitFor(() => {
      expect(primaryTabs[3]).toHaveAttribute('aria-selected', 'true');
      expect(primaryTabs[3]).toHaveFocus();
    });

    await user.keyboard('{Home}');
    await waitFor(() => {
      expect(primaryTabs[0]).toHaveAttribute('aria-selected', 'true');
      expect(primaryTabs[0]).toHaveFocus();
    });

    // Sub-tablist roving navigation switches cleanly to Flag Controls and renders FlagAbuseTab
    const subTablist = screen.getByRole('tablist', { name: 'Flags & Warnings views' });
    const subTabs = within(subTablist).getAllByRole('tab');
    expect(subTabs).toHaveLength(2);
    subTabs[0].focus();
    await user.keyboard('{ArrowRight}');

    expect(
      await screen.findByRole('heading', { name: /Active & Historical Flag Restrictions/i })
    ).toBeInTheDocument();
    expect(subTabs[1]).toHaveAttribute('aria-selected', 'true');
  });

  it('gates Resolve and Delete buttons with Self-Locked badge on the moderator own warning', async () => {
    renderModeration();

    expect(
      await screen.findByText('Self-targeted warning should be locked for this moderator')
    ).toBeInTheDocument();

    const selfBadge = screen.getByText('Self-Locked');
    expect(selfBadge).toBeInTheDocument();

    // Flag #11 belongs to CURRENT_MOD_ID -> Resolve & Delete disabled
    const deleteSelfBtn = screen.getByRole('button', { name: 'Delete flag #11' });
    expect(deleteSelfBtn).toBeDisabled();
    const resolveButtons = screen.getAllByRole('button', { name: /^Resolve$/i });
    expect(resolveButtons[0]).toBeDisabled();

    // Flag #12 belongs to MemberKai -> Resolve & Delete enabled
    const deleteOtherBtn = screen.getByRole('button', { name: 'Delete flag #12' });
    expect(deleteOtherBtn).toBeEnabled();
    expect(resolveButtons[1]).toBeEnabled();
  });

  it('hides Void Case (/modundo) form on non-voidable operational logs and renders it on disciplinary cases', async () => {
    const user = userEvent.setup();

    fetchSpy.mockImplementation(async (url) => {
      if (url === '/api/moderation/cases/50') {
        return {
          case: {
            id: 50,
            action: 'purge',
            track: 'conduct',
            severity_weight: 0,
            target_user_name: null,
            moderator_name: 'AdminLead',
            reason: 'Cleared 25 spam messages',
            created_at: '2026-12-07T12:00:00Z',
            voided_at: null,
          },
          comments: [],
          appeal: null,
        };
      }
      if (url === '/api/moderation/cases/51') {
        return {
          case: {
            id: 51,
            action: 'warn_yellow',
            track: 'conduct',
            severity_weight: 1,
            target_user_name: 'MemberKai',
            moderator_name: 'AdminLead',
            reason: 'Off-topic spam',
            created_at: '2026-12-07T12:05:00Z',
            voided_at: null,
          },
          comments: [],
          appeal: null,
        };
      }
      throw new Error(`Unexpected CaseDetailModal fetch: ${url}`);
    });

    const { rerender } = render(
      <PreferencesProvider>
        <ToastProvider>
          <CaseDetailModal caseId={50} onClose={vi.fn()} onUpdated={vi.fn()} />
        </ToastProvider>
      </PreferencesProvider>
    );

    expect(await screen.findByText('Cleared 25 spam messages')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Void Case #50/i })).not.toBeInTheDocument();
    expect(screen.getByText(/cannot be voided via \/modundo/i)).toBeInTheDocument();

    // Switching to disciplinary warn_yellow case shows Void Case form
    rerender(
      <PreferencesProvider>
        <ToastProvider>
          <CaseDetailModal caseId={51} onClose={vi.fn()} onUpdated={vi.fn()} />
        </ToastProvider>
      </PreferencesProvider>
    );

    expect(await screen.findByText('Off-topic spam')).toBeInTheDocument();
    const voidBtn = screen.getByRole('button', { name: /Void Case #51/i });
    expect(voidBtn).toBeDisabled();
    await user.type(
      screen.getByPlaceholderText(/Why is this case being voided\?/i),
      'Issued in error'
    );
    expect(voidBtn).toBeEnabled();
  });

  it('traps focus inside the AppealsQueueTab Review Appeal modal and closes on Escape', async () => {
    const user = userEvent.setup();

    render(
      <PreferencesProvider>
        <ToastProvider>
          <AppealsQueueTab
            appealsData={{ appeals: [SAMPLE_APPEAL], total: 1 }}
            statusFilter="pending"
            onStatusFilterChange={vi.fn()}
            onOpenDossier={vi.fn()}
            onInspectCase={vi.fn()}
            onResolved={vi.fn()}
          />
        </ToastProvider>
      </PreferencesProvider>
    );

    const reviewBtn = screen.getByRole('button', { name: 'Review appeal #501' });
    await user.click(reviewBtn);

    const dialog = await screen.findByRole('dialog', { name: /Review Appeal #501/i });
    await waitFor(() => {
      expect(dialog.contains(document.activeElement)).toBe(true);
    });

    // Pressing Escape dismisses the appeal modal
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: /Review Appeal #501/i })).not.toBeInTheDocument();
    });
  });
});
