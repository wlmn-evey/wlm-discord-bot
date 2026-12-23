import { describe, expect, it } from 'vitest';
import { createInitialSandboxState } from './sandboxFixtures';
import { handleSupportingSandboxRoute } from './sandboxSupportingRoutes';

function practiceServer() {
  const state = createInitialSandboxState();
  const ask = (method, address, body) => {
    const { pathname, searchParams } = new URL(address, 'http://localhost');
    return handleSupportingSandboxRoute(state, { pathname, searchParams, method, body }).data;
  };
  return {
    get: (address) => ask('GET', address),
    post: (address, body) => ask('POST', address, body),
    home: () => {
      const { kinds, items } = ask('GET', '/api/waiting');
      return { ...kinds.find((row) => row.kind === 'appeal'), items: items.filter((row) => row.kind === 'appeal') };
    },
  };
}

describe('Appeals on the practice server', () => {
  it('lists the same waiting appeals on the home page and on the appeals page', () => {
    const { get, home } = practiceServer();
    const { appeals, total } = get('/api/moderation/appeals?status=pending');
    const { items, ...row } = home();
    expect(row).toMatchObject({ total, who_can: 'you', next_due: appeals[0].timeout_at });
    expect(items.map((item) => item.id)).toEqual(appeals.map((appeal) => String(appeal.id)));
    // One of them is about the visitor's own decision, so someone else has to take it.
    expect(items.map((item) => item.who_can)).toEqual(['you', 'another_moderator']);
  });

  it('shows every appeal with its result, the waiting ones first', () => {
    const { get } = practiceServer();
    const results = get('/api/moderation/appeals').appeals.map((appeal) => appeal.result);
    expect(results).toEqual(['waiting', 'waiting', 'ran_out']);
    expect(get('/api/moderation/appeals?limit=1&offset=1')).toMatchObject({ total: 3, appeals: [{ id: 2 }] });
  });

  it('takes a decision once, and keeps it', () => {
    const { get, post, home } = practiceServer();
    const accept = { status: 'overturned', reason: 'Taylor confirmed it.', dm_user: true };
    const answer = post('/api/moderation/appeals/3/resolve', accept);
    expect(answer).toMatchObject({
      appeal: { result: 'accepted', reviewer_reason: 'Taylor confirmed it.', cannot: null },
      penalty_now: 'had_ended', dm_sent: true,
    });
    expect(home().total).toBe(1);
    const { case: about, comments, appeal } = get('/api/moderation/cases/41');
    expect(about.voided_at).toBeTruthy();
    expect(appeal.result).toBe('accepted');
    expect(comments.at(-1).content).toBe('Appeal #3: Accepted. Taylor confirmed it.');
    expect(() => post('/api/moderation/appeals/3/resolve', accept)).toThrow('Appeal #3 is already closed: Accepted.');
  });

  it('refuses what the appeal said beforehand', () => {
    const { get, post } = practiceServer();
    const own = get('/api/moderation/appeals').appeals.find((appeal) => appeal.cannot?.turn_down);
    expect(() => post(`/api/moderation/appeals/${own.id}/resolve`, { status: 'upheld', reason: 'No' }))
      .toThrow(own.cannot.turn_down);
  });

  it('accepts the waiting appeal when its case is voided', () => {
    const { get, post } = practiceServer();
    post('/api/moderation/cases/38/void', { reason: 'Wrong person' });
    expect(get('/api/moderation/cases/38').appeal).toMatchObject({
      result: 'accepted', reviewer_reason: 'The moderators took this penalty back: Wrong person',
    });
    expect(() => post('/api/moderation/cases/38/void', { reason: 'Again' })).toThrow('already been voided');
  });

  it('lists the cases in the history, and says when there is no such case', () => {
    const { get } = practiceServer();
    expect(get('/api/moderation/logs').logs.map((row) => row.id)).toEqual([41, 38, 29]);
    expect(get('/api/moderation/logs?action=kick&q=ADVERTISED').logs.map((row) => row.id)).toEqual([38]);
    expect(() => get('/api/moderation/cases/7')).toThrow('Case #7 wasn’t found.');
  });
});
