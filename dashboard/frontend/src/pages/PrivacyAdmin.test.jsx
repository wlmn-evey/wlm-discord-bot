import React from 'react';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { ALL_NAV_ITEMS, NAV_GROUPS } from '../navigation';
import { PAGE_GUIDES } from '../guides/pageGuides';
import PrivacyAdmin from './PrivacyAdmin';

const SAMPLE_DSRS = [
  {
    id: 41,
    discord_user_id: '333333333333333333',
    masked_user_id: '3333...3333',
    discord_username: 'alex_member',
    request_type: 'erasure',
    request_type_label: 'Delete your data',
    status: 'pending',
    identity_verified: false,
    requester_notes: 'Please delete all my server progression data.',
    admin_notes: '',
    created_at: '2026-12-07T14:00:00Z',
    updated_at: '2026-12-07T14:00:00Z',
  },
  {
    id: 42,
    discord_user_id: '444444444444444444',
    masked_user_id: '4444...4444',
    discord_username: 'sam_learner',
    request_type: 'access',
    request_type_label: 'Get a copy of your data',
    status: 'in_progress',
    identity_verified: true,
    requester_notes: 'Need an export of my Q&A posts.',
    admin_notes: 'Verified via Discord DM.',
    created_at: '2026-12-07T15:00:00Z',
    updated_at: '2026-12-07T15:10:00Z',
  },
];

const FULL_RETENTION_REPORT = {
  dsrs_archived: 1,
  abandoned_dsrs_scrubbed: 2,
  dsrs_skipped_integrity: 3,
  dsr_archive_skipped_missing_secret: true,
  lifted_restrictions_anonymized: 4,
  revoked_consents_scrubbed: 5,
  stale_sessions_pruned: 6,
  sam_history_pruned: 7,
  goose_arsenal_pruned: 8,
  goose_activity_pruned: 9,
  goose_records_anonymized: 10,
  donation_challenges_pruned: 11,
  donation_logs_pruned: 12,
  revoked_donor_links_pruned: 13,
  scheduled_messages_pruned: 14,
  birthday_logs_pruned: 15,
  xp_ledger_pruned: 16,
  checkin_dms_pruned: 17,
  welcome_queue_pruned: 18,
  flag_abuse_events_pruned: 19,
  admin_audit_logs_pruned: 20,
  self_erasure_logs_pseudonymized: 21,
};

function mockPrivacyEndpoints({
  archiveSecretConfigured = true,
  dsrs = SAMPLE_DSRS,
  retentionReport = FULL_RETENTION_REPORT,
} = {}) {
  const dsrStore = new Map(dsrs.map((d) => [d.id, { ...d }]));

  return vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
    const method = (options.method || 'GET').toUpperCase();

    if (path.startsWith('/api/admin/privacy/settings') && method === 'GET') {
      return {
        public_dsr_url: 'https://bot.example.com/privacy/request',
        retention_days: 365,
        dsr_archive_days: 90,
        archive_hash_secret_configured: archiveSecretConfigured,
        updated_at: '2026-12-07T12:00:00Z',
      };
    }

    if (path.startsWith('/api/admin/privacy/dsr-archive') && method === 'GET') {
      return {
        total: 1,
        entries: [
          {
            id: 1,
            original_dsr_id: 10,
            user_id_hash: 'abcdef0123456789abcdef0123456789',
            request_type: 'erasure',
            final_status: 'completed',
            identity_verified: true,
            archived_at: '2026-12-01T00:00:00Z',
          },
        ],
      };
    }

    if (path === '/api/admin/privacy/retention/run' && method === 'POST') {
      return retentionReport;
    }

    const verifyMatch = path.match(/^\/api\/admin\/privacy\/dsrs\/(\d+)\/verify-identity$/);
    if (verifyMatch && method === 'POST') {
      const id = Number(verifyMatch[1]);
      const current = dsrStore.get(id);
      const updated = { ...current, identity_verified: true, status: 'in_progress' };
      dsrStore.set(id, updated);
      return updated;
    }

    if (path === '/api/admin/step-up/request' && method === 'POST') {
      const parsed = JSON.parse(options?.body || '{}');
      return {
        confirmation_token: `step-up-privacy-${parsed.target_id}`,
        action_type: parsed.action_type,
        target_id: parsed.target_id,
        expires_at: new Date(Date.now() + 300_000).toISOString(),
        ttl_seconds: 300,
        header_name: 'X-WLM-Step-Up-Token',
      };
    }

    const executeMatch = path.match(/^\/api\/admin\/privacy\/dsrs\/(\d+)\/execute/);
    if (executeMatch && method === 'POST') {
      const isConfirm = path.includes('confirm=true');
      if (isConfirm) {
        const id = Number(executeMatch[1]);
        const current = dsrStore.get(id);
        if (current) {
          dsrStore.set(id, { ...current, status: 'completed' });
        }
      }
      return {
        executed: isConfirm,
        summary: {
          total_deleted: 14,
          total_anonymized: 3,
          total_exempt: 1,
          steps: [
            { label: 'XP & levels', action: 'hard_delete', row_count: 14 },
            { label: 'Community Q&A posts', action: 'anonymize', row_count: 3 },
            { label: 'Safety warnings', action: 'exempt', row_count: 1 },
          ],
        },
      };
    }

    const detailMatch = path.match(/^\/api\/admin\/privacy\/dsrs\/(\d+)$/);
    if (detailMatch && method === 'GET') {
      return dsrStore.get(Number(detailMatch[1]));
    }

    if (path.startsWith('/api/admin/privacy/dsrs') && method === 'GET') {
      const url = new URL(`http://localhost${path}`);
      const status = url.searchParams.get('status') || '';
      const all = Array.from(dsrStore.values());
      const filtered = status ? all.filter((d) => d.status === status) : all;
      return {
        total: filtered.length,
        requests: filtered,
      };
    }

    throw new Error(`Unexpected apiFetch: ${method} ${path}`);
  });
}

function renderPrivacyAdmin() {
  return render(
    <PreferencesProvider>
      <ToastProvider>
        <PrivacyAdmin />
      </ToastProvider>
    </PreferencesProvider>
  );
}

describe('PrivacyAdmin', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders DSR queue with eyebrow-free 1C header, HMAC archive label, and no em dashes', async () => {
    mockPrivacyEndpoints({ archiveSecretConfigured: true });

    renderPrivacyAdmin();

    expect(await screen.findByText('3333...3333')).toBeInTheDocument();
    expect(screen.getByRole('heading', { level: 1, name: 'Privacy & Data Requests' })).toBeInTheDocument();
    expect(screen.queryByText(/GOVERNANCE \//i)).not.toBeInTheDocument();
    expect(screen.queryByText(/STAFF OPERATIONS \//i)).not.toBeInTheDocument();
    expect(screen.getByText('Hashed IDs (HMAC)')).toBeInTheDocument();
    expect(screen.queryByText(/Salted SHA-256/i)).not.toBeInTheDocument();

    // Missing-secret 4A banner stays hidden when secret is configured
    expect(screen.queryByText(/DSR Compliance Archiving Paused/i)).not.toBeInTheDocument();

    // DSR rows render cleanly
    expect(screen.getByText('@alex_member')).toBeInTheDocument();
    expect(screen.getByText('Delete your data')).toBeInTheDocument();
    expect(screen.getByText('@sam_learner')).toBeInTheDocument();
    expect(screen.getByText('Get a copy of your data')).toBeInTheDocument();

    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('shows by when each request has to be answered, and which ones are too late', async () => {
    const inDays = (days) => new Date(Date.now() + days * 86400000).toISOString();
    mockPrivacyEndpoints({
      dsrs: [
        { ...SAMPLE_DSRS[0], due_at: inDays(-2) },
        { ...SAMPLE_DSRS[1], due_at: inDays(9) },
        { ...SAMPLE_DSRS[1], id: 43, status: 'completed', due_at: null },
      ],
    });
    renderPrivacyAdmin();
    await screen.findByText('3333...3333');
    expect(screen.getByRole('columnheader', { name: 'Answer Due' })).toBeInTheDocument();
    const dueCells = screen.getAllByRole('row').slice(1).map((row) => within(row).getAllByRole('cell')[6]);
    expect(dueCells.map((cell) => cell.textContent)).toEqual(['Overdue: 2d ago', '9d from now', 'Answered']);
  });

  it('displays the Decision 4A warning banner when PRIVACY_ARCHIVE_HASH_SECRET is missing', async () => {
    mockPrivacyEndpoints({ archiveSecretConfigured: false });

    renderPrivacyAdmin();

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(/DSR Compliance Archiving Paused: Missing/i);
    expect(alert).toHaveTextContent('PRIVACY_ARCHIVE_HASH_SECRET');
    expect(alert).toHaveTextContent(/Daily retention cleanup still runs automatically/i);
    expect(alert.textContent).not.toMatch(/[—–]/);
  });

  it('opens DSR inspection modal, verifies identity, and previews erasure impact', async () => {
    mockPrivacyEndpoints({ archiveSecretConfigured: true });
    const user = userEvent.setup();

    renderPrivacyAdmin();

    expect(await screen.findByText('3333...3333')).toBeInTheDocument();
    const inspectButtons = screen.getAllByRole('button', { name: 'Inspect' });
    await user.click(inspectButtons[0]);

    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText(/User ID: 333333333333333333/)).toBeInTheDocument();
    expect(within(dialog).getByText('Please delete all my server progression data.')).toBeInTheDocument();

    // Preview Impact is disabled before identity verification
    const previewBtn = within(dialog).getByRole('button', { name: 'Preview Impact' });
    expect(previewBtn).toBeDisabled();

    // Verify identity unlocks Preview Impact
    await user.click(within(dialog).getByRole('button', { name: 'Mark Identity Verified' }));
    await waitFor(() => expect(within(dialog).getByRole('button', { name: 'Preview Impact' })).toBeEnabled());

    // Preview erasure impact renders counts
    await user.click(within(dialog).getByRole('button', { name: 'Preview Impact' }));
    expect(await within(dialog).findByText(/XP & levels \(14\)/)).toBeInTheDocument();
    expect(within(dialog).getByText(/Community Q&A posts \(3\)/)).toBeInTheDocument();
    expect(within(dialog).getByText(/Safety warnings \(1\)/)).toBeInTheDocument();

    // Executing permanent erasure opens StepUpConfirmModal, requests step-up token, and passes header
    await user.click(within(dialog).getByRole('button', { name: 'Execute Permanent Erasure' }));
    const stepUpDialog = await screen.findByRole('dialog', {
      name: 'Execute Permanent Personal Data Erasure?',
    });
    expect(await within(stepUpDialog).findByText('Single-use confirmation ready')).toBeInTheDocument();
    const executeBtn = within(stepUpDialog).getByRole('button', { name: 'Execute Erasure' });
    expect(executeBtn).toBeEnabled();
    await user.click(executeBtn);

    await waitFor(() => {
      expect(api.apiFetch).toHaveBeenCalledWith(
        '/api/admin/privacy/dsrs/41/execute?confirm=true',
        expect.objectContaining({
          method: 'POST',
          headers: expect.objectContaining({
            'X-WLM-Step-Up-Token': 'step-up-privacy-41',
          }),
        })
      );
    });
  });

  it('renders all 21 RetentionRunReport counters and missing-secret notice after running sweep (PRIV-19)', async () => {
    mockPrivacyEndpoints({ archiveSecretConfigured: false });
    const user = userEvent.setup();

    renderPrivacyAdmin();
    expect(await screen.findByText('3333...3333')).toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: /Settings & Retention/i }));
    await user.click(screen.getByRole('button', { name: 'Run Retention Sweep Now' }));

    const confirmDialog = await screen.findByRole('dialog');
    await user.click(within(confirmDialog).getByRole('button', { name: 'Run Sweep' }));

    const expectedCounters = [
      ['Data requests archived', '1'],
      ['Abandoned data requests closed (>90d)', '2'],
      ['Data requests skipped (archive mismatch)', '3'],
      ['Old lifted opt-outs anonymized', '4'],
      ['Old revoked consents anonymized', '5'],
      ['Expired sessions pruned', '6'],
      ['Old channel-health snapshots pruned', '7'],
      ['Expired Goose ammo pruned', '8'],
      ['Old Goose activity pruned', '9'],
      ['Old Goose event records anonymized', '10'],
      ['Expired donation verification codes pruned', '11'],
      ['Old donation webhook & sync logs pruned', '12'],
      ['Revoked donor links pruned', '13'],
      ['Old scheduled announcements pruned', '14'],
      ['Old birthday logs pruned', '15'],
      ['Old XP history rows pruned', '16'],
      ['Old check-in DM records pruned', '17'],
      ['Completed welcome queue rows pruned', '18'],
      ['Old safety flag abuse events pruned', '19'],
      ['Old admin audit logs pruned', '20'],
      ['Self-erasure compliance logs anonymized', '21'],
    ];

    expect(
      await screen.findByText(/Data request compliance archiving was skipped because/i)
    ).toBeInTheDocument();

    for (const [label, expectedValue] of expectedCounters) {
      const term = screen.getByText(label);
      const row = term.closest('div');
      expect(row).not.toBeNull();
      expect(within(row).getByText(expectedValue)).toBeInTheDocument();
    }

    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('keeps sidebar nav groups within 3 to 5 items and all pageGuides free of em/en dashes', () => {
    for (const group of NAV_GROUPS) {
      expect(group.items.length).toBeGreaterThanOrEqual(3);
      expect(group.items.length).toBeLessThanOrEqual(5);
    }
    expect(ALL_NAV_ITEMS.some((item) => item.href === '/privacy-admin')).toBe(true);
    expect(PAGE_GUIDES.ownerNetworks).toBeDefined();
    expect(PAGE_GUIDES.servers).toBeDefined();
    expect(JSON.stringify(PAGE_GUIDES)).not.toMatch(/[—–]/);
    expect(JSON.stringify(PAGE_GUIDES)).not.toMatch(/PostgreSQL|Salted SHA-256|finite-automaton/i);
  });
});
