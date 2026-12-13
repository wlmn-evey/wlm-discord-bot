import React from 'react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { GuildContext } from '../context/GuildContext';
import { GuildProvider } from '../context/GuildProvider';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { GuildMetadataProvider } from '../context/GuildMetadataProvider';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import RehearsalBanner from '../components/rehearsal/RehearsalBanner';
import GoLiveTab from '../components/rehearsal/GoLiveTab';
import ShadowLogTab from '../components/rehearsal/ShadowLogTab';
import SimulatorTab from '../components/rehearsal/SimulatorTab';
import { normalizeReadinessStatus } from '../components/rehearsal/rehearsalUtils';
import { PAGE_GUIDES } from '../guides/pageGuides';
import {
  SANDBOX_GUILD_ID,
  SANDBOX_USER,
  resetSandboxState,
  simulateSandboxDragBotRoleUp,
} from '../sandbox';
import RehearsalStudio from './RehearsalStudio';

function renderSandboxRehearsalStudio(initialUrl = `/g/${SANDBOX_GUILD_ID}/rehearsal`) {
  api.setActiveGuildId(SANDBOX_GUILD_ID);
  return render(
    <MemoryRouter initialEntries={[initialUrl]}>
      <PreferencesProvider>
        <ToastProvider>
          <GuildProvider user={SANDBOX_USER} enabled={false}>
            <GuildMetadataProvider enabled guildId={SANDBOX_GUILD_ID} botOnline>
              <Routes>
                <Route
                  path="/g/:guildId/rehearsal"
                  element={<RehearsalStudio />}
                />
                <Route
                  path="/g/:guildId/configuration"
                  element={<div data-testid="config-route">Configuration</div>}
                />
                <Route
                  path="/g/:guildId"
                  element={<div data-testid="overview-route">Overview</div>}
                />
              </Routes>
            </GuildMetadataProvider>
          </GuildProvider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('RehearsalStudio (Staged Plan, Sweep & Persona Simulator, Shadow Log, Go Live)', () => {
  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    resetSandboxState();
    api.setActiveGuildId(SANDBOX_GUILD_ID);
  });

  afterEach(() => {
    api.setActiveGuildId(null);
  });

  it('renders eyebrow-free header, toggles Rehearsal Mode with unapplied warning, and manages Staged Plan items', async () => {
    const user = userEvent.setup();

    // Pre-stage a role and a channel into the Sandbox Rehearsal Plan
    await api.stageRehearsalAction(
      {
        action_type: 'create_role',
        purpose: 'approval_member',
        setting_key: 'approval_member_role_id',
        payload: { name: 'Verified Crafter', color: 0x2ecc71 },
      },
      SANDBOX_GUILD_ID
    );
    await api.stageRehearsalAction(
      {
        action_type: 'create_channel',
        purpose: 'flag_alert',
        setting_key: 'flag_alert_channel_id',
        payload: { name: 'flag-alerts', kind: 'text', privacy_preset: 'staff_only' },
      },
      SANDBOX_GUILD_ID
    );

    renderSandboxRehearsalStudio();

    expect(await screen.findByRole('heading', { level: 1, name: 'Rehearsal Studio' })).toBeInTheDocument();
    expect(screen.getByText(/Staged Setup Plan \(2\)/i)).toBeInTheDocument();
    // #17: StagedPlanTab renders bare display names next to icons (no duplicate #flag-alerts / @Verified Crafter)
    expect(screen.getByText('Verified Crafter')).toBeInTheDocument();
    expect(screen.getByText('flag-alerts')).toBeInTheDocument();
    expect(screen.queryByText('#flag-alerts')).not.toBeInTheDocument();
    expect(screen.getByText(/@everyone: Deny View Channel/i)).toBeInTheDocument();

    // Both exit controls must explain what stays pending before changing the mode.
    await user.click(screen.getByRole('button', { name: 'Exit Rehearsal' }));
    const exit = await screen.findByRole('dialog', { name: /Turn off Rehearsal Mode/i });
    expect(within(exit).getByText(/2 staged items will stay pending/)).toBeInTheDocument();
    await user.click(within(exit).getByRole('button', { name: 'Keep Rehearsing' }));
    expect((await api.getRehearsalStatus(SANDBOX_GUILD_ID)).rehearsal_mode).toBe(true);
    await user.click(screen.getByRole('button', { name: /Turn Off Rehearsal Mode/i }));
    await user.click(await screen.findByRole('button', { name: 'Turn Off in Sandbox' }));
    const alerts = await screen.findAllByRole('alert');
    expect(
      alerts.some((el) => /still have 2 unapplied staged items/i.test(el.textContent || ''))
    ).toBe(true);

    // Re-enable Rehearsal Mode
    await user.click(screen.getAllByRole('button', { name: /^Enable Rehearsal Mode$/i })[0]);
    expect(await screen.findByText(/Policy simulation active/i)).toBeInTheDocument();

    // Remove a single staged item
    await user.click(screen.getByRole('button', { name: /Remove staged Verified Crafter/i }));
    await waitFor(() => {
      expect(screen.queryByText('Verified Crafter')).not.toBeInTheDocument();
    });
    expect(screen.getByText('flag-alerts')).toBeInTheDocument();

    // Clear all remaining staged items via ConfirmDialog
    await user.click(screen.getByRole('button', { name: /Clear All/i }));
    const dialog = await screen.findByRole('dialog', { name: /Clear all staged rehearsal items/i });
    await user.click(within(dialog).getByRole('button', { name: /Clear Staged Plan/i }));

    expect(await screen.findByText(/No staged items yet/i)).toBeInTheDocument();
  });

  it('runs 2,500-member Sweep Dry-Run policy comparisons and Single-Member Persona & Nickname simulations', async () => {
    const user = userEvent.setup();
    renderSandboxRehearsalStudio(`/g/${SANDBOX_GUILD_ID}/rehearsal?tab=simulator`);

    expect(await screen.findByText(/Server-Wide Sweep Dry-Run \(2,487 Members\)/i)).toBeInTheDocument();
    expect(screen.getByText('Pronoun Enforcement')).toBeInTheDocument();
    expect(screen.getByText('Missed-Join Reconciliation')).toBeInTheDocument();
    expect(screen.getByText('Welcome Wagon')).toBeInTheDocument();

    // Default policy (New joins only) stays within the 5% safety cap
    expect(screen.getAllByText('Within Safety Cap').length).toBeGreaterThanOrEqual(2);

    // Switching to Enforce all (without cutoff) triggers the safety circuit breaker
    await user.click(screen.getByRole('button', { name: 'Enforce all' }));
    expect(await screen.findByText('Circuit Breaker Tripped')).toBeInTheDocument();
    expect(screen.getByText(/exceeds the 5% safety cap/i)).toBeInTheDocument();

    // Enabling Instant Grandfathering Cutoff clears the circuit breaker
    await user.click(screen.getByLabelText(/Include Instant Grandfathering Cutoff/i));
    await waitFor(() => {
      expect(screen.queryByText('Circuit Breaker Tripped')).not.toBeInTheDocument();
    });

    // Expand sample member diffs inside Pronoun Enforcement
    const diffButtons = screen.getAllByRole('button', { name: /Show sample member diffs/i });
    await user.click(diffButtons[0]);
    expect(await screen.findByText(/Alex \(they\/them\)/i)).toBeInTheDocument();

    // Single-Member & Persona Tester: test Nickname edit scenario with pronouns added
    await user.click(screen.getByRole('button', { name: 'Newcomer missing pronouns' }));
    await user.click(screen.getByRole('button', { name: 'Nickname edit' }));

    const nickInput = await screen.findByLabelText(/Simulated New Nickname/i);
    await user.clear(nickInput);
    await user.paste('Casey (they/them)');
    await user.click(screen.getByRole('button', { name: /Test Nickname/i }));

    expect(await screen.findByText('Approved on Nickname Update')).toBeInTheDocument();
    expect(screen.getByText('You are all set!')).toBeInTheDocument();

    // 5-row Command Access table is rendered
    expect(screen.getByText('/profile')).toBeInTheDocument();
    expect(screen.getByText('/roles')).toBeInTheDocument();
    expect(screen.getByText('/ask-a-mod')).toBeInTheDocument();
    expect(screen.getByText('/flag')).toBeInTheDocument();
    expect(screen.getByText('/warn & /timeout')).toBeInTheDocument();

    // Restricted member shows Blocked on /profile while /ask-a-mod stays Allowed
    await user.click(screen.getByRole('button', { name: 'Restricted member' }));
    await user.click(screen.getByRole('button', { name: 'Command access' }));
    expect(await screen.findByText('Restricted Access')).toBeInTheDocument();
  });

  it('filters Shadow Log events, simulates live traffic burst in Sandbox, and clears log via ConfirmDialog', async () => {
    const user = userEvent.setup();
    renderSandboxRehearsalStudio(`/g/${SANDBOX_GUILD_ID}/rehearsal?tab=shadow-log`);

    expect(await screen.findByText('Quiet Observation Shadow Log')).toBeInTheDocument();
    expect(await screen.findByText(/External Invite Shield/i)).toBeInTheDocument();

    // Filter by Automod category
    await user.click(screen.getByRole('button', { name: 'Automod' }));
    await waitFor(() => {
      expect(screen.getByText(/External Invite Shield/i)).toBeInTheDocument();
      expect(screen.queryByText(/Sam \(she\/her\) joined/i)).not.toBeInTheDocument();
    });

    // Reset filter to All and trigger Sandbox Live Traffic burst
    await user.click(screen.getByRole('button', { name: 'All' }));
    await user.click(screen.getByRole('button', { name: /Simulate Live Traffic/i }));
    expect(await screen.findByText(/Repeated Mention Burst/i)).toBeInTheDocument();

    // Clear Shadow Log via ConfirmDialog
    await user.click(screen.getByRole('button', { name: /Clear Log/i }));
    const confirm = await screen.findByRole('dialog', {
      name: /Clear the Quiet Observation Shadow Log/i,
    });
    await user.click(within(confirm).getByRole('button', { name: /Clear Shadow Log/i }));

    expect(await screen.findByText(/No matching shadow events/i)).toBeInTheDocument();
  });

  it('confirms Go Live, applies staged items + instant cutoff, and displays execution ledger', async () => {
    const user = userEvent.setup();

    await api.stageRehearsalAction(
      {
        action_type: 'create_channel',
        purpose: 'flag_alert',
        setting_key: 'flag_alert_channel_id',
        payload: { name: 'flag-alerts', kind: 'text', privacy_preset: 'staff_only' },
      },
      SANDBOX_GUILD_ID
    );

    renderSandboxRehearsalStudio(`/g/${SANDBOX_GUILD_ID}/rehearsal?tab=go-live`);

    expect(await screen.findByText('Go-Live Readiness Checklist')).toBeInTheDocument();
    expect(screen.getByText('Bot Discord permissions')).toBeInTheDocument();
    expect(screen.getByText('Bot role hierarchy')).toBeInTheDocument();
    expect(screen.getByText('flag-alerts')).toBeInTheDocument();

    // Open Go Live ConfirmDialog and confirm
    await user.click(screen.getByRole('button', { name: /Go Live & Apply Plan/i }));
    const dialog = await screen.findByRole('dialog', { name: /Apply Rehearsal Plan in Sandbox/i });
    await user.click(within(dialog).getByRole('button', { name: /Confirm Go Live/i }));

    // Execution ledger renders applied steps and next-step links
    expect(await screen.findByText('Go Live Completed Successfully')).toBeInTheDocument();
    expect(screen.getByText(/Created #flag-alerts with atomic overwrites/i)).toBeInTheDocument();
    expect(screen.getByText(/Grandfathered 2,460 existing members/i)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Open Server Overview/i })).toHaveAttribute(
      'href',
      `/g/${SANDBOX_GUILD_ID}`
    );
  });

  it('provides a calm rehearsal Page Guide with zero em/en dashes and avoids double Sandbox refreshes with RehearsalBanner', async () => {
    expect(PAGE_GUIDES.rehearsal).toBeDefined();
    expect(JSON.stringify(PAGE_GUIDES.rehearsal)).not.toMatch(/[—–]/);

    const statusSpy = vi.spyOn(api, 'getRehearsalStatus');
    api.setActiveGuildId(SANDBOX_GUILD_ID);

    render(
      <MemoryRouter initialEntries={[`/g/${SANDBOX_GUILD_ID}/rehearsal`]}>
        <PreferencesProvider>
          <ToastProvider>
            <GuildProvider user={SANDBOX_USER} enabled={false}>
              <GuildMetadataProvider enabled guildId={SANDBOX_GUILD_ID} botOnline>
                <RehearsalBanner
                  guildId={SANDBOX_GUILD_ID}
                  isSandbox
                  isAdmin
                  currentSubPath="/rehearsal"
                />
                <Routes>
                  <Route path="/g/:guildId/rehearsal" element={<RehearsalStudio />} />
                </Routes>
              </GuildMetadataProvider>
            </GuildProvider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    expect(await screen.findByRole('heading', { level: 1, name: 'Rehearsal Studio' })).toBeInTheDocument();
    // PageGuideLayout renders the Page Guide button now that PAGE_GUIDES.rehearsal exists
    expect(screen.getByRole('button', { name: /Page Guide|How.*Work|Guide/i })).toBeInTheDocument();

    statusSpy.mockClear();
    simulateSandboxDragBotRoleUp();
    await waitFor(() => {
      expect(statusSpy).toHaveBeenCalledTimes(1);
    });
    statusSpy.mockRestore();
  });
});

describe('Rehearsal Studio regression coverage (#2, #4, #9, #10, #11)', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    api.setActiveGuildId(null);
  });

  it('preserves exclusions through refresh, leaves changed actions unchecked and discards stale confirmation', async () => {
    const user = userEvent.setup();
    const role = id => ({ id, display_name: id, action_type: 'create_role', status: 'staged' });
    const view = (actions, warnings = []) => (
      <MemoryRouter>
        <ToastProvider>
          <GuildContext.Provider value={{}}>
            <GuildMetadataContext.Provider value={{}}>
              <GoLiveTab
                guildId="111111111111111111"
                stagedActions={actions}
                rehearsalStatus={{ review_version: 'test', readiness: { preflight_ok: true, circuit_breaker_warnings: warnings } }}
              />
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </MemoryRouter>
    );
    const first = [role('Mentor'), role('Reader')];
    const { rerender } = render(view(first));
    const box = name => screen.getByRole('checkbox', { name });
    await user.click(box(/Mentor/));
    const open = async () => {
      await user.click(screen.getByRole('button', { name: /Go Live & Apply Plan/ }));
      return within(await screen.findByRole('dialog'));
    };
    const dialog = await open();
    expect(dialog.getByText('Skip')).toBeInTheDocument();
    expect(dialog.getByText('Apply')).toBeInTheDocument();
    const next = [role('Newcomer'), ...first.reverse()];
    rerender(view(next));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(box(/Mentor/)).not.toBeChecked();
    expect(box(/Reader/)).toBeChecked();
    expect(box(/Newcomer/)).not.toBeChecked();
    const warning = 'Missed-join reconcile could affect 42 people';
    const changed = [role('Mentor'), { ...role('Reader'), payload: { color: 'green' } }];
    rerender(view(changed, [warning]));
    expect(box(/Reader/)).not.toBeChecked();
    expect(screen.getByText(warning)).toBeInTheDocument();
    expect(screen.queryByText('Ready to review')).toBeNull();
    const review = await open();
    expect(review.getByText(warning)).toBeInTheDocument();
    const confirm = review.getByRole('button', { name: 'Confirm Go Live' });
    expect(confirm).toBeDisabled();
    await user.click(review.getByRole('checkbox', { name: /I reviewed/ }));
    expect(confirm).toBeEnabled();
    rerender(view(changed, ['New warning']));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    const updated = await open();
    expect(updated.getByRole('button', { name: 'Confirm Go Live' })).toBeDisabled();
  });

  it('requires a selection, names the target, and preserves success when a refresh fails', async () => {
    const user = userEvent.setup();
    const execute = vi.spyOn(api, 'executeRehearsalGoLive').mockResolvedValue({
      failed_count: 0, rehearsal_mode: true, setup_completed: false, steps: [],
    });
    render(
      <MemoryRouter>
        <ToastProvider>
          <GuildContext.Provider value={{ refreshGuilds: vi.fn().mockRejectedValue(new Error('Offline')) }}>
            <GuildMetadataContext.Provider value={{ guildName: 'Oakridge Makers' }}>
              <GoLiveTab
                guildId="111111111111111111"
                rehearsalStatus={{
                  review_version: 'current', rehearsal_mode: true, readiness: { preflight_ok: true },
                }}
                stagedActions={[]}
              />
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </MemoryRouter>
    );
    const cutoff = screen.getByRole('checkbox', { name: /Run Instant Grandfathering Cutoff/i });
    await user.click(cutoff);
    await user.click(screen.getByRole('checkbox', { name: /Exit Rehearsal Mode/i }));
    const apply = screen.getByRole('button', { name: /Go Live & Apply Plan/i });
    expect(apply).toBeDisabled();
    expect(screen.getByText(/Choose at least one staged item/i)).toBeInTheDocument();
    await user.click(cutoff);
    await user.click(apply);
    const dialog = await screen.findByRole('dialog');
    expect(dialog).toHaveTextContent(/Oakridge Makers/);
    await user.click(within(dialog).getByRole('button', { name: 'Confirm Go Live' }));
    expect(await screen.findByText('Selected Changes Applied')).toBeInTheDocument();
    expect(screen.getByText('Rehearsal Mode remains active.')).toBeInTheDocument();
    expect(screen.getByText(/Plan applied. Refresh/i)).toBeInTheDocument();
    expect(screen.queryByText('Offline')).toBeNull();
    expect(execute).toHaveBeenCalledTimes(1);
  });

  it('GoLiveTab maps backend "block" readiness status to Blocker and warns in confirm dialog even when runInstantCutoff is checked', async () => {
    const user = userEvent.setup();
    expect(normalizeReadinessStatus('block').key).toBe('blocker');
    expect(normalizeReadinessStatus('block').label).toBe('Blocker');

    const liveGuildId = '111111111111111111';
    const statusWithBlock = {
      rehearsal_mode: true,
      readiness: {
        preflight_ok: false,
        bot_hierarchy_ok: true,
        grandfathered_before: null,
        circuit_breaker_warnings: [],
        checks: [
          {
            key: 'bot_connected',
            label: 'Bot Discord connection',
            status: 'block',
            detail: 'Bot is currently offline.',
          },
        ],
      },
    };

    render(
      <MemoryRouter>
        <ToastProvider>
          <GuildContext.Provider value={{ refreshGuilds: vi.fn() }}>
            <GuildMetadataContext.Provider
              value={{
                guildId: liveGuildId,
                rehearsalMode: true,
                refreshMetadata: vi.fn(),
                setRehearsalModeLocal: vi.fn(),
              }}
            >
              <GoLiveTab
                guildId={liveGuildId}
                isSandbox={false}
                rehearsalStatus={statusWithBlock}
                stagedActions={[]}
                onRefresh={vi.fn()}
              />
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </MemoryRouter>
    );

    expect(screen.getByText('1 blocker')).toBeInTheDocument();
    expect(screen.getByText('Blocker')).toBeInTheDocument();
    // Instant cutoff checkbox defaults to checked when grandfathered_before is null
    const cutoffCheckbox = screen.getByLabelText(/Run Instant Grandfathering Cutoff/i);
    expect(cutoffCheckbox).toBeChecked();

    await user.click(screen.getByRole('button', { name: /Go Live & Apply Plan/i }));
    const dialog = await screen.findByRole('dialog', { name: /Go Live & Apply Rehearsal Plan/i });
    expect(
      within(dialog).getByText(/Note: 1 readiness blocker\(s\) are currently flagged\./i)
    ).toBeInTheDocument();
  });

  it('shows the existing Discord resource on a binding retry and blocks an unconfirmed panel', () => {
    const staged = [
      { id: 'role', action_type: 'create_role', display_name: 'Member', status: 'failed',
        applied_resource_id: '123', error_message: 'Settings are unavailable.' },
      { id: 'panel', action_type: 'post_panel', display_name: 'Waiting room', status: 'applying' },
    ];
    render(
      <MemoryRouter>
        <ToastProvider>
          <GuildContext.Provider value={{}}>
            <GuildMetadataContext.Provider value={{}}>
              <GoLiveTab guildId="111111111111111111" stagedActions={staged} />
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </MemoryRouter>
    );
    expect(screen.getByText(/Settings are unavailable.*Discord resource 123/)).toBeInTheDocument();
    expect(screen.getByText(/Delivery is unconfirmed.*Check Discord/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Go Live & Apply Plan/i })).toBeDisabled();
  });

  it('ShadowLogTab safely renders JSON object entries in planned_actions without crashing React', async () => {
    const liveGuildId = '111111111111111111';
    vi.spyOn(api, 'getRehearsalEvents').mockResolvedValue({
      events: [
        {
          id: 99,
          event_type: 'pronoun_enforcement',
          severity: 'circuit_breaker',
          actor_username: null,
          channel_id: null,
          summary: 'Large sweep summary truncated safely.',
          planned_actions: [
            'Plain string action',
            { truncated: true, note: 'Payload exceeded 8 KiB and was truncated safely.' },
            { detail: 'Structured detail action' },
            { summary: 'Structured summary action' },
            { code: 'RAW_OBJECT_FALLBACK' },
          ],
          blocked_reason: 'Circuit breaker tripped.',
          created_at: new Date().toISOString(),
        },
      ],
      total: 1,
    });

    render(
      <ToastProvider>
        <GuildMetadataContext.Provider value={{ guildId: liveGuildId, getChannel: () => null }}>
          <ShadowLogTab
            guildId={liveGuildId}
            isSandbox={false}
            rehearsalStatus={{
              rehearsal_mode: true,
              observation_duration_seconds: 120,
              shadow_summary: { total_events: 1, by_severity: { circuit_breaker: 1 } },
            }}
          />
        </GuildMetadataContext.Provider>
      </ToastProvider>
    );

    expect(await screen.findByText('Plain string action')).toBeInTheDocument();
    expect(
      screen.getByText('Payload exceeded 8 KiB and was truncated safely.')
    ).toBeInTheDocument();
    expect(screen.getByText('Structured detail action')).toBeInTheDocument();
    expect(screen.getByText('Structured summary action')).toBeInTheDocument();
    expect(screen.getByText('{"code":"RAW_OBJECT_FALLBACK"}')).toBeInTheDocument();
  });

  it('SimulatorTab sends empty string cutoff when unchecked, derives Welcome Wagon days from joined_at, and sends new_nickname cleanly', async () => {
    const user = userEvent.setup();
    const liveGuildId = '111111111111111111';
    const tenDaysAgoIso = new Date(Date.now() - 10 * 86_400_000 - 3600_000).toISOString();

    const sweepSpy = vi.spyOn(api, 'simulateRehearsalSweeps').mockResolvedValue({
      guild_human_members: 500,
      pronoun_enforcement: {
        evaluated_members: 500,
        would_revert_count: 0,
        grandfathered_skipped: 0,
        staff_exempted: 5,
        compliant_count: 495,
        circuit_breaker_triggered: false,
        samples: [],
      },
      missed_join_reconcile: {
        evaluated_members: 10,
        would_assign_unapproved: 0,
        would_auto_approve: 0,
        veterans_protected: 10,
        circuit_breaker_triggered: false,
        samples: [],
      },
      welcome_wagon: {
        newcomer_role_holders: 1,
        would_suggest_graduation: 0,
        would_flag_falling_off: 1,
        samples: [
          {
            user_id: '777',
            display_name: 'Riley (she/her)',
            joined_at: tenDaysAgoIso,
            message_count: 2,
            action: 'flag_falling_off',
            reason: 'Quiet newcomer.',
          },
        ],
      },
    });

    const memberSpy = vi.spyOn(api, 'simulateRehearsalMember').mockResolvedValue({
      subject: {
        display_name: 'Casey',
        is_real_member: false,
        joined_days_ago: 0,
        before_roles: [],
      },
      scenario: 'nickname_change',
      outcome_badge: 'Approved on Nickname Update',
      summary: 'Updated cleanly.',
      steps: [],
      after_roles: ['@Member'],
      discord_previews: [],
      command_access: [],
    });

    render(
      <ToastProvider>
        <GuildMetadataContext.Provider
          value={{ guildId: liveGuildId, memberCount: 500, channels: [], roles: [] }}
        >
          <SimulatorTab
            guildId={liveGuildId}
            isSandbox
            config={{
              approval_existing_member_policy: 'new_joins_only',
              approval_grandfathered_before: '2026-01-01T00:00:00Z',
            }}
          />
        </GuildMetadataContext.Provider>
      </ToastProvider>
    );

    await waitFor(() => expect(sweepSpy).toHaveBeenCalled());
    // Uncheck cutoff -> must send '' (not null) so backend clears saved cutoff
    await user.click(screen.getByLabelText(/Include Instant Grandfathering Cutoff/i));
    await waitFor(() => {
      expect(sweepSpy).toHaveBeenLastCalledWith(
        expect.objectContaining({ approval_grandfathered_before: '' }),
        liveGuildId,
        expect.any(Object)
      );
    });

    // Welcome Wagon sample without joined_days_ago derives 10d from joined_at
    await user.click(screen.getByRole('button', { name: /Show sample newcomers/i }));
    expect(await screen.findByText(/2 messages · joined 10d ago/i)).toBeInTheDocument();

    // Nickname change sends persona + new_nickname (no custom_member workaround even when isSandbox=true)
    memberSpy.mockClear();
    await user.click(screen.getByRole('button', { name: 'Nickname edit' }));
    await waitFor(() => expect(memberSpy).toHaveBeenCalled());
    const lastCallPayload = memberSpy.mock.calls[memberSpy.mock.calls.length - 1][0];
    expect(lastCallPayload.persona).toBe('newcomer_no_pronouns');
    expect(lastCallPayload.new_nickname).toBe('Casey (they/them)');
    expect(lastCallPayload.custom_member).toBeUndefined();
  });
});

describe('RehearsalBanner (Sandbox & Live Server Rehearsal Mode)', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    resetSandboxState();
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    globalThis.fetch = originalFetch;
  });

  it('renders Sandbox banner controls including Simulate Drag Bot Role Up, Reset Sandbox, and Exit Sandbox', async () => {
    const user = userEvent.setup();
    const onExitSandbox = vi.fn();
    api.setActiveGuildId(SANDBOX_GUILD_ID);

    render(
      <MemoryRouter initialEntries={[`/g/${SANDBOX_GUILD_ID}/configuration`]}>
        <PreferencesProvider>
          <ToastProvider>
            <GuildProvider user={SANDBOX_USER} enabled={false}>
              <GuildMetadataProvider enabled guildId={SANDBOX_GUILD_ID} botOnline>
                <RehearsalBanner
                  guildId={SANDBOX_GUILD_ID}
                  isSandbox
                  currentSubPath="/configuration"
                  onExitSandbox={onExitSandbox}
                />
              </GuildMetadataProvider>
            </GuildProvider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    expect(
      await screen.findByText(/Interactive 2,500-Member Sandbox \(Northwind Makers\)/i)
    ).toBeInTheDocument();

    // Initial Sandbox places @Community Bot below @Member, so Simulate Drag Bot Role Up appears
    const dragBtn = await screen.findByRole('button', { name: /Simulate Drag Bot Role Up/i });
    await user.click(dragBtn);

    // Once dragged above all roles, the button disappears cleanly
    await waitFor(() => {
      expect(
        screen.queryByRole('button', { name: /Simulate Drag Bot Role Up/i })
      ).not.toBeInTheDocument();
    });

    // Reset Sandbox restores the initial state (so Simulate Drag Bot Role Up returns)
    await user.click(screen.getByRole('button', { name: /Reset Sandbox/i }));
    expect(
      await screen.findByRole('button', { name: /Simulate Drag Bot Role Up/i })
    ).toBeInTheDocument();

    // Exit Sandbox invokes callback
    await user.click(screen.getByRole('button', { name: /Exit Sandbox/i }));
    expect(onExitSandbox).toHaveBeenCalledTimes(1);
  });

  it('renders Live Server Rehearsal banner with staged and shadow event counts and quick links for admins', async () => {
    const liveGuildId = '111111111111111111';
    globalThis.fetch = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      statusText: 'OK',
      headers: new Headers({ 'content-type': 'application/json' }),
      text: async () =>
        JSON.stringify({
          rehearsal_mode: true,
          staged_count: 3,
          shadow_summary: { total_events: 14 },
        }),
    });

    const mockMeta = {
      guildId: liveGuildId,
      rehearsalMode: true,
      stagedActionCount: 3,
      botCeilingCompressed: false,
      botTopPosition: 10,
      roles: [],
    };

    render(
      <MemoryRouter initialEntries={[`/g/${liveGuildId}/configuration`]}>
        <PreferencesProvider>
          <ToastProvider>
            <GuildContext.Provider value={{ isSandboxActive: false }}>
              <GuildMetadataContext.Provider value={mockMeta}>
                <RehearsalBanner
                  guildId={liveGuildId}
                  isSandbox={false}
                  isAdmin
                  currentSubPath="/configuration"
                />
              </GuildMetadataContext.Provider>
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    expect(
      screen.getByText(/other staff tools can still act on Discord/i)
    ).toBeInTheDocument();
    expect(await screen.findByText(/3 staged · 14 shadow events/i)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Open Rehearsal Studio/i })).toHaveAttribute(
      'href',
      `/g/${liveGuildId}/rehearsal`
    );
    expect(screen.getByRole('link', { name: /Review & Go Live/i })).toHaveAttribute(
      'href',
      `/g/${liveGuildId}/rehearsal?tab=go-live`
    );
  });

  it('skips admin-only getRehearsalStatus and hides Studio/Go-Live CTAs for non-admin staff while keeping the calm status strip', () => {
    const liveGuildId = '111111111111111111';
    globalThis.fetch = vi.fn();

    const mockMeta = {
      guildId: liveGuildId,
      rehearsalMode: true,
      stagedActionCount: 2,
      botCeilingCompressed: false,
      botTopPosition: 10,
      roles: [],
    };

    render(
      <MemoryRouter initialEntries={[`/g/${liveGuildId}/members`]}>
        <PreferencesProvider>
          <ToastProvider>
            <GuildContext.Provider value={{ isSandboxActive: false }}>
              <GuildMetadataContext.Provider value={mockMeta}>
                <RehearsalBanner
                  guildId={liveGuildId}
                  isSandbox={false}
                  isAdmin={false}
                  currentSubPath="/members"
                />
              </GuildMetadataContext.Provider>
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    expect(
      screen.getByText(/other staff tools can still act on Discord/i)
    ).toBeInTheDocument();
    expect(screen.getByText(/2 staged/i)).toBeInTheDocument();
    expect(screen.queryByRole('link', { name: /Open Rehearsal Studio/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('link', { name: /Review & Go Live/i })).not.toBeInTheDocument();
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });
});
