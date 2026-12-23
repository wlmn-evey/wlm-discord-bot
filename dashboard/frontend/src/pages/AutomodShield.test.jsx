import React from 'react';
import { MemoryRouter } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { ALL_NAV_ITEMS } from '../navigation';
import AutomodShield from './AutomodShield';

const MOCK_RULES = [
  {
    id: 11,
    name: 'Shadow Scam Watch',
    rule_type: 'keyword',
    pattern: 'free nitro',
    config: {},
    tier: 'shadow',
    action: 'warn',
    action_duration_minutes: null,
    track: 'content',
    exempt_channel_ids: [],
    exempt_role_ids: [],
    enabled: true,
    hit_count: 4,
    last_triggered_at: '2026-12-07T15:00:00Z',
  },
  {
    id: 12,
    name: 'Soft Invite Guard',
    rule_type: 'link_filter',
    pattern: 'discord.gg',
    config: { mode: 'blocklist' },
    tier: 'soft',
    action: 'timeout',
    action_duration_minutes: 30,
    track: 'content',
    exempt_channel_ids: [],
    exempt_role_ids: [],
    enabled: true,
    hit_count: 9,
    last_triggered_at: '2026-12-07T16:00:00Z',
  },
  {
    id: 13,
    name: 'Enforce Phishing Ban',
    rule_type: 'regex',
    pattern: 'steam-free-gift\\.example',
    config: {},
    tier: 'enforce',
    action: 'ban',
    action_duration_minutes: null,
    track: 'conduct',
    exempt_channel_ids: [],
    exempt_role_ids: [],
    enabled: true,
    hit_count: 2,
    last_triggered_at: '2026-12-07T17:00:00Z',
  },
];

const MOCK_ELIGIBLE_RULES = MOCK_RULES.map((r) => ({
  id: r.id,
  name: r.name,
  rule_type: r.rule_type,
  tier: r.tier,
  action: r.action,
  enabled: r.enabled,
}));

const MOCK_PROPOSALS = [
  {
    id: 201,
    guild_id: '111111111111111111',
    proposal_kind: 'create_rule',
    target_rule_id: null,
    target_rule_name: null,
    proposed_tier: 'enforce',
    rule_payload: {
      name: 'Auto-Ban Phishing Bot',
      rule_type: 'keyword',
      pattern: 'claim-free-crypto',
      config: {},
      tier: 'enforce',
      action: 'ban',
      action_duration_minutes: null,
      track: 'conduct',
      exempt_channel_ids: [],
      exempt_role_ids: [],
      enabled: true,
    },
    rationale: 'Three scam accounts posted this exact phrase in welcome channels today.',
    status: 'pending',
    proposed_by: '333333333333333333',
    proposed_by_name: 'Willa Welcomer',
    proposed_by_role: 'welcome_wagon',
    reviewed_by: null,
    reviewed_by_name: null,
    review_note: null,
    enacted_rule_id: null,
    created_at: '2026-12-07T18:00:00Z',
    reviewed_at: null,
  },
  {
    id: 202,
    guild_id: '111111111111111111',
    proposal_kind: 'promote_rule',
    target_rule_id: 11,
    target_rule_name: 'Shadow Scam Watch',
    proposed_tier: 'soft',
    rule_payload: null,
    rationale: 'Zero false positives across 4 shadow hits in the past 48 hours.',
    status: 'pending',
    proposed_by: '222222222222222222',
    proposed_by_name: 'Milo Mod',
    proposed_by_role: 'moderator',
    reviewed_by: null,
    reviewed_by_name: null,
    review_note: null,
    enacted_rule_id: null,
    created_at: '2026-12-07T18:15:00Z',
    reviewed_at: null,
  },
];

function renderAutomodShield(user, address = '/') {
  const metadataValue = {
    textChannels: [{ id: '400000000000000001', name: 'welcome' }],
    roles: [{ id: '500000000000000001', name: 'Members' }],
    guildName: 'WLM Main',
    loading: false,
    error: null,
    refreshMetadata: vi.fn(),
  };

  return render(
    <MemoryRouter initialEntries={[address]}>
      <PreferencesProvider>
        <ToastProvider>
          <GuildMetadataContext.Provider value={metadataValue}>
            <AutomodShield user={user} />
          </GuildMetadataContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('Automod proposal API helpers & navigation gating (Decision 6B)', () => {
  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('allows Admin, Moderator, and Welcome Wagon to access /automod in navigation', () => {
    const automodItem = ALL_NAV_ITEMS.find((item) => item.href === '/automod');
    expect(automodItem).toBeDefined();
    expect(automodItem.allowed({ is_admin: true })).toBe(true);
    expect(automodItem.allowed({ is_admin: false, is_moderator: true })).toBe(true);
    expect(
      automodItem.allowed({ is_admin: false, is_moderator: false, is_welcome_wagon: true })
    ).toBe(true);
    expect(
      automodItem.allowed({ is_admin: false, is_moderator: false, is_welcome_wagon: false })
    ).toBe(false);
  });

  it('shows Welcome Wagon to moderators, who let people in and answer calls for help there', () => {
    const { allowed } = ALL_NAV_ITEMS.find((item) => item.href === '/welcome-wagon');
    expect([{ is_admin: true }, { is_moderator: true }, { is_welcome_wagon: true }, {}].map(allowed))
      .toEqual([true, true, true, false]);
  });

  it('calls exact REST routes and payloads for Automod proposal helpers', async () => {
    api.setActiveGuildId('111111111111111111');
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ proposals: [], eligible_rules: [] }),
    });
    vi.stubGlobal('fetch', fetchMock);

    await api.getAutomodProposals('pending');
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/automod/proposals?status=pending',
      expect.objectContaining({ credentials: 'include' })
    );

    const payload = {
      proposal_kind: 'promote_rule',
      target_rule_id: 11,
      proposed_tier: 'soft',
      rule_payload: null,
      rationale: 'Clean shadow hits for 3 days.',
    };
    await api.createAutomodProposal(payload);
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/automod/proposals',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify(payload),
      })
    );

    await api.approveAutomodProposal(201, 'Looks solid');
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/automod/proposals/201/approve',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ review_note: 'Looks solid' }),
      })
    );

    await api.rejectAutomodProposal(201, 'Too broad');
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/automod/proposals/201/reject',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ review_note: 'Too broad' }),
      })
    );

    await api.withdrawAutomodProposal(201);
    expect(fetchMock).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/automod/proposals/201',
      expect.objectContaining({
        method: 'DELETE',
      })
    );
  });
});

describe('AutomodShield Decision 6B role permissions & proposal workflow', () => {
  let fetchMock;

  beforeEach(() => {
    api.setActiveGuildId('111111111111111111');
    fetchMock = vi.fn(async (url, init = {}) => {
      const method = (init.method || 'GET').toUpperCase();
      if (url.includes('/moderation/raid-mode')) {
        return { ok: true, status: 200, json: async () => ({ active: false }) };
      }
      if (url.includes('/automod/rules') && method === 'GET') {
        return { ok: true, status: 200, json: async () => ({ rules: MOCK_RULES }) };
      }
      if (url.includes('/moderation/escalation') && method === 'GET') {
        return { ok: true, status: 200, json: async () => ({ tiers: [] }) };
      }
      if (url.includes('/automod/proposals') && method === 'GET') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            proposals: MOCK_PROPOSALS,
            eligible_rules: MOCK_ELIGIBLE_RULES,
          }),
        };
      }
      if (url.includes('/automod/proposals') && method === 'POST' && !url.includes('/approve') && !url.includes('/reject')) {
        return {
          ok: true,
          status: 201,
          json: async () => ({
            id: 203,
            status: 'pending',
            ...JSON.parse(init.body),
          }),
        };
      }
      if (url.includes('/approve') && method === 'POST') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            proposal: { ...MOCK_PROPOSALS[1], status: 'approved' },
            rule: { ...MOCK_RULES[0], tier: 'soft' },
          }),
        };
      }
      if (url.includes('/reject') && method === 'POST') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            proposal: { ...MOCK_PROPOSALS[0], status: 'rejected' },
          }),
        };
      }
      if (url.includes('/automod/proposals/') && method === 'DELETE') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            proposal: { ...MOCK_PROPOSALS[0], status: 'withdrawn' },
          }),
        };
      }
      return { ok: true, status: 200, json: async () => ({}) };
    });
    vi.stubGlobal('fetch', fetchMock);
  });

  afterEach(() => {
    api.setActiveGuildId(null);
    vi.restoreAllMocks();
  });

  it('scopes Welcome Wagon to Rule Suggestions only, portals suggestion modal, and lets them submit and withdraw their own suggestions', async () => {
    const user = userEvent.setup();
    const { container } = renderAutomodShield({
      user_id: '333333333333333333',
      display_name: 'Willa Welcomer',
      capabilities: { is_admin: false, is_moderator: false, is_welcome_wagon: true },
    });

    await waitFor(() => {
      expect(screen.getByText('Auto-Ban Phishing Bot')).toBeInTheDocument();
    });

    // Must NOT call moderator-only endpoints
    const fetchedUrls = fetchMock.mock.calls.map(([u]) => u);
    expect(fetchedUrls.some((u) => u.includes('/automod/rules'))).toBe(false);
    expect(fetchedUrls.some((u) => u.includes('/moderation/raid-mode'))).toBe(false);
    expect(fetchedUrls.some((u) => u.includes('/moderation/escalation'))).toBe(false);

    // Must NOT expose Raid Mode, Live Rule Builder, Escalation, or Admin approve/reject buttons
    expect(screen.queryByRole('tab', { name: /Automod Rules/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('tab', { name: /Escalation Ladder/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Activate Raid Mode/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Approve & Enact/i })).not.toBeInTheDocument();

    // Only own proposal (#201 by 333...) has a Withdraw button, not #202 by Milo Mod
    const withdrawButtons = screen.getAllByRole('button', { name: 'Withdraw' });
    expect(withdrawButtons).toHaveLength(1);

    // Withdraw own pending proposal
    await user.click(withdrawButtons[0]);
    const withdrawDialog = screen.getByRole('dialog', { name: 'Withdraw suggestion #201?' });
    expect(container.contains(withdrawDialog)).toBe(false);
    await user.click(within(withdrawDialog).getByRole('button', { name: 'Withdraw Suggestion' }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/guilds/111111111111111111/automod/proposals/201',
        expect.objectContaining({ method: 'DELETE' })
      );
    });

    // Submit a new rule suggestion via portaled modal
    await user.click(screen.getByRole('button', { name: /Suggest Rule for Admins/i }));
    const modal = screen.getByRole('dialog', { name: /Suggest Automod Rule for Admins/i });
    expect(container.contains(modal)).toBe(false);
    expect(document.body.contains(modal)).toBe(true);

    await user.type(within(modal).getByLabelText(/Rule Name/i), 'Welcome Scam Filter');
    await user.type(within(modal).getByLabelText(/Keywords \/ Phrases/i), 'airdrop scam');
    await user.type(
      within(modal).getByLabelText(/Rationale for Admins/i),
      'Repeatedly spotted in welcome lounge over the last hour.'
    );
    await user.click(within(modal).getByRole('button', { name: 'Submit Suggestion' }));

    await waitFor(() => {
      const postCall = fetchMock.mock.calls.find(
        ([u, init]) => u.includes('/automod/proposals') && init?.method === 'POST'
      );
      expect(postCall).toBeDefined();
      const body = JSON.parse(postCall[1].body);
      expect(body.proposal_kind).toBe('create_rule');
      expect(body.proposed_tier).toBe('soft');
      expect(body.rule_payload.name).toBe('Welcome Scam Filter');
      expect(body.rationale).toBe('Repeatedly spotted in welcome lounge over the last hour.');
    });

    // Zero em dashes or en dashes in rendered UI text
    expect(document.body.textContent).not.toMatch(/[—–]/);
  });

  it('opens with the suggestions of staff when a link asks for them', async () => {
    renderAutomodShield({ user_id: '1', capabilities: { is_admin: true } }, '/automod?tab=proposals');
    expect(await screen.findByText('Auto-Ban Phishing Bot')).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: /Suggestions|Proposals/i })).toHaveAttribute('aria-selected', 'true');
  });

  it('restricts non-admin Moderators to shadow CRUD, provides Suggest Promotion / Suggest Rule workflows, and lets them withdraw their own pending suggestion using user_id', async () => {
    const user = userEvent.setup();
    renderAutomodShield({
      user_id: '222222222222222222',
      display_name: 'Milo Mod',
      capabilities: { is_admin: false, is_moderator: true, is_welcome_wagon: false },
    });

    await waitFor(() => {
      expect(screen.getByText('Shadow Scam Watch')).toBeInTheDocument();
    });

    // Rule builder tier select is locked to shadow only
    const tierSelect = screen.getByLabelText('Rollout Tier');
    expect(tierSelect).toBeDisabled();
    expect(within(tierSelect).getAllByRole('option').map((o) => o.value)).toEqual(['shadow']);

    // Direct Promote button is hidden for non-admin Moderator
    expect(screen.queryByRole('button', { name: /^Promote$/i })).not.toBeInTheDocument();

    // Shadow rule can still be edited/deleted directly, while Soft & Enforce rules cannot
    expect(screen.getByRole('button', { name: 'Edit rule Shadow Scam Watch' })).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Delete rule Shadow Scam Watch' })
    ).toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Edit rule Soft Invite Guard' })
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Delete rule Soft Invite Guard' })
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Edit rule Enforce Phishing Ban' })
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', { name: 'Delete rule Enforce Phishing Ban' })
    ).not.toBeInTheDocument();

    // Suggest Promotion buttons exist on shadow & soft rules (2 total)
    const suggestPromoteButtons = screen.getAllByRole('button', { name: /Suggest Promotion/i });
    expect(suggestPromoteButtons).toHaveLength(2);

    // Suggest promoting Shadow Scam Watch
    await user.click(suggestPromoteButtons[0]);
    const modal = screen.getByRole('dialog', { name: /Suggest Rule Promotion for Admins/i });
    await user.type(
      within(modal).getByLabelText(/Rationale for Admins/i),
      'Verified 4 accurate catches in mod log with zero false alarms.'
    );
    await user.click(within(modal).getByRole('button', { name: 'Submit Suggestion' }));

    await waitFor(() => {
      const postCall = fetchMock.mock.calls.find(
        ([u, init]) => u.includes('/automod/proposals') && init?.method === 'POST'
      );
      expect(postCall).toBeDefined();
      const body = JSON.parse(postCall[1].body);
      expect(body.proposal_kind).toBe('promote_rule');
      expect(body.target_rule_id).toBe(11);
      expect(body.proposed_tier).toBe('soft');
    });

    // Switch to Rule Suggestions tab and verify Moderator can withdraw ONLY their own proposal (#202)
    await user.click(screen.getByRole('tab', { name: /Rule Suggestions/i }));
    await waitFor(() => {
      expect(screen.getByText('Promote "Shadow Scam Watch"')).toBeInTheDocument();
    });
    const modWithdrawButtons = screen.getAllByRole('button', { name: 'Withdraw' });
    expect(modWithdrawButtons).toHaveLength(1);

    await user.click(modWithdrawButtons[0]);
    const modWithdrawDialog = screen.getByRole('dialog', { name: 'Withdraw suggestion #202?' });
    await user.click(
      within(modWithdrawDialog).getByRole('button', { name: 'Withdraw Suggestion' })
    );

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/guilds/111111111111111111/automod/proposals/202',
        expect.objectContaining({ method: 'DELETE' })
      );
    });
  });

  it('gives Admins full rule controls, Approve & Enact / Reject queue actions, and clear 403 enforce permission feedback', async () => {
    const user = userEvent.setup();
    renderAutomodShield({
      user_id: '999999999999999999',
      display_name: 'Evey Admin',
      capabilities: { is_admin: true, is_moderator: true, is_welcome_wagon: true },
    });

    await waitFor(() => {
      expect(screen.getByText('Shadow Scam Watch')).toBeInTheDocument();
    });

    // Admin has full tier selector & direct edit/delete/promote controls
    const tierSelect = screen.getByLabelText('Rollout Tier');
    expect(tierSelect).not.toBeDisabled();
    expect(within(tierSelect).getAllByRole('option').map((o) => o.value)).toEqual([
      'shadow',
      'soft',
      'enforce',
    ]);
    expect(screen.getByRole('button', { name: 'Edit rule Soft Invite Guard' })).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Delete rule Enforce Phishing Ban' })
    ).toBeInTheDocument();
    expect(screen.getAllByRole('button', { name: /^Promote$/i })).toHaveLength(2);

    // Switch to Rule Suggestions tab
    await user.click(screen.getByRole('tab', { name: /Rule Suggestions/i }));
    await waitFor(() => {
      expect(screen.getByText('Auto-Ban Phishing Bot')).toBeInTheDocument();
    });

    // Simulate 403 missing Discord Ban Members permission on enforce ban proposal #201
    fetchMock.mockImplementationOnce(async () => ({
      ok: false,
      status: 403,
      headers: new Headers({ 'content-type': 'application/json' }),
      text: async () =>
        JSON.stringify({
          error:
            'Administrator or Discord Ban Members permission is required to enforce a `ban` automod rule.',
          code: 'forbidden',
        }),
    }));

    const approveButtons = screen.getAllByRole('button', { name: /Approve & Enact/i });
    await user.click(approveButtons[0]);
    const enforceDialog = screen.getByRole('dialog', {
      name: /Approve and Enact Suggestion #201/i,
    });
    expect(
      within(enforceDialog).getByText(/requires live Discord Ban Members/i)
    ).toBeInTheDocument();

    await user.click(within(enforceDialog).getByRole('button', { name: /Approve & Enact/i }));

    // Clear 403 permission feedback stays visible inside the modal
    await waitFor(() => {
      expect(
        within(enforceDialog).getByText(/Discord Ban Members permission is required/i)
      ).toBeInTheDocument();
    });

    await user.click(within(enforceDialog).getByRole('button', { name: 'Cancel' }));

    // Approve soft promotion proposal #202 with a review note
    const approveButtonsAfter = screen.getAllByRole('button', { name: /Approve & Enact/i });
    await user.click(approveButtonsAfter[1]);
    const approveDialog = screen.getByRole('dialog', {
      name: /Approve and Enact Suggestion #202/i,
    });
    await user.type(within(approveDialog).getByLabelText(/Review Note/i), 'Approved after review');
    await user.click(within(approveDialog).getByRole('button', { name: /Approve & Enact/i }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/guilds/111111111111111111/automod/proposals/202/approve',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({ review_note: 'Approved after review' }),
        })
      );
    });

    // Reject proposal #201 with a review note
    const rejectButtons = screen.getAllByRole('button', { name: /^Reject$/i });
    await user.click(rejectButtons[0]);
    const rejectDialog = screen.getByRole('dialog', { name: /Reject Suggestion #201/i });
    await user.type(within(rejectDialog).getByLabelText(/Review Note/i), 'Start in shadow first');
    await user.click(within(rejectDialog).getByRole('button', { name: 'Reject Suggestion' }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/guilds/111111111111111111/automod/proposals/201/reject',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({ review_note: 'Start in shadow first' }),
        })
      );
    });
  });

  it('renders "Deleted rule" instead of "Rule #null" when a promote_rule proposal target was deleted and disables Approve while keeping Reject working', async () => {
    const user = userEvent.setup();
    const deletedTargetProposal = {
      id: 205,
      guild_id: '111111111111111111',
      proposal_kind: 'promote_rule',
      target_rule_id: null,
      target_rule_name: null,
      proposed_tier: 'enforce',
      rule_payload: null,
      rationale: 'Rule had clean hits before it was deleted.',
      status: 'pending',
      proposed_by: '222222222222222222',
      proposed_by_name: 'Milo Mod',
      proposed_by_role: 'moderator',
      reviewed_by: null,
      reviewed_by_name: null,
      review_note: null,
      enacted_rule_id: null,
      created_at: '2026-12-07T18:30:00Z',
      reviewed_at: null,
    };

    const baseImpl = fetchMock.getMockImplementation();
    fetchMock.mockImplementation(async (url, init = {}) => {
      const method = (init.method || 'GET').toUpperCase();
      if (url.includes('/automod/proposals') && method === 'GET') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            proposals: [deletedTargetProposal],
            eligible_rules: MOCK_ELIGIBLE_RULES,
          }),
        };
      }
      if (url.includes('/automod/proposals/205/reject') && method === 'POST') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            proposal: { ...deletedTargetProposal, status: 'rejected' },
          }),
        };
      }
      return baseImpl(url, init);
    });

    renderAutomodShield({
      user_id: '999999999999999999',
      display_name: 'Evey Admin',
      capabilities: { is_admin: true, is_moderator: true, is_welcome_wagon: true },
    });

    await waitFor(() => {
      expect(screen.getByText('Shadow Scam Watch')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('tab', { name: /Rule Suggestions/i }));

    await waitFor(() => {
      expect(screen.getByText('Promote Deleted rule')).toBeInTheDocument();
    });
    expect(document.body.textContent).not.toContain('Rule #null');
    expect(
      screen.getByText(/Target rule was deleted and can no longer be promoted/i)
    ).toBeInTheDocument();

    const approveBtn = screen.getByRole('button', { name: /Approve & Enact/i });
    expect(approveBtn).toBeDisabled();

    // Rejecting an orphaned promote_rule proposal still works and modal subtitle says Deleted rule
    await user.click(screen.getByRole('button', { name: /^Reject$/i }));
    const rejectDialog = screen.getByRole('dialog', { name: /Reject Suggestion #205/i });
    expect(
      within(rejectDialog).getByText(/Promote Deleted rule to enforce tier\./i)
    ).toBeInTheDocument();
    expect(rejectDialog.textContent).not.toContain('Rule #null');

    await user.click(within(rejectDialog).getByRole('button', { name: 'Reject Suggestion' }));
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        '/api/guilds/111111111111111111/automod/proposals/205/reject',
        expect.objectContaining({ method: 'POST' })
      );
    });
    expect(document.body.textContent).not.toMatch(/[—–]/);
  });
});
