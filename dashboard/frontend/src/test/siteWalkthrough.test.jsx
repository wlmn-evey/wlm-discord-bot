import React from 'react';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { BrowserRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import App from '../App';
import { setActiveGuildId } from '../api';
import { SANDBOX_GUILD_ID, SANDBOX_GUILD_NAME } from '../sandbox/constants';
import { resetSandboxState } from '../sandbox/sandboxEngine';

afterEach(() => {
  setActiveGuildId(null);
  window.history.replaceState({}, '', '/');
  window.sessionStorage.removeItem('wlm_setup_skipped_' + SANDBOX_GUILD_ID);
  vi.unstubAllGlobals();
});

const pages = [
  ['', SANDBOX_GUILD_NAME],
  ['members', 'Member Directory'],
  ['welcome-wagon', 'Welcome Team'],
  ['moderation', 'Flags & Moderation'],
  ['automod', 'Automod & Raid Shield'],
  ['sam-reports', 'Channel Health'],
  ['community', /Community|XP|Tomato/],
  ['goose', 'Goose Chaos Events'],
  ['qa', 'Community Q&A'],
  ['suggestions', 'Suggestion Box'],
  ['ask-a-mod', 'Ask a Mod'],
  ['roles-permissions', 'Roles & Permissions'],
  ['channels', 'Channels & Categories Studio'],
  ['announcements', 'Announcements & Profiles'],
  ['announcements?tab=profiles', 'Announcements & Profiles'],
  ['donations', 'Supporters & Donations'],
  ['privacy-admin', 'Privacy & Data Requests'],
  ['audit-log', 'Admin Audit Log'],
  ['configuration', 'Setup & Settings'],
  ['rehearsal', 'Rehearsal Studio'],
];

function openPracticePage(page) {
  window.sessionStorage.clear();
  window.sessionStorage.setItem('wlm_setup_skipped_' + SANDBOX_GUILD_ID, 'true');
  resetSandboxState();
  const path = '/g/' + SANDBOX_GUILD_ID + (page ? '/' + page : '');
  window.history.replaceState({}, '', path);
  vi.stubGlobal('scrollTo', vi.fn());
  const unexpected = [];
  vi.stubGlobal('fetch', vi.fn(async url => {
    if (url === '/api/status') {
      return Response.json({ auth_required: true, oauth_configured: true, missing_config: [] });
    }
    if (url === '/api/auth/me') return Response.json({}, {status: 401});
    unexpected.push(url);
    throw new Error('Unexpected network request: ' + url);
  }));
  render(
    <BrowserRouter>
      <App />
    </BrowserRouter>
  );
  return { unexpected, path };
}

it.each(pages)('loads the practice dashboard at /%s', async (page, title) => {
  const { unexpected, path } = openPracticePage(page);
  await waitFor(() => {
    const region = document.getElementById('main-content');
    const heading = region?.querySelector('h1');
    expect(heading?.textContent.trim()).toMatch(title);
    expect(region.querySelector('[aria-label="Loading section"]')).toBeNull();
    expect(region.textContent).not.toMatch(/ran into a snag|something went wrong/i);
  }, { timeout: 5000 });
  expect(window.location.pathname).toBe(path.split('?')[0]);
  if (page === 'donations') expect(screen.queryByText('Member Claim Page')).toBeNull();
  if (page === 'announcements?tab=profiles') {
    await screen.findByRole('button', { name: 'Inspect profile for Alex' });
  }
  expect(unexpected).toEqual([]);
}, 15000);

it('opens profiles from the dashboard without exposing details before inspection', async () => {
  const { unexpected, path } = openPracticePage('');
  const home = await screen.findByRole('main', {}, { timeout: 5000 });
  const link = await within(home).findByRole('link', { name: 'Member Profiles' });
  expect(link).toHaveAttribute('href', path + '/announcements?tab=profiles');
  fireEvent.click(link);
  const inspect = await screen.findByRole('button', { name: 'Inspect profile for Alex' });
  expect(home).toHaveFocus();
  expect(screen.queryByText('America/New_York')).toBeNull();
  inspect.focus();
  fireEvent.click(inspect);
  const dialog = await screen.findByRole('dialog', { name: 'Member profile details' });
  expect(await within(dialog).findByText('America/New_York')).toBeVisible();
  fireEvent.click(within(dialog).getByRole('button', { name: 'Close profile detail' }));
  await waitFor(() => expect(inspect).toHaveFocus());
  expect(screen.queryByText('America/New_York')).toBeNull();
  expect(unexpected).toEqual([]);
}, 15000);

it('keeps a settings draft until staff confirm leaving Ask a Mod', async () => {
  const { unexpected, path } = openPracticePage('ask-a-mod');
  fireEvent.click(await screen.findByRole('tab', { name: /Settings & Panel/i }, { timeout: 5000 }));
  const note = await screen.findByLabelText(/Custom Welcome Note/);
  fireEvent.change(note, { target: { value: 'Welcome to the help channel.' } });
  const members = document.querySelector('a[href="/g/' + SANDBOX_GUILD_ID + '/members"]');
  expect(members).toBeTruthy();
  fireEvent.click(members);
  await screen.findByText(/unsaved Ask a Mod settings/);
  fireEvent.click(screen.getByRole('button', { name: 'Stay Here' }));
  expect(window.location.pathname).toBe(path);
  expect(note).toHaveValue('Welcome to the help channel.');
  fireEvent.click(members);
  fireEvent.click(await screen.findByRole('button', { name: 'Discard Changes' }));
  expect(await screen.findByRole('heading', { name: 'Member Directory', level: 1 })).toBeVisible();
  expect(unexpected).toEqual([]);
}, 15000);

it('keeps the same account and server through profile creation, Member Hub and editing', async () => {
  const guild = { guild_id: '200000000000000002', name: 'Sample server', is_primary: true };
  const member = {
    guild_id: guild.guild_id, user_id: '300000000000000003', username: 'river',
    display_name: 'River', is_guild_member: true,
  };
  const requests = [];
  let profile = null;
  const query = '?guild_id=' + guild.guild_id;
  window.history.replaceState({}, '', '/profile' + query);
  vi.stubGlobal('scrollTo', vi.fn());
  vi.stubGlobal('fetch', vi.fn(async (url, opts) => {
    if (url === '/api/member/guilds') {
      return Response.json({ guilds: [guild], primary_guild_id: guild.guild_id });
    }
    requests.push({ url, guild: opts.headers['X-WLM-Guild-Id'], method: opts.method });
    if (url === '/api/member/me' + query) return Response.json(member);
    if (url === '/api/member/profile' + query) {
      if (opts.method === 'PUT') {
        const { edit_version, ...fields } = JSON.parse(opts.body);
        if (edit_version !== 'initial') return Response.json({}, { status: 409 });
        profile = { ...fields, guild_id: guild.guild_id, user_id: member.user_id };
      }
      return Response.json({
        user_id: member.user_id, guild_id: guild.guild_id, is_guild_member: true, profile,
        has_saved_profile: Boolean(profile), edit_version: profile ? 'saved' : 'initial',
        birthday_announcements_enabled: false, birthday_opted_out: true,
      });
    }
    if (url === '/api/member/portal' + query) {
      return Response.json({
        ...member, guild_name: guild.name, xp: { xp_opted_out: true }, tomato: { game_opted_out: true },
        appeals: { recent_cases: [] }, qa: { recent_questions: [] }, supporter_privacy: {},
        profile: { has_profile: Boolean(profile), display_name: profile?.display_name },
      });
    }
    throw new Error('Unexpected request: ' + url);
  }));
  render(<BrowserRouter><App /></BrowserRouter>);
  const input = await screen.findByLabelText(/Display Name/, {}, { timeout: 5000 });
  fireEvent.change(input, { target: { value: 'Willow' } });
  const hub = screen.getByRole('link', { name: 'My Hub' });
  fireEvent.click(hub);
  fireEvent.click(await screen.findByRole('button', { name: 'Keep editing' }));
  expect(input).toHaveValue('Willow');
  fireEvent.click(screen.getByRole('button', { name: 'Create Profile' }));
  await screen.findByText('Profile saved');
  fireEvent.click(hub);
  const edit = await screen.findByRole('link', { name: 'Edit your profile' });
  expect(edit).toHaveAttribute('href', '/profile' + query);
  expect(screen.getByText('Willow')).toBeVisible();
  fireEvent.click(edit);
  expect(await screen.findByLabelText(/Display Name/)).toHaveValue('Willow');
  expect(requests.filter(req => req.method === 'PUT')).toHaveLength(1);
  expect(requests.every(req => req.guild === guild.guild_id && req.url.endsWith(query))).toBe(true);
}, 15000);
