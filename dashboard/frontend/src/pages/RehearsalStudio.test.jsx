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
import {
  SANDBOX_GUILD_ID,
  SANDBOX_USER,
  resetSandboxState,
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
    expect(screen.getByText('@Verified Crafter')).toBeInTheDocument();
    expect(screen.getByText('#flag-alerts')).toBeInTheDocument();
    expect(screen.getByText(/@everyone: Deny View Channel/i)).toBeInTheDocument();

    // Turning off Rehearsal Mode while staged items remain surfaces an explicit warning
    await user.click(screen.getByRole('button', { name: /Turn Off Rehearsal Mode/i }));
    const alerts = await screen.findAllByRole('alert');
    expect(
      alerts.some((el) => /still have 2 unapplied staged items/i.test(el.textContent || ''))
    ).toBe(true);

    // Re-enable Rehearsal Mode
    await user.click(screen.getAllByRole('button', { name: /^Enable Rehearsal Mode$/i })[0]);
    expect(await screen.findByText(/Zero Discord Writes/i)).toBeInTheDocument();

    // Remove a single staged item
    await user.click(screen.getByRole('button', { name: /Remove staged @Verified Crafter/i }));
    await waitFor(() => {
      expect(screen.queryByText('@Verified Crafter')).not.toBeInTheDocument();
    });
    expect(screen.getByText('#flag-alerts')).toBeInTheDocument();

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
    await user.type(nickInput, 'Casey (they/them)');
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
    expect(screen.getByText('#flag-alerts')).toBeInTheDocument();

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

  it('renders Live Server Rehearsal banner with staged and shadow event counts and quick links', async () => {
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
                <RehearsalBanner guildId={liveGuildId} isSandbox={false} currentSubPath="/configuration" />
              </GuildMetadataContext.Provider>
            </GuildContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    );

    expect(
      screen.getByText(/zero Discord changes, role edits, or DMs are sent/i)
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
});
