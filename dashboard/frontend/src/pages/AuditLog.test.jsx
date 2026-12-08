import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { DossierContext } from '../context/DossierContext';
import { ALL_NAV_ITEMS, NAV_GROUPS, PAGE_TITLES } from '../navigation';
import { PAGE_GUIDES } from '../guides/pageGuides';
import AuditLog from './AuditLog';

const MOCK_CATEGORIES = [
  { id: 'config', label: 'Config' },
  { id: 'roles', label: 'Roles' },
  { id: 'xp', label: 'XP' },
  { id: 'privacy', label: 'Privacy' },
  { id: 'donations', label: 'Donations' },
  { id: 'moderation', label: 'Moderation' },
  { id: 'automod', label: 'Automod' },
  { id: 'onboarding', label: 'Onboarding' },
  { id: 'announcements', label: 'Announcements' },
  { id: 'community', label: 'Community' },
  { id: 'security', label: 'Security' },
  { id: 'owner', label: 'Owner' },
];

const SAMPLE_ENTRIES = [
  {
    id: 102,
    guild_id: '111111111111111111',
    actor_id: '222222222222222222',
    actor_name: 'Evey Admin',
    actor_avatar_url: 'https://cdn.discordapp.com/avatars/222222222222222222/abc.png',
    category: 'config',
    action: 'config.settings_updated',
    target_type: 'settings',
    target_id: '111111111111111111',
    target_user_id: null,
    target_label: 'Server Settings',
    target_avatar_url: null,
    summary: 'Updated server settings (mod_log_channel_id)',
    details: {
      changed_fields: ['mod_log_channel_id', 'welcome_channel_id'],
      previous_mode: 'shadow',
    },
    source: 'dashboard',
    created_at: '2026-12-07T15:30:00Z',
  },
  {
    id: 101,
    guild_id: '111111111111111111',
    actor_id: '444444444444444444',
    actor_name: 'Sora Staff',
    actor_avatar_url: null,
    category: 'privacy',
    action: 'privacy.dsr_erasure_executed',
    target_type: 'dsr',
    target_id: '42',
    target_user_id: '333333333333333333',
    target_label: 'DSR #42 (Member Alex)',
    target_avatar_url: null,
    summary: 'Executed verified GDPR erasure request #42',
    details: {
      dsr_id: 42,
      deleted_rows: 14,
      anonymized_rows: 3,
    },
    source: 'discord',
    created_at: '2026-12-07T14:00:00Z',
  },
];

function makeResponse(overrides = {}) {
  return {
    total_count: SAMPLE_ENTRIES.length,
    limit: 50,
    offset: 0,
    next_before_id: null,
    summary: {
      total_all: 42,
      last_24h: 7,
      distinct_actors_24h: 3,
      by_category: {
        config: 12,
        privacy: 4,
        moderation: 26,
      },
      by_source: {
        dashboard: 30,
        discord: 10,
        system: 2,
        api: 0,
      },
    },
    available_actions: ['config.settings_updated', 'privacy.dsr_erasure_executed'],
    categories: MOCK_CATEGORIES,
    entries: SAMPLE_ENTRIES,
    ...overrides,
  };
}

function renderAuditLog({
  user = { id: '222222222222222222', is_bot_owner: false, capabilities: { is_admin: true } },
  activeGuild = { guild_id: '111111111111111111', name: 'WLMN Main' },
  openDossier = vi.fn(),
  initialEntry = `${window.location.pathname}${window.location.search}`,
} = {}) {
  const dossierValue = {
    target: null,
    refreshTick: 0,
    openDossier,
    closeDossier: vi.fn(),
    notifyMutation: vi.fn(),
  };

  return {
    openDossier,
    ...render(
      <MemoryRouter initialEntries={[initialEntry]}>
        <PreferencesProvider>
          <ToastProvider>
            <DossierContext.Provider value={dossierValue}>
              <AuditLog user={user} activeGuild={activeGuild} />
            </DossierContext.Provider>
          </ToastProvider>
        </PreferencesProvider>
      </MemoryRouter>
    ),
  };
}

describe('AuditLog page', () => {
  let fetchSpy;
  let downloadSpy;

  beforeEach(() => {
    window.localStorage.clear();
    window.history.replaceState({}, '', '/g/111111111111111111/audit-log');
    fetchSpy = vi.spyOn(api, 'apiFetch').mockResolvedValue(makeResponse());
    downloadSpy = vi.spyOn(api, 'apiDownload').mockResolvedValue({
      filename: 'wlm-audit-log-111111111111111111-20261207.csv',
      truncated: false,
      headers: new Headers({ 'X-WLM-Truncated': 'false' }),
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders TelescopingRibbon, filter bar, hairline ledger, and zero em/en dashes', async () => {
    const { container } = renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    // TelescopingRibbon live metrics and Dispatch Header title
    expect(screen.getByRole('heading', { name: 'Admin Audit Log', level: 1 })).toBeInTheDocument();
    expect(screen.getAllByText('Total Events').length).toBeGreaterThanOrEqual(2);
    expect(screen.getAllByText('42').length).toBeGreaterThanOrEqual(2);
    expect(screen.getAllByText('Last 24h').length).toBeGreaterThanOrEqual(2);
    expect(screen.getAllByText('Active Staff 24h').length).toBeGreaterThanOrEqual(2);

    // Non-color category and source labels in ledger
    const ledgerList = screen.getByRole('list', { name: /Audit log rows/i });
    expect(within(ledgerList).getByText('config.settings_updated')).toBeInTheDocument();
    expect(within(ledgerList).getByText('privacy.dsr_erasure_executed')).toBeInTheDocument();
    expect(within(ledgerList).getByText('Evey Admin')).toBeInTheDocument();
    expect(within(ledgerList).getByText('Sora Staff')).toBeInTheDocument();
    expect(within(ledgerList).getByText('Dashboard')).toBeInTheDocument();
    expect(within(ledgerList).getByText('Discord')).toBeInTheDocument();
    expect(screen.getByText('Showing 1 to 2 of 2')).toBeInTheDocument();

    // Non-owner does NOT see Include Global Owner Events
    expect(screen.queryByLabelText(/Include Global Owner Events/i)).not.toBeInTheDocument();

    // Zero em dashes or en dashes in rendered UI copy
    expect(container.textContent).not.toMatch(/[—–]/);
  });

  it('filters by category pill and debounced keyword search, then clears filters', async () => {
    const user = userEvent.setup();
    renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    // Click Privacy category pill
    const categoryGroup = screen.getByRole('group', { name: /Filter by category/i });
    const privacyButton = within(categoryGroup).getByRole('button', { name: /Privacy/i });
    await user.click(privacyButton);

    await waitFor(() => {
      const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
      expect(lastUrl).toContain('category=privacy');
    });
    expect(privacyButton).toHaveAttribute('aria-pressed', 'true');

    // Type keyword search (debounced 250ms)
    const searchInput = screen.getByLabelText('Search');
    await user.type(searchInput, 'erasure');

    await waitFor(
      () => {
        const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
        expect(lastUrl).toContain('category=privacy');
        expect(lastUrl).toContain('q=erasure');
      },
      { timeout: 1500 }
    );

    // Matching counter appears when filtered
    expect(screen.getAllByText('Matching').length).toBeGreaterThanOrEqual(1);

    // Clear all filters
    await user.click(screen.getByRole('button', { name: /Clear Filters/i }));

    await waitFor(() => {
      const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
      expect(lastUrl).not.toContain('category=');
      expect(lastUrl).not.toContain('q=');
    });
  });

  it('opens keyboard-accessible AuditDetailDrawer, closes on Escape, and pivots by actor and action', async () => {
    const user = userEvent.setup();
    renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    // Open drawer via explicit Details button
    const detailsBtn = screen.getByRole('button', {
      name: /View details for event #102: config\.settings_updated/i,
    });
    await user.click(detailsBtn);

    const dialog = await screen.findByRole('dialog');
    expect(dialog).toHaveAttribute('aria-modal', 'true');
    expect(within(dialog).getByText('Event #102')).toBeInTheDocument();
    expect(within(dialog).getByText('Settings Updated')).toBeInTheDocument();
    expect(within(dialog).getByText('Sanitized Metadata Details')).toBeInTheDocument();
    expect(within(dialog).getByText(/welcome_channel_id/)).toBeInTheDocument();
    expect(dialog.textContent).not.toMatch(/[—–]/);

    // Close on Escape
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });

    // Re-open and pivot by Actor
    await user.click(detailsBtn);
    const dialogForActor = await screen.findByRole('dialog');
    await user.click(within(dialogForActor).getByRole('button', { name: /Filter by Actor/i }));

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
      expect(lastUrl).toContain('actor_id=222222222222222222');
    });

    // Re-open event #101 and pivot by Action
    const detailsBtn101 = screen.getByRole('button', {
      name: /View details for event #101: privacy\.dsr_erasure_executed/i,
    });
    await user.click(detailsBtn101);
    const dialogForAction = await screen.findByRole('dialog');
    await user.click(within(dialogForAction).getByRole('button', { name: /Filter by Action/i }));

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
      expect(lastUrl).toContain('action=privacy.dsr_erasure_executed');
    });
  });

  it('opens member dossier from actor and target buttons without opening the audit detail drawer', async () => {
    const user = userEvent.setup();
    const { openDossier } = renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Evey Admin')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: 'Evey Admin' }));
    expect(openDossier).toHaveBeenCalledWith('222222222222222222', 'Evey Admin');
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'DSR #42 (Member Alex)' }));
    expect(openDossier).toHaveBeenCalledWith('333333333333333333', 'DSR #42 (Member Alex)');
  });

  it('shows Include Global Owner Events toggle for Bot Owners and forwards include_global=true', async () => {
    const user = userEvent.setup();
    renderAuditLog({
      user: { id: '222222222222222222', is_bot_owner: true, capabilities: { is_admin: true } },
    });

    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    const toggle = screen.getByLabelText(/Include Global Owner Events/i);
    await user.click(toggle);

    await waitFor(() => {
      const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
      expect(lastUrl).toContain('include_global=true');
    });
  });

  it('triggers CSV export via apiDownload and surfaces truncation warning toast when X-WLM-Truncated is true', async () => {
    const user = userEvent.setup();
    downloadSpy.mockResolvedValueOnce({
      filename: 'wlm-audit-log-111111111111111111-20261207.csv',
      truncated: true,
      headers: new Headers({ 'X-WLM-Truncated': 'true' }),
    });

    renderAuditLog();
    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    // Apply a filter first so we verify filters are forwarded and pagination is excluded
    await user.selectOptions(screen.getByLabelText('Source'), 'dashboard');
    await waitFor(() => {
      expect(fetchSpy.mock.calls.at(-1)?.[0]).toContain('source=dashboard');
    });

    await user.click(screen.getByRole('button', { name: /Export CSV/i }));

    await waitFor(() => {
      expect(downloadSpy).toHaveBeenCalledWith(
        '/api/audit-log/export.csv?source=dashboard',
        expect.objectContaining({
          filenameFallback: 'wlm-audit-log.csv',
          returnMeta: true,
        })
      );
    });

    expect(
      await screen.findByText(/truncated to the first 5,000 matching events/i)
    ).toBeInTheDocument();
  });

  it('supports Calm Motion preference when opening AuditDetailDrawer', async () => {
    window.localStorage.setItem('wlm_motion_pref', 'calm');
    const user = userEvent.setup();
    renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    await user.click(
      screen.getByRole('button', {
        name: /View details for event #102: config\.settings_updated/i,
      })
    );

    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
  });

  it('registers Admin Audit Log in navigation, PAGE_TITLES, and PAGE_GUIDES without em/en dashes', () => {
    const adminGroup = NAV_GROUPS.find((g) => g.id === 'admin');
    expect(adminGroup).toBeDefined();
    const auditItem = ALL_NAV_ITEMS.find((i) => i.href === '/audit-log');
    expect(auditItem).toBeDefined();
    expect(auditItem.name).toBe('Admin Audit Log');
    expect(auditItem.allowed({ is_admin: true })).toBe(true);
    expect(auditItem.allowed({ is_admin: false, is_moderator: true })).toBe(false);
    expect(PAGE_TITLES['/audit-log']).toBe('Admin Audit Log');

    const guide = PAGE_GUIDES.auditLog;
    expect(guide).toBeDefined();
    const guideText = JSON.stringify(guide);
    expect(guideText).not.toMatch(/[—–]/);
  });

  it('displays GDPR-erased actors cleanly as anonymized staff instead of Automated / System', async () => {
    const user = userEvent.setup();
    const erasedEntry = {
      id: 103,
      guild_id: '111111111111111111',
      actor_id: null,
      actor_name: '[erased]',
      actor_avatar_url: null,
      category: 'roles',
      action: 'roles.member_roles_updated',
      target_type: 'member',
      target_id: '555555555555555555',
      target_user_id: '555555555555555555',
      target_label: 'Jordan',
      target_avatar_url: null,
      summary: 'Updated member roles',
      details: { added: ['Helper'] },
      source: 'dashboard',
      created_at: '2026-12-07T13:00:00Z',
    };
    fetchSpy.mockResolvedValueOnce(
      makeResponse({
        total_count: 1,
        entries: [erasedEntry],
      })
    );

    renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Updated member roles')).toBeInTheDocument();
    });

    const ledgerList = screen.getByRole('list', { name: /Audit log rows/i });
    expect(within(ledgerList).getByText('[erased]')).toBeInTheDocument();
    expect(within(ledgerList).queryByRole('button', { name: '[erased]' })).not.toBeInTheDocument();

    await user.click(
      screen.getByRole('button', {
        name: /View details for event #103: roles\.member_roles_updated/i,
      })
    );

    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('Anonymized (GDPR erased)')).toBeInTheDocument();
    expect(within(dialog).queryByText('Automated / System')).not.toBeInTheDocument();
  });

  it('deep-links directly to an event via ?entry=<id> using GET /api/audit-log/{id}', async () => {
    window.history.replaceState({}, '', '/g/111111111111111111/audit-log?entry=101');
    fetchSpy.mockImplementation(async (path) => {
      if (path === '/api/audit-log/101') {
        return { entry: SAMPLE_ENTRIES[1] };
      }
      return makeResponse();
    });

    renderAuditLog();

    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('Event #101')).toBeInTheDocument();
    expect(within(dialog).getByText('Executed verified GDPR erasure request #42')).toBeInTheDocument();
    expect(fetchSpy).toHaveBeenCalledWith(
      '/api/audit-log/101',
      expect.objectContaining({ signal: expect.any(AbortSignal) })
    );
  });

  it('reports clipboard error and avoids false-positive copied state when navigator.clipboard is unavailable', async () => {
    const user = userEvent.setup();
    const originalClipboard = navigator.clipboard;
    Object.defineProperty(navigator, 'clipboard', {
      value: undefined,
      configurable: true,
    });

    try {
      renderAuditLog();
      await waitFor(() => {
        expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
      });

      await user.click(
        screen.getByRole('button', {
          name: /View details for event #102: config\.settings_updated/i,
        })
      );

      const dialog = await screen.findByRole('dialog');
      const copyIdBtn = within(dialog).getAllByRole('button', { name: 'Copy ID' })[0];
      await user.click(copyIdBtn);
      expect(within(dialog).queryByRole('button', { name: 'Copied ID' })).not.toBeInTheDocument();

      await user.click(within(dialog).getByRole('button', { name: /Copy Event JSON/i }));
      expect(
        await screen.findByText(/Clipboard access is unavailable in this browser context/i)
      ).toBeInTheDocument();
      expect(within(dialog).queryByRole('button', { name: /Copied JSON/i })).not.toBeInTheDocument();
    } finally {
      Object.defineProperty(navigator, 'clipboard', {
        value: originalClipboard,
        configurable: true,
      });
    }
  });

  it('marks From (UTC) and To (UTC) inputs aria-invalid when start date is after end date', async () => {
    const user = userEvent.setup();
    renderAuditLog();

    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    const fromInput = screen.getByLabelText('From (UTC)');
    const toInput = screen.getByLabelText('To (UTC)');
    expect(fromInput).toHaveAttribute('aria-invalid', 'false');
    expect(toInput).toHaveAttribute('aria-invalid', 'false');

    await user.type(fromInput, '2026-12-10');
    await user.type(toInput, '2026-12-01');

    expect(fromInput).toHaveAttribute('aria-invalid', 'true');
    expect(toInput).toHaveAttribute('aria-invalid', 'true');
    expect(screen.getByText(/Start date must be on or before end date/i)).toBeInTheDocument();
  });

  it('forwards valid date range, action dropdown, per-page/pagination, suppresses row click on drag-selection, and shows load/deep-link errors', async () => {
    const user = userEvent.setup();
    fetchSpy.mockResolvedValue(
      makeResponse({
        total_count: 120,
        limit: 50,
        offset: 0,
      })
    );

    renderAuditLog();
    await waitFor(() => {
      expect(screen.getByText('Updated server settings (mod_log_channel_id)')).toBeInTheDocument();
    });

    // Valid UTC date range & Action dropdown forward query params
    await user.type(screen.getByLabelText('From (UTC)'), '2026-12-01');
    await user.type(screen.getByLabelText('To (UTC)'), '2026-12-07');
    await user.selectOptions(screen.getByLabelText('Action'), 'config.settings_updated');

    await waitFor(() => {
      const lastUrl = fetchSpy.mock.calls.at(-1)?.[0] || '';
      expect(lastUrl).toContain('from=2026-12-01');
      expect(lastUrl).toContain('to=2026-12-07');
      expect(lastUrl).toContain('action=config.settings_updated');
    });

    // Per-page selector & Next page pagination
    await user.selectOptions(screen.getByLabelText('Rows per page'), '25');
    await waitFor(() => {
      expect(fetchSpy.mock.calls.at(-1)?.[0]).toContain('limit=25');
    });

    await user.click(screen.getByRole('button', { name: 'Next' }));
    await waitFor(() => {
      expect(fetchSpy.mock.calls.at(-1)?.[0]).toContain('offset=25');
    });

    // Drag-selection suppresses row click so copying summary text does not open drawer
    const getSelectionSpy = vi.spyOn(window, 'getSelection').mockReturnValue({
      toString: () => 'mod_log_channel_id',
    });
    await user.click(screen.getByText('Updated server settings (mod_log_channel_id)'));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    getSelectionSpy.mockRestore();

    // Error state on failed refresh shows alert banner with Retry
    fetchSpy.mockRejectedValueOnce(new Error('Audit database unavailable'));
    await user.click(screen.getByRole('button', { name: /Refresh/i }));
    const retryBtn = await screen.findByRole('button', { name: 'Retry' });
    const banner = retryBtn.closest('[role="alert"]');
    expect(banner).toHaveTextContent('Audit database unavailable');
  });

  it('surfaces error toast when ?entry=<id> deep-link returns 404', async () => {
    fetchSpy.mockImplementation(async (path) => {
      if (path === '/api/audit-log/9999') {
        throw new Error('Audit entry #9999 was not found.');
      }
      return makeResponse();
    });

    renderAuditLog({ initialEntry: '/g/111111111111111111/audit-log?entry=9999' });

    expect(
      await screen.findByText('Audit entry #9999 was not found.')
    ).toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });
});

describe('apiDownload returnMeta X-WLM-Truncated support', () => {
  const originalFetch = globalThis.fetch;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;
  let anchorClickSpy;

  beforeEach(() => {
    api.setActiveGuildId('111111111111111111');
    globalThis.fetch = vi.fn();
    URL.createObjectURL = vi.fn(() => 'blob:audit-csv');
    URL.revokeObjectURL = vi.fn();
    anchorClickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    globalThis.fetch = originalFetch;
    URL.createObjectURL = originalCreateObjectURL;
    URL.revokeObjectURL = originalRevokeObjectURL;
    anchorClickSpy.mockRestore();
  });

  it('returns { filename, headers, truncated } when returnMeta is true and stays string-compatible by default', async () => {
    const makeCsvResponse = (truncatedHeader) => ({
      ok: true,
      status: 200,
      statusText: 'OK',
      headers: new Headers({
        'Content-Type': 'text/csv; charset=utf-8',
        'Content-Disposition': 'attachment; filename="wlm-audit-log-111111111111111111.csv"',
        'X-WLM-Truncated': truncatedHeader,
      }),
      blob: async () => new Blob(['id,action\n1,config.settings_updated\n'], { type: 'text/csv' }),
    });

    globalThis.fetch.mockResolvedValueOnce(makeCsvResponse('true'));
    const meta = await api.apiDownload('/api/audit-log/export.csv', {
      filenameFallback: 'wlm-audit-log.csv',
      returnMeta: true,
    });
    expect(meta.filename).toBe('wlm-audit-log-111111111111111111.csv');
    expect(meta.truncated).toBe(true);
    expect(meta.headers.get('X-WLM-Truncated')).toBe('true');

    globalThis.fetch.mockResolvedValueOnce(makeCsvResponse('false'));
    const plainFilename = await api.apiDownload('/api/audit-log/export.csv', {
      filenameFallback: 'wlm-audit-log.csv',
    });
    expect(plainFilename).toBe('wlm-audit-log-111111111111111111.csv');
    expect(anchorClickSpy).toHaveBeenCalledTimes(2);
  });
});
