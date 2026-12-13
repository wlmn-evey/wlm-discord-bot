import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Route, Routes, useNavigate } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import axe from 'axe-core';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import MemberProfile from './MemberProfile';

const A = '100000000000000001';
const B = '200000000000000002';
const me = { user_id: '300000000000000003', display_name: 'River', username: 'river', is_guild_member: true };
const guilds = [{ guild_id: A, name: 'First server' }, { guild_id: B, name: 'Second server' }];
const emptyRevision = '5c'.repeat(32);
const fresh = {
  user_id: me.user_id, guild_id: A, is_guild_member: true, edit_version: emptyRevision, has_saved_profile: false,
  birthday_announcements_enabled: true, birthday_opted_out: false, guild_timezone: 'UTC', profile: null,
};

function saved(gid = A) {
  return {
    ...fresh,
    guild_id: gid,
    has_saved_profile: true,
    edit_version: 'v1',
    profile: {
      guild_id: gid,
      user_id: me.user_id,
      display_name: gid === A ? 'Willow' : 'Aspen',
      birthday_month: 1,
      birthday_day: 31,
    },
  };
}

function setup(handle, path = '/profile?guild_id=' + A) {
  const calls = vi.spyOn(api, 'apiFetch').mockImplementation(async (url, opts = {}) => {
    if (url === '/api/member/me') return { ...me, guild_id: opts.guildId ?? A };
    if (url === '/api/member/guilds') return { guilds, primary_guild_id: A };
    return handle(url, opts);
  });
  function Page() {
    const nav = useNavigate();
    return (
      <>
        <button onClick={() => nav(-1)}>Go back</button>
        <MemberProfile />
      </>
    );
  }
  const { container } = render(
    <MemoryRouter initialEntries={['/profile?guild_id=' + B, path]}>
      <PreferencesProvider>
        <ToastProvider>
          <Routes>
            <Route path="/profile" element={<Page />} />
            <Route path="/privacy" element={<div>Privacy destination</div>} />
          </Routes>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
  return { calls, container };
}

const button = (name) => screen.getByRole('button', { name });
const change = (node, value) => fireEvent.change(node, { target: { value } });
afterEach(() => vi.restoreAllMocks());

describe('Member profile journeys', () => {
  it.each([undefined, '400000000000000004'])('rejects an unverified empty profile when the account changed (%s)', async id => {
    setup(() => ({ ...fresh, user_id: id }));
    expect(await screen.findByRole('alert')).toHaveTextContent('verify the account and server');
    expect(screen.queryByLabelText(/Display Name/)).toBeNull();
  });

  it('loads the primary once, previews locally, then creates the pinned profile and uses the returned version', async () => {
    const { calls } = setup((url, opts) => {
      if (!opts.method) return fresh;
      const fields = JSON.parse(opts.body);
      return { ...saved(), profile: fields, edit_version: 'v2' };
    }, '/profile');
    await screen.findByText('No profile saved yet');
    expect(calls.mock.calls.filter(([url]) => url === '/api/member/profile')).toHaveLength(1);
    expect(screen.getByLabelText(/Display Name/)).toHaveValue('River');
    change(screen.getByLabelText(/Pronouns/), 'they/them');
    change(screen.getByLabelText(/Bio \(optional/), 'Hello!');
    change(screen.getByLabelText(/Custom Avatar/), 'https://cdn.discordapp.com/avatars/custom.png');
    fireEvent.click(button('Preview profile'));
    const region = screen.getByRole('region', { name: 'Profile preview' });
    expect(region).toHaveFocus();
    const preview = within(region);
    expect(preview.getByText('they/them')).toBeVisible();
    expect(preview.getByText('Hello!')).toBeVisible();
    expect(region.querySelector('img')).toBeNull();
    expect(calls.mock.calls.filter(([, opts]) => opts.method)).toHaveLength(0);
    fireEvent.click(button('Create Profile'));
    await screen.findByText('Profile saved');
    const save = calls.mock.calls.find(([, opts]) => opts.method === 'PUT')[1];
    expect(save.guildId).toBe(A);
    expect(JSON.parse(save.body)).toMatchObject({
      edit_version: emptyRevision, display_name: 'River', pronouns: 'they/them', bio: 'Hello!',
      birthday_month: null, birthday_day: null,
    });
    expect(button('Save Profile')).toBeDisabled();
    change(screen.getByLabelText(/Display Name/), '  Oaks  ');
    fireEvent.click(button('Save Profile'));
    await screen.findByDisplayValue('Oaks');
    expect(JSON.parse(calls.mock.calls.at(-1)[1].body)).toMatchObject({ edit_version: 'v2' });
  });

  it('never substitutes a different day and makes clearing a birthday explicit', async () => {
    const { calls } = setup((_url, opts) => {
      if (!opts.method) return { ...saved(), privacy_scope_shared: true, network_name: 'Linked' };
      return { ...saved(), profile: JSON.parse(opts.body) };
    });
    const month = await screen.findByLabelText('Birthday month');
    const day = screen.getByLabelText('Birthday day');
    expect(button('Opt Out of Birthday Wishes')).toHaveAccessibleDescription(/immediately across linked servers in Linked/);
    change(month, '2');
    expect(day).toHaveValue('');
    fireEvent.click(button('Save Profile'));
    expect(day).toHaveFocus();
    expect(day).toHaveAccessibleDescription(/Choose a day/);
    expect(calls.mock.calls.filter(([, opts]) => opts.method)).toHaveLength(0);
    change(day, '29');
    expect(screen.getByText(/posts go out on February 28/)).toBeVisible();
    fireEvent.click(button('Clear birthday'));
    expect(day).toBeDisabled();
    expect(screen.getByText(/Save your profile to remove/)).toBeVisible();
    fireEvent.click(button('Save Profile'));
    await screen.findByText('Profile saved');
    expect(JSON.parse(calls.mock.calls.at(-1)[1].body)).toMatchObject({
      birthday_month: null, birthday_day: null, edit_version: 'v1',
    });
  });

  it('focuses invalid fields, disallows invalid avatar URLs and preserves a draft through a failed save', async () => {
    let finish;
    const { calls } = setup((_url, opts) => {
      if (!opts.method) return saved();
      return new Promise((_resolve, reject) => { finish = reject; });
    });
    const name = await screen.findByLabelText(/Display Name/);
    const avatar = screen.getByLabelText(/Custom Avatar/);
    change(name, '   ');
    fireEvent.click(button('Save Profile'));
    expect(name).toHaveFocus();
    expect(name).toHaveAccessibleDescription(/Enter the name/);
    change(name, 'My name');
    change(avatar, 'https://example.org/not-discord.png');
    fireEvent.click(button('Save Profile'));
    expect(avatar).toHaveFocus();
    expect(avatar).toHaveAttribute('aria-invalid', 'true');
    expect(calls.mock.calls.filter(([, opts]) => opts.method)).toHaveLength(0);
    change(avatar, '');
    fireEvent.click(button('Save Profile'));
    expect(name).toBeDisabled();
    expect(button('Sign Out')).toBeDisabled();
    await act(async () => { finish(new Error('Save unavailable')); });
    expect(screen.getByRole('alert')).toHaveTextContent('Save unavailable');
    expect(name).toBeEnabled();
    expect(name).toHaveValue('My name');
    expect(button('Save Profile')).toBeEnabled();
  });

  it('guards sign out, server selection, navigation, reload and history with a keyboard-accessible discard action', async () => {
    const user = userEvent.setup();
    const { calls } = setup((_url, opts) => saved(opts.guildId));
    const name = await screen.findByLabelText(/Display Name/);
    change(name, 'Sensitive draft');
    const close = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(close);
    expect(close.defaultPrevented).toBe(true);
    await user.click(button('Sign Out'));
    await waitFor(() => expect(button('Discard and sign out')).toBeVisible());
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(name).toHaveValue('Sensitive draft');
    expect(calls.mock.calls.filter(([url]) => url.includes('logout'))).toHaveLength(0);
    await user.click(screen.getByRole('link', { name: 'Privacy' }));
    await user.click(button('Keep editing'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(name).toHaveValue('Sensitive draft');
    await user.click(button('Go back'));
    await user.click(button('Keep editing'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(name).toHaveValue('Sensitive draft');
    await user.selectOptions(screen.getByLabelText('Select Discord server'), B);
    expect(screen.getByRole('dialog')).toHaveAccessibleDescription(/First server/);
    expect(calls.mock.calls.filter(([, opts]) => opts.guildId === B)).toHaveLength(0);
    await user.click(button('Discard and leave'));
    await screen.findByDisplayValue('Aspen');
    expect(screen.queryByDisplayValue('Sensitive draft')).toBeNull();
    expect(screen.queryByText('Unsaved changes')).toBeNull();
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(true);
  });

  it.each(['save', 'delete'])('on stale %s, stops the action, preserves the draft and offers a reviewed reload', async (kind) => {
    let changed = false;
    const { calls } = setup((_url, opts) => {
      if (opts.method) {
        changed = true;
        throw Object.assign(new Error('Changed'), { status: 409, code: 'profile_changed' });
      }
      return changed ? fresh : saved();
    });
    const name = await screen.findByLabelText(/Display Name/);
    change(name, 'My draft');
    if (kind === 'save') fireEvent.click(button('Save Profile'));
    else {
      fireEvent.click(button('Delete Profile'));
      fireEvent.click(button('Delete My Profile'));
      expect(calls).toHaveBeenCalledWith('/api/member/profile?edit_version=v1', expect.objectContaining({
        guildId: A, method: 'DELETE',
      }));
    }
    await screen.findByText(/changed elsewhere/);
    expect(name).toHaveValue('My draft');
    expect(button('Save Profile')).toBeDisabled();
    fireEvent.click(button('Reload saved profile'));
    fireEvent.click(button('Discard and reload'));
    await screen.findByText('No profile saved yet');
    expect(screen.queryByDisplayValue('My draft')).toBeNull();
  });

  it('allows a former member to review and delete their own record without promising editing', async () => {
    let deleted = false;
    setup((_url, opts) => {
      if (opts.method === 'DELETE') { deleted = true; return { deleted: true }; }
      return { ...(deleted ? fresh : saved()), is_guild_member: false };
    });
    await screen.findByText('Only current members can edit a profile');
    expect(screen.getByText('Willow')).toBeVisible();
    expect(screen.queryByLabelText(/Display Name/)).toBeNull();
    fireEvent.click(button('Delete Profile'));
    fireEvent.click(button('Delete My Profile'));
    await screen.findByText('You have no saved profile on this server.');
    expect(screen.queryByText('Willow')).toBeNull();
  });

  it('offers a safe retry if the server or account in the response does not match', async () => {
    let attempts = 0;
    setup(() => {
      attempts += 1;
      if (attempts === 1) return saved(B);
      if (attempts === 2) return { ...saved(), profile: { ...saved().profile, user_id: '999999999999999999' } };
      return saved();
    });
    await screen.findByText(/could not verify the account/);
    expect(screen.queryByDisplayValue('Aspen')).toBeNull();
    fireEvent.click(button('Retry'));
    await screen.findByText(/could not verify the account/);
    expect(screen.queryByDisplayValue('Willow')).toBeNull();
    fireEvent.click(button('Retry'));
    await screen.findByDisplayValue('Willow');
  });

  it('does not fall back to the default server for a malformed link', async () => {
    const { calls } = setup(() => fresh, '/profile?guild_id=&guild_id=' + A);
    expect(await screen.findByRole('alert')).toHaveTextContent('invalid server ID');
    expect(calls).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText('Open your default profile'));
    await screen.findByText('No profile saved yet');
  });

  it('clears sensitive drafts on session expiry and preserves the selected server for sign-in', async () => {
    setup((_url, opts) => {
      if (opts.method) throw Object.assign(new Error('Expired'), { status: 401 });
      return saved(B);
    }, '/profile?guild_id=' + B);
    const bio = await screen.findByLabelText(/Bio \(optional/);
    change(bio, 'A private draft');
    fireEvent.click(button('Save Profile'));
    const login = await screen.findByRole('link', { name: 'Sign in with Discord' });
    expect(new URL(login.href).searchParams.get('return_to')).toBe('/profile?guild_id=' + B);
    expect(screen.queryByDisplayValue('A private draft')).toBeNull();
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(true);
  });

  it('restores the last saved details on discard and leaves immediate birthday choices intact', async () => {
    setup((_url, opts) => opts.method === 'POST' ? { created: true } : saved());
    const input = await screen.findByLabelText(/Display Name/);
    change(input, 'Temporary');
    fireEvent.click(button('Opt Out of Birthday Wishes'));
    await screen.findByText('You paused birthday wishes.');
    fireEvent.click(button('Discard edits'));
    fireEvent.click(button('Discard changes'));
    expect(input).toHaveValue('Willow');
    expect(screen.getByText('You paused birthday wishes.')).toBeVisible();
    expect(button('Save Profile')).toBeDisabled();
  });

  it('keeps the editor and preview free of axe accessibility violations', async () => {
    const { container } = setup(() => saved());
    fireEvent.click(await screen.findByRole('button', { name: 'Preview profile' }));
    await waitFor(() => expect(screen.getByRole('region', { name: 'Profile preview' })).toBeVisible());
    const result = await axe.run(container.querySelector('main'), {
      runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] },
      rules: { 'color-contrast': { enabled: false } },
    });
    expect(result.violations.map(({ id }) => id)).toEqual([]);
  });
});
