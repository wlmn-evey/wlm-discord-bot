import React from 'react';
import axe from 'axe-core';
import { MemoryRouter } from 'react-router-dom';
import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { DossierContext } from '../context/DossierContext';
import { GuildContext } from '../context/GuildContext';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { ToastProvider } from '../context/ToastProvider';
import { sandboxWaitingAppeals } from '../sandbox/sandboxAppeals';
import { createInitialSandboxState, SANDBOX_IDS } from '../sandbox/sandboxFixtures';
import { handleSupportingSandboxRoute } from '../sandbox/sandboxSupportingRoutes';
import Dashboard from './Dashboard';
import ServerPicker from './ServerPicker';

const guildId = '555111222333444555';
const oak = { guild_id: guildId, name: 'Oak', setup_completed: true };
const overview = {
  guild_id: guildId,
  guild_name: oak.name,
  bot_logged_in: true,
  uptime_seconds: 420,
  total_members: 100,
  cached_members: 100,
  online_members: 42,
  waiting_room_count: 3,
  new_in_town_count: 11,
  ready_for_graduation_count: 1,
  open_flags_count: 1,
  active_locks_count: 2,
  active_ask_mod_count: 1,
  pending_suggestions_count: 1,
  recent_flags: [{
    id: '1', warning_type: 'red', user_id: '917234567891234567', user_name: 'Sky',
    moderator_name: 'Captain', is_active: true, reason: 'Private staff note', created_at: '2026-01-10T12:00:00Z',
  }],
  scheduled_jobs: [],
  sam_channels_count: 0,
  avg_sam_health_score: null,
};

const kind = (name, total = 1, more = {}) => ({
  kind: name, total, now: total, oldest: null, next_due: null, who_can: 'you', ...more,
});

const waitingList = (kinds, incomplete = []) => ({
  guild_id: guildId, checked_at: '2026-12-22T12:00:00Z', kinds, items: [], incomplete,
});

/** What may be missing from the list, all for the same reason. */
const gaps = (why, ...kinds) => kinds.map((name) => ({ kind: name, why }));

/** Answers both requests of the page. An error as an answer makes that request fail. */
function mockHome(waiting, summary = overview) {
  const answers = { '/api/overview': summary, '/api/waiting': waiting };
  const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
    if (answers[path] instanceof Error) throw answers[path];
    return answers[path];
  });
  return { fetch, answers };
}

const refused = () => Object.assign(new Error('Access denied'), { status: 403 });

/** The text as people read it, with a space between two paragraphs. */
const normalized = (element) =>
  [...element.querySelectorAll('p')].map((paragraph) => paragraph.textContent.trim()).join(' ');

async function triageRows() {
  const triage = await screen.findByRole('region', { name: 'Needs Attention Now' });
  return within(triage).queryAllByRole('link');
}

const hoursFromNow = (hours) => new Date(Date.now() + hours * 3600000).toISOString();

function renderHome(capabilities, activeGuild = oak) {
  const openDossier = vi.fn();
  render(
    <MemoryRouter initialEntries={['/g/' + guildId]}>
      <ToastProvider>
        <GuildMetadataContext.Provider value={{ guildId, roles: [] }}>
          <DossierContext.Provider value={{ openDossier, refreshTick: 0 }}>
            <main>
              <Dashboard user={{ guild_id: guildId, capabilities }} activeGuild={activeGuild} />
            </main>
          </DossierContext.Provider>
        </GuildMetadataContext.Provider>
      </ToastProvider>
    </MemoryRouter>
  );
  return openDossier;
}

function picker(value) {
  return (
    <MemoryRouter initialEntries={['/servers']}>
      <ToastProvider>
        <GuildContext.Provider value={{
          connectedGuilds: [], invitableGuilds: [], botClientId: '999', loadedOnce: true,
          ...value,
        }}>
          <main><ServerPicker /></main>
        </GuildContext.Provider>
      </ToastProvider>
    </MemoryRouter>
  );
}

async function checkAccessibility() {
  const results = await axe.run(screen.getByRole('main'), {
    runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'best-practice'] },
    // jsdom does not paint the theme. Shared token contrast checks live in test/a11y.test.jsx.
    rules: { 'color-contrast': { enabled: false } },
  });
  expect(results.violations.map(({ id, nodes }) => [id, nodes.map((node) => node.target)])).toEqual([]);
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.localStorage.clear();
});

describe('staff overview', () => {
  it('puts what this person can do first, scopes links to the server and keeps all shortcuts reachable', async () => {
    const user = userEvent.setup();
    const { fetch } = mockHome(waitingList([
      kind('appeal', 1, { who_can: 'another_moderator' }), kind('waiting_room', 3),
      kind('newcomer', 2, { now: 0 }), kind('question', 1, { now: 0 }), kind('lock', 0),
    ]));
    renderHome({ is_admin: true }, { ...oak, setup_completed: false });
    expect(screen.getByRole('status', { name: 'Loading server overview' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Refresh' })).toBeDisabled();
    expect((await triageRows()).map((link) => link.getAttribute('href'))).toEqual([
      '/welcome-wagon?tab=waiting-room', '/welcome-wagon?show=to_welcome', '/qa', '/moderation?tab=appeals',
      '/configuration',
    ].map((path) => '/g/' + guildId + path));
    for (const path of ['/api/overview', '/api/waiting']) {
      expect(fetch).toHaveBeenCalledWith(path, expect.objectContaining({ guildId }));
    }
    const toggle = screen.getByRole('button', { name: /Quick Shortcuts/ });
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    toggle.focus();
    await user.keyboard('{Enter}');
    expect(toggle).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByRole('link', { name: /Setup & Settings/ })).toHaveAttribute('href', '/g/' + guildId + '/configuration');
  });

  it.each([
    ['flag', '2 channel flags to check', '/moderation?scope=channel'],
    ['ask_mod', '2 private questions waiting for a reply', '/ask-a-mod?show=awaiting_staff'],
    ['appeal', '2 appeals to decide', '/moderation?tab=appeals'],
    ['welcome_help', '2 newcomers the welcome team needs help with', '/welcome-wagon?show=escalated'],
    ['announcement', '2 announcements may not have been sent', '/announcements?show=failed'],
    ['privacy_request', '2 privacy requests to answer', '/privacy-admin'],
    ['waiting_room', '2 members waiting for approval', '/welcome-wagon?tab=waiting-room'],
    ['newcomer', '2 newcomers to welcome', '/welcome-wagon?show=to_welcome'],
    ['question', '2 questions awaiting approval', '/qa'],
    ['answer', '2 answers awaiting approval', '/qa'],
    ['suggestion', '2 suggestions awaiting approval', '/suggestions'],
    ['automod_suggestion', '2 automod changes suggested by staff', '/automod?tab=proposals'],
    ['graduation', '2 members ready to graduate', '/welcome-wagon?tab=ready'],
    ['lock', '2 channels to unlock by hand', '/moderation?tab=locks'],
    ['something_newer', '2 new jobs waiting', ''],
  ])('says what waits and where to do it: %s', async (name, title, path) => {
    mockHome(waitingList([kind(name, 2)]));
    renderHome({ is_admin: true });
    const [row, ...others] = await triageRows();
    expect(others).toEqual([]);
    expect(row).toHaveTextContent(title);
    expect(row).toHaveAttribute('href', '/g/' + guildId + path);
    expect(screen.queryByText(/Nothing is waiting/)).toBeNull();
  });

  it('knows every kind of work that the practice server lists', () => {
    const state = createInitialSandboxState();
    const { data } = handleSupportingSandboxRoute(state, { pathname: '/api/waiting', method: 'GET' });
    expect(data.kinds).toHaveLength(14);
    mockHome({ ...data, guild_id: guildId, kinds: data.kinds.map((row) => ({ ...row, total: 1 })) });
    renderHome({ is_admin: true });
    return waitFor(async () => {
      expect(await triageRows()).toHaveLength(14);
      expect(screen.queryByText('New')).toBeNull();
    });
  });

  it('says since when people wait, when it is due, and what others already took on', async () => {
    mockHome(waitingList([
      kind('ask_mod', 3, { now: 2, oldest: hoursFromNow(-5) }),
      kind('appeal', 1, { oldest: hoursFromNow(-60), next_due: hoursFromNow(12) }),
      kind('privacy_request', 1, { next_due: hoursFromNow(-48) }),
      kind('newcomer', 1, { now: 0, oldest: hoursFromNow(-3) }),
      kind('graduation', 2, { now: 0, oldest: hoursFromNow(-700) }),
    ]));
    renderHome({ is_admin: true });
    const [askMod, appeal, privacy, newcomer, graduation] = await triageRows();
    expect(askMod).toHaveTextContent('1 of them already claimed by someone else. · Oldest: 5h ago');
    expect(appeal).toHaveTextContent('Next deadline: 12h from now');
    expect(privacy).toHaveTextContent('Deadline passed: 2d ago');
    expect(newcomer).toHaveTextContent('Someone else has claimed it. · 3h ago');
    expect(graduation).not.toHaveTextContent('ago');
  });

  it.each([
    ['failed', 'Could not check suggestions. Use Refresh to check again.'],
    ['connecting', 'Could not check suggestions. Use Refresh to check again.'],
    ['not_set_up', 'people may be missing from suggestions.'],
    ['something_newer', 'Could not check suggestions. Use Refresh to check again.'],
  ])('only says that nothing is waiting after it checked everything: %s', async (why, warning) => {
    const user = userEvent.setup();
    const { answers } = mockHome(waitingList([kind('flag', 0)], gaps(why, 'suggestion')));
    renderHome({ is_moderator: true });
    expect(normalized(await screen.findByRole('alert'))).toContain(warning);
    expect(screen.getByText(/not everything could be checked/)).toBeInTheDocument();
    expect(screen.queryByText(/Nothing is waiting/)).toBeNull();
    answers['/api/waiting'] = waitingList([kind('flag', 0), kind('suggestion', 0)]);
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    expect(await screen.findByText('Nothing is waiting for you right now.')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('passes accessibility checks with the staff queues and shortcuts open', async () => {
    const user = userEvent.setup();
    mockHome(
      waitingList([kind('flag', 2, { oldest: hoursFromNow(-2) }), kind('appeal', 1, { next_due: hoursFromNow(9) })], gaps('not_set_up', 'newcomer')),
      { ...overview, avg_sam_health_score: 67, sam_channels_count: 4 }
    );
    renderHome({ is_admin: true });
    await user.click(await screen.findByRole('button', { name: /Quick Shortcuts/ }));
    await checkAccessibility();
  });

  it('hides moderation data from the welcome team and says who can let people in', async () => {
    mockHome(waitingList([kind('waiting_room', 3, { who_can: 'a_moderator' }), kind('newcomer', 2)]));
    renderHome({ is_welcome_wagon: true });
    const [newcomers, waitingRoom] = await triageRows();
    expect(newcomers).toHaveTextContent('2 newcomers to welcome');
    expect(waitingRoom).toHaveTextContent('Only a moderator can approve them.');
    expect(screen.getByRole('link', { name: 'Find a Member' })).toHaveAttribute('href', '/g/' + guildId + '/members');
    expect(screen.queryByRole('link', { name: 'Member Profiles' })).toBeNull();
    expect(screen.queryByText('Private staff note')).toBeNull();
  });

  it('gives moderators access to member profiles and a keyboard path to the flagged member’s dossier', async () => {
    const user = userEvent.setup();
    mockHome(waitingList([]));
    const openDossier = renderHome({ is_moderator: true });
    expect(await screen.findByRole('link', { name: 'Member Profiles' })).toHaveAttribute('href', '/g/' + guildId + '/announcements?tab=profiles');
    expect(screen.queryByRole('link', { name: /Open Setup/ })).toBeNull();
    screen.getByRole('button', { name: 'Open staff dossier for Sky' }).focus();
    await user.keyboard('{Enter}');
    expect(openDossier).toHaveBeenCalledWith(overview.recent_flags[0].user_id, 'Sky');
  });

  it('never reports an empty queue when Discord is offline', async () => {
    mockHome(
      waitingList([], gaps('connecting', 'newcomer', 'graduation')),
      { ...overview, bot_logged_in: false, bot_error: 'bot_disconnected' }
    );
    renderHome({ is_welcome_wagon: true });
    expect(await screen.findByRole('alert')).toHaveTextContent('Discord is disconnected');
    expect(screen.getByRole('alert')).toHaveTextContent('Could not check newcomers and graduations.');
    expect(screen.queryByText(/bot_disconnected|Nothing is waiting/)).toBeNull();
    expect(screen.getByText(/not everything could be checked/)).toBeInTheDocument();
  });

  it('labels partial counts, identifies unavailable checks and preserves usable queues', async () => {
    mockHome(
      waitingList([kind('waiting_room', 3)], [...gaps('failed', 'lock', 'ask_mod'), ...gaps('connecting', 'waiting_room')]),
      { ...overview, cached_members: 60, unavailable_sections: ['jobs'] }
    );
    renderHome({ is_admin: true });
    const warning = await screen.findByRole('alert');
    expect(warning).toHaveTextContent('Loaded 60 of 100 members');
    expect(warning).toHaveTextContent('Some people may be missing from the waiting room.');
    expect(warning).toHaveTextContent('Could not check channel locks, Ask a Mod, and automation history.');
    expect(screen.getByRole('link', { name: /Open Waiting Room/ })).toBeInTheDocument();
  });

  it('does not show a zero for people who could not be counted', async () => {
    mockHome(waitingList([]), {
      ...overview, new_in_town_count: 0, waiting_room_count: 0, unavailable_sections: ['onboarding'],
    });
    renderHome({ is_moderator: true });
    expect(await screen.findByRole('alert')).toHaveTextContent('Could not check the onboarding numbers.');
    const people = screen.getByRole('heading', { name: 'People & Onboarding' }).parentElement;
    const numbers = [...people.querySelectorAll('dd')].map((number) => number.textContent);
    expect(numbers).toEqual(['—Not known right now', '—Not known right now']);
  });

  it.each([
    [{ is_admin: true }, 'Choose it in Setup & Settings.', ['/g/' + guildId + '/configuration']],
    [{ is_welcome_wagon: true }, 'Ask an admin to choose it in Setup & Settings.', []],
  ])('says who can set the role or channel that is missing: %o', async (capabilities, advice, links) => {
    mockHome(waitingList(
      [kind('waiting_room', 2), kind('newcomer', 0)],
      gaps('not_set_up', 'waiting_room', 'newcomer', 'graduation')
    ));
    renderHome(capabilities);
    const warning = await screen.findByRole('alert');
    expect(normalized(warning)).toBe(
      'A role or channel is not set, so people may be missing from the waiting room, newcomers, and graduations. ' + advice
    );
    expect(within(warning).queryAllByRole('link').map((link) => link.getAttribute('href'))).toEqual(links);
    expect((await triageRows())[0]).toHaveTextContent('2 members waiting for approval');
  });

  it('labels stale data on refresh failure and removes it when access is revoked', async () => {
    const user = userEvent.setup();
    const { answers } = mockHome(waitingList([kind('flag', 2)]));
    renderHome({ is_moderator: true });
    await screen.findByText('Private staff note');
    for (const path of ['/api/overview', '/api/waiting']) {
      const works = answers[path];
      answers[path] = new Error('Timed out');
      await user.click(screen.getByRole('button', { name: 'Refresh' }));
      expect(await screen.findByRole('alert')).toHaveTextContent('Showing the last successful check');
      expect(screen.getByText('Private staff note')).toBeInTheDocument();
      expect(screen.getByRole('link', { name: /2 channel flags/ })).toBeInTheDocument();
      answers[path] = refused();
      await user.click(screen.getByRole('button', { name: 'Refresh' }));
      expect(await screen.findByText(/Access denied/)).toBeInTheDocument();
      expect(screen.queryByText('Private staff note')).toBeNull();
      expect(screen.queryByRole('link', { name: /channel flags/ })).toBeNull();
      answers[path] = works;
      await user.click(screen.getByRole('button', { name: 'Try Again' }));
      expect(await screen.findByText('Private staff note')).toBeInTheDocument();
      expect(screen.queryByRole('alert')).toBeNull();
    }
  });

  it('shows the rest of the page when only the list cannot be loaded', async () => {
    mockHome(new Error('Timed out'));
    renderHome({ is_moderator: true });
    expect(await screen.findByRole('alert')).toHaveTextContent('Could not check what is waiting for you.');
    expect(screen.getByText('Private staff note')).toBeInTheDocument();
    expect(screen.queryByText(/Nothing is waiting/)).toBeNull();
  });

  it.each(['/api/overview', '/api/waiting'])('rejects a response for a different guild: %s', async (path) => {
    const { answers } = mockHome(waitingList([kind('flag', 2)]));
    answers[path] = { ...answers[path], guild_id: '555111222333444556' };
    renderHome({ is_admin: true });
    expect(await screen.findByRole('alert')).toHaveTextContent('Could not verify the selected server');
    expect(screen.queryByText('Private staff note')).toBeNull();
    expect(screen.queryByRole('link', { name: /channel flags/ })).toBeNull();
  });

  it('counts only sandbox records staff can actually act on', () => {
    const state = createInitialSandboxState();
    state.config.welcome_graduation_threshold = 80;
    state.sampleMembers = [
      { user_id: '1', role_ids: [SANDBOX_IDS.ROLE_FRESH_FACES], message_count: 80 },
      { user_id: '2', role_ids: [SANDBOX_IDS.ROLE_FRESH_FACES], message_count: 79 },
      { user_id: '3', role_ids: [SANDBOX_IDS.ROLE_WAITING], message_count: 100 },
    ];
    state.modules.askMod.inquiries = ['open', 'claimed', 'resolved'].map((status) => ({ status }));
    const get = (pathname) => handleSupportingSandboxRoute(state, { pathname, method: 'GET' }).data;
    const data = get('/api/overview');
    expect(data).toMatchObject({
      ready_for_graduation_count: 1, new_in_town_count: 2, waiting_room_count: 1,
      active_ask_mod_count: 2, open_flags_count: 0, pending_suggestions_count: 0,
    });
    const waiting = get('/api/welcome-wagon/waiting-room');
    expect(waiting.total).toBe(data.waiting_room_count);
    expect(waiting.members).toHaveLength(waiting.total);
    const newcomers = get('/api/welcome-wagon/new-members');
    expect(newcomers.total).toBe(data.new_in_town_count);
    expect(newcomers.members).toHaveLength(newcomers.total);
    expect(newcomers.ready_count).toBe(data.ready_for_graduation_count);
    expect(get('/api/welcome-wagon/history').total_count).toBe(0);
    const list = get('/api/waiting');
    const totals = Object.fromEntries(list.kinds.map(({ kind: name, total }) => [name, total]));
    expect(totals).toMatchObject({
      ask_mod: 2, waiting_room: waiting.total, newcomer: get('/api/welcome-wagon/queue').total,
      graduation: newcomers.ready_count, flag: 0, appeal: sandboxWaitingAppeals(state).length, lock: 0,
    });
    expect(list.items).toHaveLength(Object.values(totals).reduce((sum, total) => sum + total, 0));
  });
});

describe('server picker', () => {
  it('avoids showing an empty list or generic invite while access is unknown and offers retry on failure', async () => {
    const user = userEvent.setup();
    const refreshGuilds = vi.fn().mockResolvedValue({});
    const { rerender } = render(picker({ refreshGuilds, loadedOnce: false, loading: true }));
    expect(screen.queryByText('No connected servers yet')).toBeNull();
    rerender(picker({ refreshGuilds, loadedOnce: true, error: 'Discord timed out' }));
    expect(screen.getByRole('alert')).toHaveTextContent('Discord timed out');
    expect(screen.queryByText('No connected servers yet')).toBeNull();
    expect(screen.queryByRole('link', { name: /Open Discord Invite Link/ })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refreshGuilds).toHaveBeenCalledOnce();
    rerender(picker({ refreshGuilds, loadedOnce: true, loading: true }));
    expect(screen.queryByText('No connected servers yet')).toBeNull();
    rerender(picker({ refreshGuilds, loadedOnce: true, loading: false }));
    expect(screen.getByText('No connected servers yet')).toBeInTheDocument();
  });

  it('links approved servers directly and suppresses unrestricted Discord invites under an allowlist', () => {
    const invite = { guild_id: '777', name: 'Ash', invite_url: 'https://discord.com/oauth2/authorize?guild_id=777' };
    render(picker({ connectedGuilds: [oak], invitableGuilds: [invite], allowlistEnabled: true }));
    expect(screen.getAllByRole('link')[0]).toHaveAccessibleName(/Open Dashboard for Oak/);
    expect(screen.getByRole('link', { name: /Add Bot for Ash/ })).toHaveAttribute('href', invite.invite_url);
    expect(screen.queryByRole('link', { name: /Open Discord Invite Link/ })).toBeNull();
  });

  it('passes accessibility checks with setup, preview, settings and invite choices visible', async () => {
    const adminOak = { ...oak, capabilities: { is_admin: true } };
    render(picker({
      connectedGuilds: [adminOak, { ...adminOak, name: 'Maple', guild_id: '555111222333444556', setup_completed: false }],
      invitableGuilds: [{ guild_id: '777', name: 'Ash', invite_url: 'https://discord.com/oauth2/authorize?guild_id=777' }],
    }));
    await checkAccessibility();
  });

  it('distinguishes identically named servers by ID and restores focus after clearing the filter', async () => {
    const user = userEvent.setup();
    const connectedGuilds = Array.from({ length: 7 }, (_, i) => ({ ...oak, guild_id: '55511122233344455' + i }));
    render(picker({ connectedGuilds }));
    const search = screen.getByRole('searchbox', { name: /Find a server/ });
    await user.type(search, '4556');
    expect(screen.getAllByRole('link', { name: /Open Dashboard/ })).toHaveLength(1);
    expect(screen.getByRole('link', { name: /Open Dashboard.*4556/ })).toHaveAttribute('href', '/g/' + connectedGuilds[6].guild_id);
    await user.type(search, '7');
    expect(screen.getByText(/No matching servers/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Clear' }));
    expect(search).toHaveFocus();
    expect(screen.getAllByRole('link', { name: /Open Dashboard/ })).toHaveLength(7);
  });
});
