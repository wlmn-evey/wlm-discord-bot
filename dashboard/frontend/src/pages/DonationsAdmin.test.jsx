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
import DonationsAdmin from './DonationsAdmin';

const TRUNCATION_WARNING =
  'Givebutter sync reached the 250-page ceiling; older transactions may not be reflected.';

function makeSettingsResponse(overrides = {}) {
  return {
    enabled: true,
    donation_url: 'https://givebutter.com/wlmn',
    supporter_role_id: '555555555555555555',
    alert_channel_id: '666666666666666666',
    self_service_claim_enabled: true,
    auto_revoke_on_refund: true,
    send_confirmation_dm: true,
    code_ttl_minutes: 15,
    max_verify_attempts: 5,
    ...overrides,
  };
}

function makeOverviewResponse(overrides = {}) {
  return {
    hash_secret_configured: true,
    givebutter_api_configured: true,
    webhook_secret_configured: true,
    email_provider: 'resend',
    supporter_role_id: '555555555555555555',
    webhook_endpoint_url: 'https://bot.wlmn.org/api/webhooks/givebutter',
    latest_run: {
      id: 99,
      started_at: '2026-12-07T17:00:00Z',
      trigger: 'scheduled',
      status: 'drift_detected',
      provider_count: 25000,
      ledger_count: 25000,
      drift_count: 0,
      refunds_processed: 0,
      roles_revoked: 0,
      error_message: TRUNCATION_WARNING,
    },
    stats: {
      verified_links: 14,
      pending_links: 2,
      qualifying_donations: 28,
      total_net_cents: 19050,
      net_cents_by_currency: {
        USD: 12050,
        CAD: 4500,
        EUR: 2500,
      },
      failed_webhooks_24h: 0,
    },
    ...overrides,
  };
}

function mockDonationEndpoints({ overview = makeOverviewResponse(), syncRunResponse } = {}) {
  return vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
    const method = (options.method || 'GET').toUpperCase();

    if (path === '/api/admin/donations/settings' && method === 'GET') {
      return makeSettingsResponse();
    }
    if (path === '/api/admin/donations/overview' && method === 'GET') {
      return overview;
    }
    if (path.startsWith('/api/admin/donations/links') && method === 'GET') {
      return {
        total: 1,
        links: [
          {
            id: 7,
            member_id: '777777777777777777',
            member_name: 'Jordan Donor',
            member_avatar_url: null,
            masked_email: 'j***n@e***e.org',
            status: 'verified',
            verification_method: 'self_service_email',
            linked_at: '2026-12-06T11:55:00Z',
            verified_at: '2026-12-06T12:00:00Z',
          },
        ],
      };
    }
    if (path.startsWith('/api/admin/donations/webhooks') && method === 'GET') {
      return { total: 0, events: [] };
    }
    if (path.startsWith('/api/admin/donations/reconciliation/runs') && method === 'GET') {
      return {
        runs: overview.latest_run ? [overview.latest_run] : [],
        records: [
          {
            id: 1,
            external_transaction_id: 'gb_tx_001',
            masked_email: 'j***n@e***e.org',
            amount_cents: 4500,
            refunded_cents: 0,
            currency: 'CAD',
            status: 'succeeded',
            source: 'reconciliation',
            is_recurring: true,
            donated_at: '2026-12-06T10:00:00Z',
          },
        ],
        total_records: 1,
      };
    }
    if (path === '/api/admin/donations/reconciliation/run' && method === 'POST') {
      return (
        syncRunResponse || {
          id: 100,
          status: 'drift_detected',
          provider_count: 25000,
          ledger_count: 25000,
          drift_count: 0,
          roles_revoked: 0,
          error_message: TRUNCATION_WARNING,
        }
      );
    }
    if (path.startsWith('/api/members?') && method === 'GET') {
      return { members: [] };
    }

    throw new Error(`Unexpected apiFetch: ${method} ${path}`);
  });
}

function renderDonationsAdmin() {
  const guildCtx = {
    activeGuild: { guild_id: '111111111111111111', name: 'Primary Server', is_primary: true },
    connectedGuilds: [
      {
        guild_id: '111111111111111111',
        name: 'Primary Server',
        is_primary: true,
        capabilities: { is_admin: true },
      },
    ],
    primaryGuildId: '111111111111111111',
    isBotOwner: false,
  };

  const guildMetaCtx = {
    guildId: '111111111111111111',
    botConnected: true,
    channels: [
      { id: '666666666666666666', name: 'donor-alerts', kind: 'text', bot_can_send: true },
    ],
    roles: [{ id: '555555555555555555', name: 'Supporter', managed: false }],
  };

  const dossierCtx = {
    openDossier: vi.fn(),
    refreshTick: 0,
  };

  return render(
    <MemoryRouter>
      <PreferencesProvider>
        <ToastProvider>
          <GuildContext.Provider value={guildCtx}>
            <GuildMetadataContext.Provider value={guildMetaCtx}>
              <DossierContext.Provider value={dossierCtx}>
                <DonationsAdmin />
              </DossierContext.Provider>
            </GuildMetadataContext.Provider>
          </GuildContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('DonationsAdmin', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('displays grouped per-currency net totals, eyebrow-free 1C header, and zero em dashes (PRIV-12)', async () => {
    mockDonationEndpoints();

    renderDonationsAdmin();

    expect(
      await screen.findByRole('heading', { level: 1, name: 'Supporters & Donations' })
    ).toBeInTheDocument();
    expect(screen.queryByText(/STAFF OPERATIONS \//i)).not.toBeInTheDocument();

    // Multi-currency breakdown displayed without flattening into USD
    await waitFor(() => {
      expect(screen.getByText('Grouped across 3 currencies')).toBeInTheDocument();
    });
    const currencyDisplays = screen.getAllByText('CA$45.00 · €25.00 · $120.50');
    expect(currencyDisplays.length).toBeGreaterThanOrEqual(1);

    // Donor link row rendered cleanly
    expect(screen.getByText('Jordan Donor')).toBeInTheDocument();
    expect(screen.getByText('j***n@e***e.org')).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('shows inline truncated sync warning and emits a warning toast on truncated manual sync (PRIV-13)', async () => {
    mockDonationEndpoints();
    const user = userEvent.setup();

    renderDonationsAdmin();
    await waitFor(() => expect(screen.getByText('Jordan Donor')).toBeInTheDocument());

    // Switch to Sync, Ledger & Webhooks tab to verify inline latest sync warning banner
    await user.click(screen.getByRole('tab', { name: /Sync, Ledger & Webhooks/i }));

    const warningBanner = await screen.findByText(/Latest sync warning:/i);
    expect(warningBanner.closest('[role="status"]')).toHaveTextContent(TRUNCATION_WARNING);

    // Trigger manual Givebutter sync and confirm warning toast (not success summary)
    await user.click(screen.getByRole('button', { name: 'Run Givebutter Sync' }));
    await waitFor(() => {
      const matches = screen.getAllByText(TRUNCATION_WARNING);
      expect(matches.length).toBeGreaterThanOrEqual(2);
    });
    expect(screen.queryByText(/Sync complete:/i)).not.toBeInTheDocument();
  });

  it('traps keyboard focus inside the Link Donor modal and restores focus on Escape (FE-05)', async () => {
    mockDonationEndpoints();
    const user = userEvent.setup();

    renderDonationsAdmin();
    await waitFor(() => expect(screen.getByText('Jordan Donor')).toBeInTheDocument());

    const trigger = screen.getByRole('button', { name: /Link Donor/i });
    await user.click(trigger);

    const dialog = await screen.findByRole('dialog', { name: 'Create Donor Link' });
    const closeBtn = within(dialog).getByRole('button', { name: 'Close modal' });
    const submitBtn = within(dialog).getByRole('button', { name: 'Link & Verify' });

    // Initial focus moves to the first focusable control inside the modal
    await waitFor(() => expect(closeBtn).toHaveFocus());

    // Shift+Tab from first focusable control wraps cleanly to the last focusable control
    await user.tab({ shift: true });
    expect(submitBtn).toHaveFocus();

    // Tab from last focusable control wraps back to the first control inside the modal
    await user.tab();
    expect(closeBtn).toHaveFocus();

    // Pressing Escape closes the modal and restores focus to the Link Donor trigger button
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Create Donor Link' })).not.toBeInTheDocument();
    });
    expect(trigger).toHaveFocus();
  });
});
