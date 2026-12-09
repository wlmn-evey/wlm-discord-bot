import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  apiFetch,
  clearRehearsalEvents,
  clearRehearsalStaged,
  deleteRehearsalStaged,
  executeRehearsalGoLive,
  getGuildMetadata,
  getOnboardingDiscovery,
  getRehearsalEvents,
  getRehearsalStaged,
  getRehearsalStatus,
  previewOnboardingGrandfather,
  provisionChannel,
  provisionRole,
  runOnboardingGrandfather,
  setActiveGuildId,
  setRehearsalMode,
  simulateRehearsalMember,
  simulateRehearsalSweeps,
  stageRehearsalAction,
  testPronounRegex,
} from '../api';
import {
  SANDBOX_GUILD_ID,
  SANDBOX_IDS,
  SANDBOX_USER,
  getSandboxSnapshot,
  isSandboxGuildId,
  resetSandboxState,
  simulateSandboxDragBotRoleUp,
  simulateSandboxTrafficBurst,
} from './index';

describe('2,500-Member Interactive Sandbox Engine (Northwind Makers)', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    window.sessionStorage.clear();
    resetSandboxState();
    setActiveGuildId(SANDBOX_GUILD_ID);
    globalThis.fetch = vi.fn(() => {
      throw new Error('Network fetch must never be called in Sandbox mode!');
    });
  });

  afterEach(() => {
    setActiveGuildId(null);
    globalThis.fetch = originalFetch;
  });

  it('initializes realistic 2,500-member Northwind Makers fixtures with exact metrics and hierarchy warning', async () => {
    expect(isSandboxGuildId(SANDBOX_GUILD_ID)).toBe(true);
    expect(isSandboxGuildId('111111111111111111')).toBe(false);
    expect(SANDBOX_USER.is_admin).toBe(true);
    expect(SANDBOX_USER.is_sandbox).toBe(true);

    const meta = await getGuildMetadata(SANDBOX_GUILD_ID, { fresh: true });
    expect(meta.guild_name).toBe('Northwind Makers');
    expect(meta.member_count).toBe(2500);
    expect(meta.rehearsal_mode).toBe(true);
    expect(meta.bot_top_role_position).toBe(4);
    expect(meta.staged_actions).toEqual([]);

    // 3 categories + 10 existing channels; intentionally missing #flag-alerts, Q&A Forum, #ask-a-mod, #suggestions
    expect(meta.channels.filter((c) => c.kind === 'category')).toHaveLength(3);
    expect(meta.channels.filter((c) => c.kind !== 'category')).toHaveLength(10);
    expect(meta.channels.some((c) => c.name === 'flag-alerts')).toBe(false);
    expect(meta.channels.some((c) => c.kind === 'forum')).toBe(false);
    expect(meta.channels.some((c) => c.name === 'ask-a-mod')).toBe(false);
    expect(meta.channels.some((c) => c.name === 'suggestions')).toBe(false);

    const discovery = await getOnboardingDiscovery();
    expect(discovery.preflight.total_members).toBe(2500);
    expect(discovery.preflight.human_members).toBe(2487);
    expect(discovery.preflight.staff_members).toBe(18);
    expect(discovery.preflight.roles_above_bot_count).toBe(5);
    expect(discovery.preflight.roles_above_bot_sample).toContain('Member');
    expect(discovery.member_impact.holding_member_role).toBe(2110);
    expect(discovery.member_impact.missing_member_role_non_staff).toBe(359);
    expect(discovery.member_impact.matching_pronoun_regex).toBe(642);
    expect(discovery.member_impact.missing_pronoun_regex).toBe(1827);

    // Discovery finds existing slots cleanly without false-positiving @Mute Pings
    expect(discovery.suggestions.approval_waiting_room_channel_id.top_suggestion.name).toBe('waiting-room');
    expect(discovery.suggestions.mod_log_channel_id.top_suggestion.name).toBe('mod-log');
    expect(discovery.suggestions.approval_member_role_id.top_suggestion.name).toBe('Member');
    expect(discovery.suggestions.restricted_role_ids.candidates.map((c) => c.name)).toEqual(['Timeout']);
    expect(discovery.suggestions.flag_alert_channel_id.status).toBe('missing');
    expect(discovery.suggestions.qa_default_forum_channel_id.status).toBe('missing');
    expect(discovery.suggestions.ask_mod_parent_channel_id.status).toBe('missing');
    expect(discovery.suggestions.suggestion_board_channel_id.status).toBe('missing');

    // Dragging @Community Bot up resolves the hierarchy warning live
    const dragRes = simulateSandboxDragBotRoleUp();
    expect(dragRes.roles_above_bot_count).toBe(0);
    const updatedDiscovery = await getOnboardingDiscovery();
    expect(updatedDiscovery.preflight.roles_above_bot_count).toBe(0);
    expect(updatedDiscovery.preflight.bot_top_role_position).toBeGreaterThanOrEqual(12);

    // 20 searchable realistic sample members
    const membersRes = await apiFetch('/api/members?q=alex&limit=12');
    expect(membersRes.members[0].display_name).toBe('Alex (they/them)');
    const allMembersRes = await apiFetch('/api/members?limit=50');
    expect(allMembersRes.members).toHaveLength(20);
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });

  it('throws real ApiError 409 on duplicate channel/role provisioning and supports allow_duplicate', async () => {
    await expect(
      provisionChannel({ purpose: 'mod_log', name: 'mod-log', kind: 'text' })
    ).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(409);
      expect(err.code).toBe('channel_already_exists');
      expect(err.data?.existing_channel?.id).toBe(SANDBOX_IDS.CH_MOD_LOG);
      return true;
    });

    await expect(
      provisionRole({ purpose: 'approval_member', name: 'Member' })
    ).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(409);
      expect(err.code).toBe('role_already_exists');
      expect(err.data?.existing_role?.id).toBe(SANDBOX_IDS.ROLE_MEMBER);
      return true;
    });

    const created = await provisionChannel({
      purpose: 'flag_alert',
      name: 'flag-alerts',
      kind: 'text',
      privacy_preset: 'staff_only',
      bind_to_setting: true,
    });
    expect(created.ok).toBe(true);
    expect(created.channel.name).toBe('flag-alerts');
    expect(created.bound_setting).toBe('flag_alert_channel_id');
  });

  it('stages categories, roles, and channels with synthetic IDs and executes dependency-ordered Go Live', async () => {
    // Stage a role first
    const stagedRoleRes = await stageRehearsalAction({
      action_type: 'create_role',
      purpose: 'qa_helper_role',
      setting_key: 'qa_helper_role_id',
      display_name: '@Q&A Helper',
      payload: { name: 'Q&A Helper', color: 0x0d9488, bind_to_setting: true },
    });
    expect(stagedRoleRes.ok).toBe(true);
    expect(stagedRoleRes.role.id).toMatch(/^staged:stg-/);
    expect(stagedRoleRes.role.is_staged).toBe(true);

    // Stage a channel that also stages a new parent category and references the staged role
    const stagedChannelRes = await stageRehearsalAction({
      action_type: 'create_channel',
      purpose: 'flag_alert',
      setting_key: 'flag_alert_channel_id',
      display_name: '#flag-alerts',
      payload: {
        name: 'flag-alerts',
        kind: 'text',
        privacy_preset: 'staff_only',
        create_parent_category: { name: 'Safety Desk', private_to_staff: true },
        staff_role_ids: [stagedRoleRes.role.id],
        bind_to_setting: true,
      },
    });
    expect(stagedChannelRes.ok).toBe(true);
    expect(stagedChannelRes.created_category.is_staged).toBe(true);
    expect(stagedChannelRes.channel.parent_id).toBe(stagedChannelRes.created_category.id);

    // Staging duplicate existing channel throws real ApiError 409
    await expect(
      stageRehearsalAction({
        action_type: 'create_channel',
        purpose: 'mod_log',
        payload: { name: 'mod-log', kind: 'text' },
      })
    ).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(409);
      expect(err.code).toBe('channel_already_exists');
      return true;
    });

    // Save staged channel reference into config before Go Live
    await apiFetch('/api/config', {
      method: 'PUT',
      body: JSON.stringify({ flag_alert_channel_id: stagedChannelRes.channel.id }),
    });

    const stagedList = await getRehearsalStaged();
    expect(stagedList.total).toBe(3); // category + role + channel

    // Execute Go Live
    const goLiveRes = await executeRehearsalGoLive({
      apply_staged: true,
      run_instant_cutoff: true,
      disable_rehearsal_mode: true,
      complete_setup: true,
    });
    expect(goLiveRes.ok).toBe(true);
    expect(goLiveRes.failed_count).toBe(0);
    expect(goLiveRes.rehearsal_mode).toBe(false);
    expect(goLiveRes.setup_completed).toBe(true);
    expect(goLiveRes.marked_approved_count).toBe(2460);
    // Strict dependency order: category -> role -> channel -> instant cutoff
    expect(goLiveRes.steps.map((s) => s.action_type)).toEqual([
      'create_category',
      'create_role',
      'create_channel',
      'grandfather_cutoff',
    ]);

    // Real snowflakes materialized and synthetic references rewritten in config!
    const finalMeta = await getGuildMetadata();
    expect(finalMeta.rehearsal_mode).toBe(false);
    expect(finalMeta.staged_actions).toEqual([]);
    const realFlagAlerts = finalMeta.channels.find((c) => c.name === 'flag-alerts');
    const realSafetyCat = finalMeta.channels.find((c) => c.name === 'Safety Desk' && c.kind === 'category');
    expect(realFlagAlerts).toBeDefined();
    expect(realSafetyCat).toBeDefined();
    expect(realFlagAlerts.parent_id).toBe(realSafetyCat.id);

    const finalCfg = await apiFetch('/api/config');
    expect(finalCfg.flag_alert_channel_id).toBe(realFlagAlerts.id);
    expect(finalCfg.setup_completed).toBe(true);
    expect(finalCfg.approval_grandfathered_before).toBeTruthy();
  });

  it('simulates 2,500-member sweeps, circuit breakers, single-member personas, and Shadow Log traffic', async () => {
    // Enforce-all without cutoff triggers 5% circuit breaker
    const unsafeSweep = await simulateRehearsalSweeps({
      approval_existing_member_policy: 'enforce_all',
      approval_grandfathered_before: null,
    });
    expect(unsafeSweep.guild_human_members).toBe(2487);
    expect(unsafeSweep.pronoun_enforcement.circuit_breaker_triggered).toBe(true);
    expect(unsafeSweep.pronoun_enforcement.would_revert_count).toBeGreaterThan(1000);
    expect(unsafeSweep.pronoun_enforcement.samples.length).toBeGreaterThan(0);

    // New-joins-only policy stays safely below circuit breaker
    const safeSweep = await simulateRehearsalSweeps({
      approval_existing_member_policy: 'new_joins_only',
    });
    expect(safeSweep.pronoun_enforcement.circuit_breaker_triggered).toBe(false);
    expect(safeSweep.pronoun_enforcement.would_revert_count).toBeLessThan(25);
    expect(safeSweep.welcome_wagon.newcomer_role_holders).toBe(84);

    // Single-member simulations (persona + real member + restricted)
    const newcomerSim = await simulateRehearsalMember({
      persona: 'newcomer_no_pronouns',
      scenario: 'join',
    });
    expect(newcomerSim.outcome_badge).toBe('Routed to Waiting Room');
    expect(newcomerSim.discord_previews.length).toBeGreaterThan(0);

    const veteranSim = await simulateRehearsalMember({
      user_id: '999999999999990102', // Jordan (760d veteran)
      scenario: 'enforcement_sweep',
    });
    expect(veteranSim.subject.is_real_member).toBe(true);
    expect(veteranSim.outcome_badge).toBe('Protected (Grandfathered)');

    const restrictedSim = await simulateRehearsalMember({
      persona: 'restricted_member',
      scenario: 'supporter_claim',
    });
    expect(restrictedSim.outcome_badge).toBe('Blocked (Restricted)');

    // Shadow Log initial 6 events + traffic burst (+4) + filtering + clear
    const initialEvents = await getRehearsalEvents();
    expect(initialEvents.total).toBe(6);

    const burst = simulateSandboxTrafficBurst();
    expect(burst).toHaveLength(4);
    const afterBurst = await getRehearsalEvents();
    expect(afterBurst.total).toBe(10);

    const automodOnly = await getRehearsalEvents({ event_type: 'automod_trigger' });
    expect(automodOnly.events.every((e) => e.event_type === 'automod_trigger')).toBe(true);
    expect(automodOnly.total).toBe(2);

    const cleared = await clearRehearsalEvents();
    expect(cleared.deleted).toBe(10);
    expect((await getRehearsalEvents()).total).toBe(0);
  });

  it('supports staging removal, mode toggle warnings, grandfather jobs, regex dry-run, and supporting console routes', async () => {
    const st = await stageRehearsalAction({
      action_type: 'create_channel',
      purpose: 'ask_mod_parent',
      payload: { name: 'ask-a-mod', kind: 'text' },
    });
    const modeOff = await setRehearsalMode(false);
    expect(modeOff.rehearsal_mode).toBe(false);
    expect(modeOff.warning).toMatch(/1 unapplied staged item/i);

    await setRehearsalMode(true);
    const delOne = await deleteRehearsalStaged(st.staged_action.id);
    expect(delOne.deleted).toBe(1);
    const clearAll = await clearRehearsalStaged();
    expect(clearAll.deleted).toBe(0);

    // Grandfather preview + cutoff
    const preview = await previewOnboardingGrandfather({ strategy: 'set_cutoff_only' });
    expect(preview.affected_members).toBe(2460);
    expect(preview.hierarchy_ok).toBe(false);
    const ran = await runOnboardingGrandfather({ mode: 'set_cutoff_only' });
    expect(ran.ok).toBe(true);

    // Pronoun regex dry run
    const regexRes = await testPronounRegex({
      pattern: '\\([^/]+/[^/]+\\)',
      dry_run_guild: true,
      scope: 'all_non_staff',
    });
    expect(regexRes.valid).toBe(true);
    expect(regexRes.guild_checked).toBe(2469);

    // Supporting console routes render cleanly with 0 network fetch calls
    const endpoints = [
      '/api/overview',
      '/api/members/directory',
      '/api/welcome-wagon/new-members',
      '/api/welcome-wagon/queue',
      '/api/welcome-wagon/waiting-room',
      '/api/qa/settings',
      '/api/ask-mod/settings',
      '/api/suggestions/settings',
      '/api/xp/settings',
      '/api/xp/level-rewards',
      '/api/admin/donations/settings',
      '/api/goose/settings',
      '/api/announcements/settings',
      '/api/automod/rules',
      '/api/roles/matrix',
      '/api/channels/studio',
    ];
    for (const ep of endpoints) {
      const res = await apiFetch(ep);
      expect(res).toBeTruthy();
    }

    const status = await getRehearsalStatus();
    expect(status.readiness.checks.length).toBeGreaterThanOrEqual(4);

    // Verify ZERO em dashes or en dashes in serialized sandbox snapshot & status
    const snapshotText = JSON.stringify({ snapshot: getSandboxSnapshot(), status });
    expect(snapshotText).not.toMatch(/[—–]/);
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });
});
