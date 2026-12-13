import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { apiFetch, setActiveGuildId } from '../api';
import {
  getSandboxSnapshot,
  handleSandboxApiDownload,
  resetSandboxState,
  SANDBOX_GUILD_ID,
  SANDBOX_IDS,
} from './index';
import { xpProgress } from './sandboxCommunity';
import { buildSandboxPortableConfigExport } from './sandboxPortability';

const stats = (query = '') => apiFetch('/api/community/stats?' + query);
const post = (path, data) => apiFetch(path, { method: 'POST', body: JSON.stringify(data) });
const put = (path, data) => apiFetch(path, { method: 'PUT', body: JSON.stringify(data) });

describe('Community practice endpoints', () => {
  beforeEach(() => {
    resetSandboxState();
    setActiveGuildId(SANDBOX_GUILD_ID);
    vi.stubGlobal('fetch', vi.fn(() => { throw new Error('Unexpected network call'); }));
  });

  afterEach(() => {
    setActiveGuildId(null);
    vi.unstubAllGlobals();
  });

  it('uses the same XP curve and ranks in the directory, filtered board and CSV', async () => {
    expect(xpProgress(0)).toMatchObject({ level: 1, xp_into_level: 0, xp_for_next_level: 155 });
    expect(xpProgress(200)).toMatchObject({ level: 2, xp_into_level: 45, xp_for_next_level: 220 });
    const all = await stats();
    const directory = await apiFetch('/api/members/directory?sort=xp&dir=desc');
    const top = directory.members[0];
    expect(all.xp_leaderboard[0]).toMatchObject({ rank: 1, user_id: top.id, level: top.level, xp: top.xp });
    const page = await stats('xp_limit=2&xp_offset=3&tomato_category=coins');
    expect(page.xp_leaderboard).toEqual(all.xp_leaderboard.slice(3, 5));
    expect(page).toMatchObject({ selected_tomato_category: 'coins', selected_tomato_board: [], tomato_economy: { total_players: 0 } });
    const week = await stats('xp_window=7d');
    const month = await stats('xp_window=30d');
    expect(week.total_ranked_users).toBeLessThan(month.total_ranked_users);
    expect(month.total_ranked_users).toBeLessThan(all.total_ranked_users);
    const { blob } = await handleSandboxApiDownload({ path: '/api/xp/export.csv?window=7d' });
    const csv = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result);
      reader.onerror = reject;
      reader.readAsText(blob);
    });
    expect(csv).toContain('level,total_xp,period_xp,window');
    expect(csv).not.toContain(top.id);
    expect(csv.trim().split('\n')).toHaveLength(week.total_ranked_users + 1);
    expect(csv).toContain("'" + week.xp_leaderboard[0].user_id);
    expect(csv).toContain(',7d');
  });

  it('round trips role exclusions, multipliers, cap, public choices and portable settings', async () => {
    const role = SANDBOX_IDS.ROLE_MEMBER;
    const path = '/api/xp/multipliers/' + role;
    await put(path, { multiplier: 2 });
    const saved = await put('/api/xp/settings', { excluded_role_ids: [role], admin_daily_award_cap: 100 });
    expect(saved.multipliers).toContainEqual(expect.objectContaining({ role_id: role, multiplier: 2 }));
    expect(saved.excluded_role_ids).toEqual([role]);
    expect((await apiFetch('/api/xp/settings')).excluded_role_ids).toEqual([role]);
    const settings = { enabled: true, show_xp: true, show_tomato: false };
    await put('/api/community/public-leaderboard/settings', settings);
    const exported = buildSandboxPortableConfigExport(getSandboxSnapshot());
    expect(exported.xp.settings).toMatchObject({ admin_daily_award_cap: 100, excluded_role_ids: [role] });
    expect(exported.public_leaderboard).toEqual(settings);
    await expect(apiFetch(path, { method: 'DELETE' })).resolves.toEqual({ role_id: role, deleted: true });
    expect((await apiFetch('/api/xp/settings')).multipliers.some((m) => m.role_id === role)).toBe(false);
  });

  it('enforces award caps and resets recent earnings while keeping an audit history', async () => {
    const member = (await stats('xp_window=7d')).xp_leaderboard[0];
    const path = '/api/community/xp/' + member.user_id;
    await put('/api/xp/settings', { admin_daily_award_cap: 100 });
    await post(path, { action: 'add', amount: 90 });
    await expect(post(path, { action: 'add', amount: 11 })).rejects.toThrow(/daily admin XP cap/);
    const reset = await post(path, { action: 'reset', reason: 'New start' });
    expect(reset).toMatchObject({ old_xp: member.xp + 90, new_xp: 0, new_level: 1 });
    await post(path, { action: 'add', amount: 10 });
    const week = await stats('xp_window=7d');
    expect(week.xp_leaderboard.find((r) => r.user_id === member.user_id)).toMatchObject({ xp: 10, period_xp: 10 });
    const ledger = await apiFetch('/api/xp/ledger?source=user_reset&user_id=' + member.user_id);
    expect(ledger.entries).toMatchObject([{ source: 'user_reset', reason: 'New start', amount: -reset.old_xp }]);
  });

  it('requires a fresh reset preview, consumes the token and updates all ranking windows', async () => {
    const preview = await post('/api/xp/reset/guild/preview');
    const reset = (token) => post('/api/xp/reset/guild', { confirmation_token: token });
    await expect(reset('wrong')).rejects.toThrow(/Preview/);
    expect((await stats()).total_ranked_users).toEqual(preview.affected_users);
    await expect(reset(preview.confirmation_token)).resolves.toMatchObject({
      users_reset: preview.affected_users, total_xp_cleared: preview.total_xp,
    });
    await expect(reset(preview.confirmation_token)).rejects.toThrow(/Preview/);
    expect((await stats()).xp_leaderboard).toHaveLength(0);
    expect((await stats('xp_window=30d')).xp_leaderboard).toHaveLength(0);
    expect((await apiFetch('/api/xp/ledger?source=reset')).total).toBe(preview.affected_users);
  });
});
