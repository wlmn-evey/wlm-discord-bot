import React from 'react';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, expect, it, vi } from 'vitest';
import * as api from '../api';
import { DossierProvider } from '../context/DossierProvider';
import { GuildMetadataContext } from '../context/GuildMetadataContext';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import MemberDossierDrawer from '../components/MemberDossierDrawer';
import AnnouncementsProfiles from './AnnouncementsProfiles';

const guildId = '111222333444555666';
const member = { user_id: '444555666777888999', display_name: 'Sam' };
const details = {
  profile: { ...member, guild_id: guildId, location: 'Ottawa', birthday_month: 2, birthday_day: 29 },
  birthday_opted_out: true,
};
const detailPath = `/api/admin/member-profiles/${member.user_id}`;

function renderProfiles({
  admin = false,
  metadata = {},
  onDirtyChange,
  inspect = () => details,
  scheduled = () => ({ data: [], pagination: { total: 0 } }),
  visible = true,
  address = '?tab=profiles',
  settings = () => ({ settings: {}, total_profiles: 1, scheduled_counts: { pending: 2, failed: 3, posted: 0 } }),
} = {}) {
  const user = { capabilities: { is_moderator: true, is_admin: admin } };
  const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
    if (path.startsWith('/api/admin/member-profiles?')) return { data: [member], pagination: { total: 1 } };
    if (path === detailPath) return inspect(options);
    if (path === '/api/announcements/settings') return settings(options);
    if (path === '/api/announcements/birthdays/run') return { skipped_reason: 'Nobody to celebrate today.' };
    if (path.startsWith('/api/announcements/scheduled?')) return scheduled();
    if (path === `/api/members/${member.user_id}`) {
      return {
        user_id: member.user_id, in_guild: false, has_community_profile: visible,
        notes: [], warnings: [], recent_mod_logs: [],
      };
    }
    return null;
  });
  render(
    <MemoryRouter initialEntries={[`/g/${guildId}/announcements${address}`]}>
      <PreferencesProvider>
        <ToastProvider>
          <GuildMetadataContext.Provider value={{ guildId, roles: [], channels: [], getRole: () => null, ...metadata }}>
            <DossierProvider>
              <AnnouncementsProfiles user={user} onDirtyChange={onDirtyChange} />
              <MemberDossierDrawer user={user} />
            </DossierProvider>
          </GuildMetadataContext.Provider>
        </ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
  return fetch;
}

afterEach(() => vi.restoreAllMocks());

it('opens with the announcements that were not sent when a link asks for them', async () => {
  const fetch = renderProfiles({ admin: true, address: '?show=failed' });
  expect(await screen.findByText(/No failed scheduled announcements/)).toBeInTheDocument();
  const lists = fetch.mock.calls.map(([path]) => path).filter((path) => path.includes('/scheduled?'));
  expect(lists).not.toHaveLength(0);
  for (const path of lists) expect(path).toContain('status=failed');
});

it('opens the list behind a number from another tab', async () => {
  renderProfiles({ admin: true, address: '?tab=profiles' });
  fireEvent.click(await screen.findByRole('button', { name: /Failed Delivery/ }));
  expect(await screen.findByText(/No failed scheduled announcements/)).toBeInTheDocument();
  expect(screen.getByRole('tab', { name: /Scheduled Announcements/ })).toHaveAttribute('aria-selected', 'true');
});

it('opens the admin profile tab directly and requests personal fields only on inspection', async () => {
  const fetch = renderProfiles({ admin: true });
  const inspect = await screen.findByRole('button', { name: 'Inspect profile for Sam' });
  expect(screen.getByRole('tab', { name: /Scheduled Announcements 2/i })).toBeInTheDocument();
  expect(screen.getByRole('tab', { name: /Member Profiles/i })).toHaveAttribute('aria-selected', 'true');
  expect(screen.getByRole('link', { name: 'Member Directory' })).toHaveAttribute('href', `/g/${guildId}/members`);
  expect(fetch.mock.calls.some(([path]) => path === detailPath)).toBe(false);
  fireEvent.click(inspect);
  const profile = within(screen.getByRole('dialog', { name: 'Member profile details' }));
  expect(await profile.findByText('Ottawa')).toBeInTheDocument();
  expect(profile.getByText('February 29')).toBeInTheDocument();
  expect(profile.getByText('Opted out of announcements')).toBeInTheDocument();
  expect(fetch).toHaveBeenCalledWith(detailPath, expect.objectContaining({ guildId }));
  fireEvent.click(profile.getByRole('button', { name: 'Open Staff Dossier' }));
  expect(await screen.findByText('View profile details')).toBeInTheDocument();
  expect(screen.queryByText('Ottawa')).toBeNull();
});

it('opens nested profile details from a moderator dossier and closes just that dialog on Escape', async () => {
  const fetch = renderProfiles();
  fireEvent.click(await screen.findByRole('button', { name: 'Open dossier for Sam' }));
  const inspect = await screen.findByRole('button', { name: 'View profile details' });
  expect(fetch.mock.calls.some(([path]) => path === detailPath || path.startsWith('/api/announcements/'))).toBe(false);
  inspect.focus();
  fireEvent.click(inspect);
  expect(await screen.findByText('Ottawa')).toBeInTheDocument();
  fireEvent.keyDown(window, { key: 'Escape' });
  expect(screen.queryByText('Ottawa')).toBeNull();
  expect(screen.getByRole('dialog', { name: 'Staff dossier for Sam' })).toBeInTheDocument();
  await waitFor(() => expect(inspect).toHaveFocus());
});

it('hides the inspection control when a profile is unavailable', async () => {
  const fetch = renderProfiles({ visible: false });
  fireEvent.click(await screen.findByRole('button', { name: 'Open dossier for Sam' }));
  expect(await screen.findByText('Membership unconfirmed')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'View profile details' })).toBeNull();
  expect(fetch.mock.calls.some(([path]) => path === detailPath)).toBe(false);
});

it('withholds mismatched detail responses and lets staff retry without losing their place', async () => {
  const inspect = vi.fn()
    .mockResolvedValueOnce({ profile: { ...details.profile, guild_id: '777888999000111222' } })
    .mockResolvedValueOnce(details);
  renderProfiles({ inspect });
  fireEvent.click(await screen.findByRole('button', { name: 'Inspect profile for Sam' }));
  expect(await screen.findByText(/Could not verify the member/)).toBeInTheDocument();
  expect(screen.queryByText('Ottawa')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(await screen.findByText('Ottawa')).toBeInTheDocument();
});

it('keeps defaults out of failed settings loads and preserves drafts across tab changes', async () => {
  const settings = vi.fn()
    .mockRejectedValueOnce(new Error('Unavailable'))
    .mockResolvedValue({ settings: { guild_timezone: 'UTC' } });
  const dirty = vi.fn();
  renderProfiles({ admin: true, settings, onDirtyChange: dirty });
  await screen.findByRole('button', { name: 'Inspect profile for Sam' });
  fireEvent.click(screen.getByRole('tab', { name: /Birthdays & Settings/i }));
  expect(screen.queryByRole('button', { name: 'Save Settings' })).toBeNull();
  fireEvent.click(await screen.findByRole('button', { name: 'Retry settings' }));
  const timezone = await screen.findByLabelText('Server Timezone');
  fireEvent.change(timezone, { target: { value: 'America/New_York' } });
  fireEvent.click(screen.getByRole('tab', { name: /Member Profiles/i }));
  fireEvent.click(screen.getByRole('tab', { name: /Birthdays & Settings/i }));
  expect(screen.getByLabelText('Server Timezone')).toHaveValue('America/New_York');
  expect(settings).toHaveBeenCalledTimes(2);
  expect(dirty).toHaveBeenLastCalledWith(true);
  fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }));
  expect(await screen.findByLabelText('Server Timezone')).toHaveValue('UTC');
  expect(dirty).toHaveBeenLastCalledWith(false);
});

it('signals edited announcement drafts and lets staff return to the composer after Escape', async () => {
  const dirty = vi.fn();
  renderProfiles({ admin: true, onDirtyChange: dirty });
  await screen.findByRole('button', { name: 'Inspect profile for Sam' });
  fireEvent.click(screen.getByRole('button', { name: 'Schedule Announcement' }));
  expect(dirty).toHaveBeenLastCalledWith(false);
  fireEvent.change(screen.getByLabelText('Message Content'), { target: { value: 'Keep this draft' } });
  expect(dirty).toHaveBeenLastCalledWith(true);
  fireEvent.keyDown(window, { key: 'Escape' });
  fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
  expect(screen.getByLabelText('Message Content')).toHaveValue('Keep this draft');
  fireEvent.click(screen.getByRole('button', { name: 'Close composer' }));
  fireEvent.click(screen.getByRole('button', { name: 'Discard draft' }));
  expect(screen.queryByLabelText('Message Content')).toBeNull();
  expect(dirty).toHaveBeenLastCalledWith(false);
});

it('shows in-flight delivery without edit actions and removes stale rows when the next filter fails', async () => {
  const scheduled = vi.fn().mockResolvedValueOnce({
    data: [{
      id: 17,
      status: 'sending',
      content: 'A studio update',
      mention_mode: 'none',
      channel_name: 'updates',
    }],
    pagination: { total: 1 },
  }).mockRejectedValueOnce(new Error('Status unavailable'));
  renderProfiles({ admin: true, scheduled });
  fireEvent.click(await screen.findByRole('tab', { name: /Scheduled Announcements/i }));
  expect(await screen.findByText('Sending')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Edit' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: /^Failed \(/i }));
  expect(await screen.findByText('Status unavailable')).toBeInTheDocument();
  expect(screen.queryByText('A studio update')).toBeNull();
  expect(screen.queryByText(/No failed scheduled announcements/i)).toBeNull();
});

it('preserves the saved announcement fields on a timezone edit and clears the dirty signal after saving', async () => {
  const dirty = vi.fn();
  const saved = {
    scheduled_announcements_enabled: true,
    birthday_announcements_enabled: false,
    birthday_channel_id: '111222333444555666',
    guild_timezone: 'UTC',
    birthday_announce_hour: 0,
    birthday_message_template: 'Happy birthday {mentions}!',
  };
  const settings = vi.fn((options) => ({
    settings: options?.method === 'PUT' ? JSON.parse(options.body) : saved,
  }));
  renderProfiles({ admin: true, settings, onDirtyChange: dirty });
  fireEvent.click(await screen.findByRole('tab', { name: /Birthdays & Settings/i }));
  const timezone = await screen.findByLabelText('Server Timezone');
  fireEvent.change(timezone, { target: { value: 'America/Chicago' } });
  expect(dirty).toHaveBeenLastCalledWith(true);
  fireEvent.click(screen.getByRole('button', { name: 'Save Settings' }));
  await waitFor(() => expect(dirty).toHaveBeenLastCalledWith(false));
  const request = settings.mock.calls.find(([options]) => options.method === 'PUT')[0];
  expect(JSON.parse(request.body)).toEqual({ ...saved, guild_timezone: 'America/Chicago' });
  expect(screen.getByLabelText('Server Timezone')).toHaveValue('America/Chicago');
});

it('confirms the live channel and rehearsal behavior before a manual birthday post', async () => {
  const id = '111222333444555777';
  const run = '/api/announcements/birthdays/run';
  const fetch = renderProfiles({
    admin: true,
    metadata: { botConnected: true, channels: [{ id, name: 'celebrations', kind: 'text' }] },
    settings: () => ({ settings: {
      birthday_channel_id: id, birthday_announcements_enabled: true, guild_timezone: 'UTC',
    } }),
  });
  fireEvent.click(await screen.findByRole('tab', { name: /Birthdays & Settings/i }));
  const trigger = await screen.findByRole('button', { name: 'Post birthday wishes now' });
  fireEvent.click(trigger);
  const warning = await screen.findByText(/#celebrations immediately, even in Rehearsal Mode/);
  await waitFor(() => expect(warning).toBeVisible());
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(screen.queryByRole('button', { name: 'Post to Discord' })).toBeNull();
  expect(fetch.mock.calls.some(([path]) => path === run)).toBe(false);
  fireEvent.click(trigger);
  fireEvent.click(await screen.findByRole('button', { name: 'Post to Discord' }));
  expect(fetch).toHaveBeenCalledWith(run, { method: 'POST', guildId });
  expect(fetch.mock.calls.filter(([path]) => path === run)).toHaveLength(1);
});
