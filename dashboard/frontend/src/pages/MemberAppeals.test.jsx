import React from 'react';
import { MemoryRouter, useLocation } from 'react-router-dom';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import MemberAppeals from './MemberAppeals';

const GUILD = '111111111111111111';
const SISTER_GUILD = '222222222222222222';

const caseRow = (id, more) => ({
  id, action: 'timeout', reason: 'Kept posting links', created_at: '2026-12-20T00:00:00Z',
  already_appealed: false, appeal_result: null, ...more,
});
const appealRow = (id, caseId, result, more) => ({
  id, case_id: caseId, action: 'timeout', reason: 'I had been asked to share it.', result,
  reviewer_reason: null, created_at: '2026-12-20T00:00:00Z', timeout_at: '2026-12-23T00:00:00Z',
  resolved_at: result === 'waiting' ? null : '2026-12-21T00:00:00Z', ...more,
});

function answer({ cases = [caseRow(42), caseRow(43)], appeals = [], signedIn = true } = {}) {
  const sent = [];
  vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
    if (path === '/api/member/me') {
      if (!signedIn) throw Object.assign(new Error('Please sign in.'), { status: 401 });
      return { user_id: '999999999999999999', display_name: 'Alex', guild_id: options.guildId || GUILD, is_guild_member: false };
    }
    if (path === '/api/member/guilds') {
      return {
        primary_guild_id: GUILD,
        guilds: [{ guild_id: GUILD, name: 'Home', is_primary: true }, { guild_id: SISTER_GUILD, name: 'Sister', is_primary: false }],
      };
    }
    if (path === '/api/member/appeals' && options.method === 'POST') {
      sent.push(JSON.parse(options.body));
      const about = cases.find((row) => row.id === sent.at(-1).case_id);
      Object.assign(about, { already_appealed: true, appeal_result: 'waiting' });
      appeals.push(appealRow(7, about.id, 'waiting'));
      return {};
    }
    if (path === '/api/member/appeals') return { guild_id: options.guildId || GUILD, cases, appeals };
    throw new Error(`Unexpected request: ${path}`);
  });
  return sent;
}

function open(address) {
  let location;
  function Address() {
    location = useLocation();
    return null;
  }
  const { unmount } = render(
    <MemoryRouter initialEntries={[address]}>
      <PreferencesProvider>
        <ToastProvider>
          <Address />
          <MemberAppeals />
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
  return Object.assign(() => new URLSearchParams(location.search), { unmount });
}

const form = (id) => screen.findByLabelText(`Appeal explanation for Case #${id}`);

describe('Following a link to a case', () => {
  afterEach(() => vi.restoreAllMocks());

  it('opens the form for that case, and lets go of it once the appeal is sent', async () => {
    const user = userEvent.setup();
    const sent = answer();
    const query = open(`/appeals?guild_id=${GUILD}&case=43`);
    const text = await form(43);
    expect(text).toHaveFocus();
    expect(screen.queryByLabelText('Appeal explanation for Case #42')).toBeNull();

    await user.type(text, 'I had been asked to share it.');
    await user.click(screen.getByRole('button', { name: 'Submit Appeal' }));

    await screen.findByText('Appeal submitted for Case #43.');
    expect(sent).toEqual([{ case_id: 43, reason: 'I had been asked to share it.' }]);
    expect(query().get('case')).toBeNull();
    expect(query().get('guild_id')).toBe(GUILD);
    expect(await screen.findAllByText('Waiting for a decision')).toHaveLength(2);
  });

  it.each([
    ['gives it back to the same person', '999999999999999999', '&case=42', 'I had been asked to share it.'],
    ['opens the case again if they came another way', '999999999999999999', '', 'I had been asked to share it.'],
    ['gives nothing to someone else', '888888888888888888', '&case=42', ''],
  ])('keeps what someone wrote if their sign-in ran out, and %s', async (_, userId, comesBackTo, expected) => {
    const user = userEvent.setup();
    answer();
    const signedIn = api.apiFetch.getMockImplementation();
    let expired = false;
    let who = '999999999999999999';
    api.apiFetch.mockImplementation(async (path, options = {}) => {
      if (options.method === 'POST') expired = true;
      if (expired) throw Object.assign(new Error('Please sign in.'), { status: 401 });
      const found = await signedIn(path, options);
      return path === '/api/member/me' ? { ...found, user_id: who } : found;
    });
    const { unmount } = open(`/appeals?guild_id=${GUILD}&case=42`);
    await user.type(await form(42), 'I had been asked to share it.');
    await user.click(screen.getByRole('button', { name: 'Submit Appeal' }));
    await screen.findByText(/what you wrote will still be there/);
    unmount();

    expired = false;
    who = userId;
    open(`/appeals?guild_id=${GUILD}${comesBackTo}`);
    await waitFor(async () => expect(await form(42)).toHaveValue(expected));
    expect(sessionStorage.getItem('wlm_unsent_appeal')).toBeNull();
  });

  it('comes back to the same case after signing in', async () => {
    answer({ signedIn: false });
    open(`/appeals?guild_id=${GUILD}&case=42`);
    const link = await screen.findByRole('link', { name: /Discord/ });
    const back = new URL(new URL(link.href).searchParams.get('return_to'), 'http://localhost');
    expect(back.pathname).toBe('/appeals');
    expect(Object.fromEntries(back.searchParams)).toEqual({ case: '42', guild_id: GUILD });
  });

  it('keeps the case when the server is filled in, but not when another one is picked', async () => {
    const user = userEvent.setup();
    answer();
    const query = open('/appeals?case=42');
    await form(42);
    await waitFor(() => expect(query().get('guild_id')).toBe(GUILD));
    expect(query().get('case')).toBe('42');

    await user.selectOptions(screen.getByRole('combobox'), SISTER_GUILD);
    await waitFor(() => expect(query().get('guild_id')).toBe(SISTER_GUILD));
    expect(query().get('case')).toBeNull();
  });

  it.each([
    ['it was already appealed', {
      cases: [caseRow(42, { already_appealed: true, appeal_result: 'turned_down' })],
      appeals: [appealRow(5, 42, 'turned_down')],
    }, 'You already appealed Case #42: Turned down.'],
    ['its appeal was accepted, so it is gone', {
      cases: [], appeals: [appealRow(5, 42, 'accepted')],
    }, 'You already appealed Case #42: Accepted.'],
    ['it is not one of theirs', { cases: [caseRow(43)] }, 'Case #42 isn’t among your cases in this server.'],
  ])('says why there is no form when %s', async (why, answers, explanation) => {
    answer(answers);
    open(`/appeals?guild_id=${GUILD}&case=42`);
    expect(await screen.findByText(new RegExp(explanation))).toBeVisible();
    expect(screen.queryByRole('textbox')).toBeNull();
  });

  it.each(['', 'abc', '-1', '4.2', '0'])('takes no notice of a case like “%s”', async (number) => {
    answer();
    open(`/appeals?guild_id=${GUILD}&case=${number}`);
    await screen.findByRole('button', { name: 'Appeal Case #42' });
    expect(screen.queryByRole('textbox')).toBeNull();
    expect(screen.queryByText(/isn’t among your cases/)).toBeNull();
  });

  it('asks before it throws away what someone wrote about another case', async () => {
    const user = userEvent.setup();
    answer();
    const query = open(`/appeals?guild_id=${GUILD}&case=42`);
    await user.type(await form(42), 'About 42');
    await user.click(screen.getByRole('button', { name: 'Appeal Case #43' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: /Discard/ }));
    expect(await form(43)).toHaveValue('');
    expect(query().get('case')).toBe('43');
  });
});

describe('How an appeal stands', () => {
  afterEach(() => vi.restoreAllMocks());

  it.each([
    ['waiting', 'Waiting for a decision', /Answer by/],
    ['turned_down', 'Turned down', /Closed/],
    ['ran_out', 'Not decided in time', /Nobody decided about it within 72 hours, so the timeout stands\./],
    ['partly_accepted', 'Partly accepted', /Closed/],
    ['accepted', 'Accepted', /Closed/],
  ])('reads the right way round: %s', async (result, label, detail) => {
    answer({ cases: [], appeals: [appealRow(5, 42, result, { reviewer_reason: result === 'accepted' ? 'You were right.' : null })] });
    open(`/appeals?guild_id=${GUILD}`);
    expect(await screen.findByText(label)).toBeVisible();
    expect(screen.getByText(detail)).toBeVisible();
    expect(screen.queryAllByText('You were right.')).toHaveLength(result === 'accepted' ? 1 : 0);
    // "Upheld" says that the penalty was, not the appeal.
    expect(document.body).not.toHaveTextContent(/upheld|overturned|reduced/i);
  });
});
