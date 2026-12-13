import React from 'react';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { Link, MemoryRouter } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import MemberPrivacySettings from './MemberPrivacySettings';
import MemberProfile from './MemberProfile';
import PublicPrivacyRequest from './PublicPrivacyRequest';

const A = '100000000000000001';
const B = '200000000000000002';
const me = { user_id: '300000000000000003', guild_id: A, username: 'sample', display_name: 'Sample', is_guild_member: true };
const guilds = [
  { name: 'First server', guild_id: A, is_primary: true },
  { name: 'Second server', guild_id: B },
];

function mockRequests(handle) {
  return vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options = {}) => {
    if (path === '/api/member/me') return { ...me, guild_id: options.guildId ?? A };
    if (path === '/api/member/guilds') return { guilds, primary_guild_id: A };
    return handle(path, options);
  });
}

function mount(page, path) {
  return render(
    <MemoryRouter initialEntries={[path + '?guild_id=' + A]}>
      <PreferencesProvider>
        <ToastProvider>
          <Link to={path + '?guild_id=' + A}>Go to A</Link>
          <Link to={path + '?guild_id=' + B}>Go to B</Link>
          {page}
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

afterEach(() => vi.restoreAllMocks());

describe('Public data requests', () => {
  const schema = {
    request_types: [
      { value: 'access', label: 'Get a copy' },
      { value: 'erasure', label: 'Delete my data' },
    ],
  };

  it('lets people retry loading the form and focuses errors and confirmation after submit', async () => {
    let ready = false;
    let finish;
    mockRequests((path, options) => {
      if (!ready) throw new Error('Request options are unavailable');
      if (options.method === 'POST') return new Promise((resolve) => { finish = resolve; });
      return { ...schema, guild_id: A };
    });
    mount(<PublicPrivacyRequest />, '/privacy/request');
    expect(await screen.findByRole('alert')).toHaveTextContent('Request options are unavailable');
    ready = true;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    const id = await screen.findByLabelText(/Your Discord User ID/);
    const submit = screen.getByRole('button', { name: 'Submit Data Request' });
    fireEvent.change(id, { target: { value: 'test' } });
    fireEvent.click(submit);
    expect(await screen.findByRole('alert')).toHaveFocus();
    fireEvent.change(id, { target: { value: '123456789012345678' } });
    fireEvent.click(submit);
    expect(id).toBeDisabled();
    expect(screen.getByLabelText(/Additional Details/)).toBeDisabled();
    finish({ message: 'Submitted' });
    await screen.findByText('Request Received');
    expect(document.activeElement).toHaveTextContent('Request Received');
  });

  it('clears drafts and pins submission to the destination verified by the schema', async () => {
    const submitted = vi.fn();
    mockRequests((path, options) => {
      if (options.method === 'POST') {
        submitted(options.guildId, JSON.parse(options.body));
        return { message: 'Done' };
      }
      return { ...schema, guild_id: options.guildId, guild_name: 'Server ' + options.guildId };
    });
    mount(<PublicPrivacyRequest />, '/privacy/request');
    fireEvent.change(await screen.findByLabelText(/Your Discord User ID/), {
      target: { value: '123456789012345678' },
    });
    fireEvent.change(screen.getByLabelText(/Discord Username/), { target: { value: 'test-user' } });
    fireEvent.change(screen.getByLabelText(/Additional Details/), { target: { value: 'A-only note' } });
    fireEvent.click(screen.getByRole('radio', { name: 'Delete my data' }));
    fireEvent.click(screen.getByText('Go to B'));
    expect(screen.getByRole('dialog')).toHaveAccessibleName('Discard your request draft?');
    expect(screen.queryByDisplayValue('A-only note')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Submit Data Request' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
    expect(await screen.findByDisplayValue('A-only note')).toBeVisible();
    expect(screen.getByRole('radio', { name: 'Delete my data' })).toBeChecked();
    fireEvent.click(screen.getByText('Go to B'));
    fireEvent.click(screen.getByRole('button', { name: 'Discard and switch' }));

    const id = await screen.findByLabelText(/Your Discord User ID/);
    expect(id).toHaveValue('');
    expect(screen.getByLabelText(/Discord Username/)).toHaveValue('');
    expect(screen.getByLabelText(/Additional Details/)).toHaveValue('');
    expect(screen.getByRole('radio', { name: 'Get a copy' })).toBeChecked();
    const submit = screen.getByRole('button', { name: 'Submit Data Request' });
    expect(submit).toHaveAccessibleDescription(expect.stringContaining(B));
    expect(submitted).not.toHaveBeenCalled();
    fireEvent.change(id, { target: { value: '123456789012345678' } });
    fireEvent.click(submit);
    expect(submitted).toHaveBeenCalledWith(B, expect.objectContaining({
      discord_username: null, notes: null, request_type: 'access',
    }));
    await screen.findByText('Request Received');
    fireEvent.click(screen.getByText('Go to A'));
    expect(await screen.findByLabelText(/Additional Details/)).toHaveValue('');
  });

  it.each([null, B])('blocks submission with a missing or mismatched destination (%s)', async (guildId) => {
    mockRequests(() => ({ ...schema, guild_id: guildId }));
    mount(<PublicPrivacyRequest />, '/privacy/request');
    expect(await screen.findByRole('alert')).toHaveTextContent(/could not verify the destination/);
    expect(screen.queryByRole('button', { name: 'Submit Data Request' })).toBeNull();
  });

  it('aborts the old schema and ignores a late response after a switch', async () => {
    let finish;
    let oldSignal;
    mockRequests((path, { guildId, signal }) => {
      if (guildId === A) {
        oldSignal = signal;
        return new Promise((resolve) => { finish = resolve; });
      }
      return { ...schema, guild_id: B };
    });
    mount(<PublicPrivacyRequest />, '/privacy/request');
    fireEvent.click(screen.getByText('Go to B'));
    const button = await screen.findByRole('button', { name: 'Submit Data Request' });
    expect(oldSignal.aborted).toBe(true);
    finish({ ...schema, guild_id: A });
    await waitFor(() => expect(button).toHaveAccessibleDescription(expect.stringContaining(B)));
  });
});

describe('Member profiles', () => {
  it('supports deletion during a pause without resuming edits', async () => {
    let exists = true;
    const fetch = mockRequests((path, { method }) => {
      if (method === 'DELETE') {
        exists = false;
        return { deleted: true };
      }
      return { user_id: me.user_id, guild_id: A, paused: true, has_saved_profile: exists, profile: null };
    });
    mount(<MemberProfile />, '/profile');
    await screen.findByText('Your profile is paused');
    expect(screen.queryByRole('button', { name: 'Save Profile' })).toBeNull();
    expect(screen.queryByLabelText(/Display Name/)).toBeNull();
    expect(screen.getByRole('link', { name: 'Re-enable in Privacy Settings' }))
      .toHaveAttribute('href', '/privacy?guild_id=' + A);
    fireEvent.click(screen.getByRole('button', { name: 'Delete Profile' }));
    fireEvent.click(screen.getByRole('button', { name: 'Delete My Profile' }));
    await screen.findByText(/no saved profile/);
    expect(screen.queryByRole('button', { name: 'Delete Profile' })).toBeNull();
    expect(fetch).toHaveBeenCalledWith('/api/member/profile', expect.objectContaining({
      method: 'DELETE', guildId: A,
    }));
    expect(fetch.mock.calls.filter(([, options]) => options.method)).toHaveLength(1);
  });

  it('preserves drafts through successful and failed birthday preference changes', async () => {
    const fetch = mockRequests((path, { method }) => {
      if (method === 'POST') return {};
      if (method === 'DELETE') throw new Error('Resume failed');
      return {
        user_id: me.user_id, guild_id: A, profile: { display_name: 'Saved name' }, birthday_opted_out: false,
        birthday_announcements_enabled: true, guild_timezone: 'UTC',
      };
    });
    mount(<MemberProfile />, '/profile');
    fireEvent.change(await screen.findByDisplayValue('Saved name'), { target: { value: 'My draft' } });
    fireEvent.change(screen.getByLabelText(/Bio \(optional/), { target: { value: 'Draft text' } });
    expect(screen.getByLabelText(/Location/)).toHaveAccessibleName(/visible to profile staff/);
    expect(screen.getByText(/Staff who manage profiles can see this date/)).toBeVisible();
    fireEvent.click(screen.getByRole('button', { name: 'Opt Out of Birthday Wishes' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Resume Birthday Wishes' }));
    await screen.findByText('Resume failed');
    expect(screen.getByDisplayValue('My draft')).toBeVisible();
    expect(screen.getByDisplayValue('Draft text')).toBeVisible();
    expect(screen.getByText('Unsaved changes')).toBeVisible();
    expect(fetch.mock.calls.filter(([path]) => path === '/api/member/profile')).toHaveLength(1);
  });
});

describe('Member privacy choices', () => {
  it('hides controls for a different server and recovers after a saved change fails to reload', async () => {
    let responseGuild = B;
    let paused = false;
    let offline = false;
    const save = vi.fn();
    mockRequests((path, options) => {
      if (options.method === 'DELETE') {
        save(path, options.guildId);
        paused = true;
        offline = true;
        return { revoked: true };
      }
      if (offline) throw new Error('Offline');
      return {
        guild_id: responseGuild,
        consent_options: [{ key: 'profile_data', active: !paused, paused, label: 'Community Profile' }],
      };
    });
    mount(<MemberPrivacySettings />, '/privacy');
    expect(await screen.findByRole('alert')).toHaveTextContent(/account or server changed/);
    expect(screen.queryByRole('button', { name: 'Pause profile' })).toBeNull();
    responseGuild = A;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Pause profile' }));
    expect(await screen.findByText(/Your privacy change was saved/)).toBeVisible();
    expect(screen.queryByRole('button', { name: 'Pause profile' })).toBeNull();
    offline = false;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByRole('button', { name: 'Resume profile' })).toBeVisible();
    expect(screen.getByRole('link', { name: 'Manage paused profile' })).toHaveAttribute('href', '/profile?guild_id=' + A);
    expect(save).toHaveBeenCalledExactlyOnceWith('/api/member/privacy/consents/profile_data', A);
  });

  it.each([true, false])('requires confirmation before clearing census data (consent active %s)', async (active) => {
    let paused = false;
    const remove = vi.fn();
    mockRequests((path, options) => {
      if (options.method === 'DELETE') {
        paused = true;
        remove(path, options.guildId);
        return { revoked: true };
      }
      return {
        guild_id: A,
        privacy_scope_shared: true,
        network_name: 'Network',
        privacy_scope_guild_count: 3,
        census_role_cleanup_pending: paused,
        consent_options: [{ key: 'census_data', active, paused, label: 'Census' }],
      };
    });
    mount(<MemberPrivacySettings />, '/privacy');
    const button = await screen.findByRole('button', { name: 'Delete answers and pause census' });
    fireEvent.click(button);
    const dialog = screen.getByRole('dialog');
    expect(dialog).toHaveAccessibleDescription(/all 3 linked servers in Network/);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(button);
    const confirm = screen.getByRole('button', { name: 'Delete answers and pause' });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    await screen.findByText(/Census role cleanup is pending/);
    expect(remove).toHaveBeenCalledTimes(1);
    expect(remove).toHaveBeenCalledWith('/api/member/privacy/consents/census_data', A);
  });

  it('sends the matching token once and shows pending Discord cleanup after erasure', async () => {
    const calls = [];
    const summary = { total_deleted: 4, total_anonymized: 2, total_exempt: 1, steps: [] };
    mockRequests((path, options) => {
      if (path === '/api/member/privacy/state') return { guild_id: A };
      const request = JSON.parse(options.body);
      calls.push(request);
      if (!request.confirm) return { summary, preview_token: 'bound-token' };
      return { summary, deleted: true, session_cleared: false, discord_cleanup_pending: true };
    });
    mount(<MemberPrivacySettings />, '/privacy');
    fireEvent.click(await screen.findByRole('button', { name: 'Preview This Server Deletion' }));
    fireEvent.click(await screen.findByRole('button', { name: /Delete My Data for This Server/ }));
    fireEvent.click(screen.getByRole('button', { name: 'Delete This Server Data' }));
    await screen.findByText(/Discord cleanup is still pending/);
    expect(calls).toEqual([
      { confirm: false, scope: 'guild' },
      { confirm: true, scope: 'guild', preview_token: 'bound-token' },
    ]);
  });

  it('refuses to offer confirmation if the server did not bind the preview', async () => {
    mockRequests((path) => path === '/api/member/privacy/state' ? { guild_id: A } : { summary: {} });
    mount(<MemberPrivacySettings />, '/privacy');
    fireEvent.click(await screen.findByRole('button', { name: 'Preview This Server Deletion' }));
    await screen.findByText(/could not verify your deletion preview/i);
    expect(screen.queryByRole('button', { name: /Delete My Data for This Server/ })).toBeNull();
  });

  it('requires a new preview if the previous token expired', async () => {
    const tokens = [];
    let previews = 0;
    mockRequests((path, options) => {
      if (path === '/api/member/privacy/state') return { guild_id: A };
      const request = JSON.parse(options.body);
      if (!request.confirm) return { summary: { steps: [] }, preview_token: 'token-' + ++previews };
      tokens.push(request.preview_token);
      throw new Error('Your preview expired. Preview again.');
    });
    mount(<MemberPrivacySettings />, '/privacy');
    for (let i = 0; i < 2; i++) {
      fireEvent.click(await screen.findByRole('button', { name: 'Preview This Server Deletion' }));
      fireEvent.click(await screen.findByRole('button', { name: /Delete My Data for This Server/ }));
      fireEvent.click(screen.getByRole('button', { name: 'Delete This Server Data' }));
      await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    }
    expect(tokens).toEqual(['token-1', 'token-2']);
    expect(screen.queryByRole('button', { name: /Delete My Data for This Server/ })).toBeNull();
  });

  it('shows the failed CSV section and allows a complete retry', async () => {
    mockRequests(() => ({ guild_id: A }));
    const download = vi.spyOn(api, 'apiDownload')
      .mockRejectedValueOnce(new Error('CSV export incomplete. Failed sections include profile. Retry or download JSON for details.'))
      .mockResolvedValueOnce('complete.csv');
    mount(<MemberPrivacySettings />, '/privacy');
    fireEvent.click(await screen.findByRole('button', { name: 'Download CSV' }));
    await screen.findByText(/CSV export incomplete.*profile/);
    expect(screen.queryByText(/^Downloaded /)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Download CSV' }));
    await screen.findByText('Downloaded complete.csv.');
    expect(download).toHaveBeenCalledTimes(2);
  });
});
