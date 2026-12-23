import React from 'react';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { MemoryRouter, useNavigate } from 'react-router-dom';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../api';
import { PreferencesProvider } from '../context/PreferencesProvider';
import { ToastProvider } from '../context/ToastProvider';
import MemberPortal from './MemberPortal';
import MemberProfile from './MemberProfile';
import MemberAppeals from './MemberAppeals';
import MemberDonateClaim from './MemberDonateClaim';
import MemberPrivacySettings from './MemberPrivacySettings';
import PublicPrivacyRequest from './PublicPrivacyRequest';
import PublicLeaderboard from './PublicLeaderboard';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_DIR = path.resolve(__dirname, '..');

const GUILD_A = '111111111111111111';
const GUILD_B = '222222222222222222';

const SAMPLE_MEMBER = {
  user_id: '999999999999999999',
  username: 'alex_wlm',
  display_name: 'Alex',
  avatar_url: null,
  is_staff: false,
  is_guild_member: true,
  guild_id: GUILD_A,
};

const SAMPLE_GUILDS_RESP = {
  primary_guild_id: GUILD_A,
  guilds: [
    {
      guild_id: GUILD_A,
      name: 'WLMN Primary',
      is_primary: true,
      network_name: 'WLM Network',
      share_givebutter_supporters: true,
    },
    {
      guild_id: GUILD_B,
      name: 'Sister Study Guild',
      is_primary: false,
      network_name: 'WLM Network',
      share_givebutter_supporters: true,
    },
  ],
};

function makePortalResponse(overrides = {}) {
  return {
    guild_id: GUILD_A,
    guild_name: 'WLMN Primary',
    network_name: 'WLM Network',
    display_name: 'Alex',
    username: 'alex_wlm',
    avatar_url: null,
    is_guild_member: true,
    public_leaderboard_enabled: true,
    xp: {
      xp_opted_out: false,
      level: 7,
      total_xp: 4200,
      xp_7d: 350,
      xp_30d: 1200,
      all_time_rank: 4,
      rank_7d: 2,
      rank_30d: 3,
      xp_into_level: 300,
      xp_for_next_level: 500,
      effective_multiplier: 1.5,
      xp_to_next_rank: 85,
      next_role_reward: { level: 10, role_name: 'Regular' },
      daily_xp_14d: [
        { date: '2026-12-06', total_xp: 80, message_xp: 50, voice_xp: 20, reaction_xp: 10, bonus_xp: 0 },
        { date: '2026-12-07', total_xp: 120, message_xp: 90, voice_xp: 0, reaction_xp: 30, bonus_xp: 0 },
      ],
    },
    tomato: {
      game_opted_out: false,
      play_mode: 'full',
      player_title: 'Garden Regular',
      shared_across_network: true,
      coins: 640,
      tomatoes_thrown: 40,
      tomatoes_landed: 30,
      tomatoes_dodged: 12,
      perfect_catches: 4,
      best_hit_streak: 5,
      fastest_dodge_ms: 210,
      basil_given: 8,
      basil_received: 6,
      caprese_plated: 3,
      duels_won: 5,
      duels_lost: 2,
      daily_streak: 4,
      best_daily_streak: 9,
      basil_buff_charges: 2,
      splatted_until: null,
      goose_arsenal: [],
      inventory: [
        { name: 'Regular Tomato', quantity: 5 },
        { name: 'Fresh Basil', quantity: 2 },
      ],
    },
    qa: {
      qa_enabled: true,
      qa_opted_out: false,
      total_questions: 2,
      approved_questions: 2,
      pending_questions: 0,
      total_answers: 5,
      recent_questions: [],
    },
    profile: {
      has_profile: true,
      display_name: 'Alex',
      pronouns: 'they/them',
      timezone: 'America/New_York',
      bio_preview: 'Learning something new every day.',
      birthday_set: true,
      birthday_opted_out: false,
    },
    appeals: {
      total_appealable_cases: 0,
      active_appeals_count: 0,
      recent_cases: [],
    },
    supporter_privacy: {
      donations_enabled: true,
      has_supporter_link: true,
      active_restrictions_count: 0,
      active_restriction_labels: [],
      active_consents_count: 1,
    },
    ...overrides,
  };
}

function renderInRouter(ui, initialEntries = ['/portal']) {
  return render(
    <MemoryRouter initialEntries={initialEntries}>
      <PreferencesProvider>
        <ToastProvider>{ui}</ToastProvider>
      </PreferencesProvider>
    </MemoryRouter>
  );
}

describe('Wave D Member Portal Unification, Copy Cleanup & Cross-Guild Safety', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('enforces unified 1320px MemberAtlasShell, zero legacy Atelier chrome, and zero em dashes across all 8 member/public pages', () => {
    const memberPages = [
      'pages/MemberPortal.jsx',
      'pages/PublicLeaderboard.jsx',
      'pages/MemberProfile.jsx',
      'pages/MemberAppeals.jsx',
      'pages/MemberDonateClaim.jsx',
      'pages/MemberPrivacySettings.jsx',
      'pages/PublicPrivacyPolicy.jsx',
      'pages/PublicPrivacyRequest.jsx',
    ];

    for (const relPath of memberPages) {
      const src = fs.readFileSync(path.join(SRC_DIR, relPath), 'utf8');
      expect(src, `${relPath} must use MemberAtlasShell`).toContain('MemberAtlasShell');
      expect(src, `${relPath} must not use wlm-atelier-bg`).not.toContain('wlm-atelier-bg');
      expect(src, `${relPath} must not use wlm-page-enter`).not.toContain('wlm-page-enter');
      expect(src, `${relPath} must not hardcode narrow max-w-3xl`).not.toContain('max-w-3xl');
      expect(src, `${relPath} must not use font-display on headings`).not.toContain('font-display');
      expect(src, `${relPath} must not contain em dashes`).not.toContain('—');
    }

    const shellSrc = fs.readFileSync(path.join(SRC_DIR, 'components/MemberAtlasShell.jsx'), 'utf8');
    expect(shellSrc).toContain('max-w-[1320px]');
    expect(shellSrc).toContain('max-w-4xl mx-auto');
    expect(shellSrc).toContain('bg-canvas');
  });

  it.each([
    ['/portal', MemberPortal],
    ['/privacy', MemberPrivacySettings],
    ['/appeals', MemberAppeals],
    ['/donate', MemberDonateClaim],
    ['/privacy/request', PublicPrivacyRequest],
  ])('does not load another server when %s has conflicting IDs', async (path, Page) => {
    const fetch = vi.spyOn(api, 'apiFetch').mockRejectedValue(new Error('Unexpected request'));
    renderInRouter(<Page />, [path + '?guild_id=' + GUILD_A + '&guild_id=' + GUILD_B]);
    expect(await screen.findByRole('alert')).toHaveTextContent(/single Discord server|verify the destination/);
    expect(fetch).not.toHaveBeenCalled();
  });

  it('retries a failed session check and keeps profile and privacy shortcuts on the selected server', async () => {
    let offline = true;
    const fetch = vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/member/me') {
        if (offline) throw new Error('Session service unavailable');
        return { ...SAMPLE_MEMBER, guild_id: GUILD_B };
      }
      if (path === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (path === '/api/member/portal') return makePortalResponse({ guild_id: GUILD_B });
      throw new Error('Unexpected request');
    });
    renderInRouter(<MemberPortal />, ['/portal?guild_id=' + GUILD_B]);
    expect(await screen.findByRole('alert')).toHaveTextContent('Session service unavailable');
    expect(screen.queryByText('Sign in with Discord')).toBeNull();
    offline = false;
    fireEvent.click(screen.getByRole('button', { name: 'Try Again' }));
    expect(await screen.findByRole('link', { name: 'Edit your profile' }))
      .toHaveAttribute('href', '/profile?guild_id=' + GUILD_B);
    expect(screen.getByRole('link', { name: 'Privacy settings' }))
      .toHaveAttribute('href', '/privacy?guild_id=' + GUILD_B);
    expect(fetch).toHaveBeenCalledWith('/api/member/portal', expect.objectContaining({ guildId: GUILD_B }));
  });

  it('rejects a session for another server before loading any account data', async () => {
    const fetch = vi.spyOn(api, 'apiFetch').mockResolvedValue(SAMPLE_MEMBER);
    renderInRouter(<MemberPortal />, ['/portal?guild_id=' + GUILD_B]);
    expect(await screen.findByRole('alert')).toHaveTextContent('session did not match the selected server');
    expect(fetch).toHaveBeenCalledExactlyOnceWith('/api/member/me', expect.objectContaining({ guildId: GUILD_B }));
  });

  it('sends former members straight to appeals and privacy without inviting them to edit a profile', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/member/me') return { ...SAMPLE_MEMBER, is_guild_member: false };
      if (path === '/api/member/guilds') return { guilds: [] };
      if (path === '/api/member/portal') return makePortalResponse({ is_guild_member: false });
      throw new Error('Unexpected request');
    });
    renderInRouter(<MemberPortal />, ['/portal?guild_id=' + GUILD_A]);
    expect(await screen.findByRole('link', { name: 'review cases and appeal' }))
      .toHaveAttribute('href', '/appeals?guild_id=' + GUILD_A);
    expect(screen.getByRole('link', { name: 'manage your data' }))
      .toHaveAttribute('href', '/privacy?guild_id=' + GUILD_A);
    expect(screen.queryByText(/^Edit (your )?profile$/i)).toBeNull();
  });

  it.each([
    ['/appeals', MemberAppeals, { cases: [], appeals: [] }],
    ['/donate', MemberDonateClaim, { links: [] }],
    ['/privacy', MemberPrivacySettings, { restriction_options: [], consent_options: [] }],
    ['/portal', MemberPortal, makePortalResponse({ guild_id: undefined })],
  ])('rejects a response without a server ID on %s', async (path, Page, result) => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint) => {
      if (endpoint === '/api/member/me') return SAMPLE_MEMBER;
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      return result;
    });
    renderInRouter(<Page />, [path + '?guild_id=' + GUILD_A]);
    expect(await screen.findByRole('alert')).toHaveTextContent('account or server changed');
  });

  it('does not redisplay private hub data if a refresh completes after sign out', async () => {
    let finishRefresh;
    let count = 0;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/member/me') return SAMPLE_MEMBER;
      if (path === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (path === '/api/auth/logout') return null;
      if (path === '/api/member/portal') {
        if (++count === 1) return makePortalResponse();
        return new Promise((resolve) => { finishRefresh = resolve; });
      }
      throw new Error('Unexpected request');
    });
    renderInRouter(<MemberPortal />, ['/portal?guild_id=' + GUILD_A]);
    fireEvent.click(await screen.findByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(finishRefresh).toBeTypeOf('function'));
    fireEvent.click(screen.getByRole('button', { name: 'Sign Out' }));
    await screen.findByText('Sign in with Discord');
    await act(async () => finishRefresh(makePortalResponse()));
    expect(screen.getByText('Sign in with Discord')).toBeVisible();
    expect(screen.queryByText('Learning something new every day.')).toBeNull();
  });

  it('preserves a former member’s appeal text until they choose to discard it or submit', async () => {
    const submit = vi.fn();
    let failReload = false;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
      if (path === '/api/member/me') return { ...SAMPLE_MEMBER, guild_id: GUILD_B, is_guild_member: false };
      if (path === '/api/member/guilds') return { ...SAMPLE_GUILDS_RESP, guilds: SAMPLE_GUILDS_RESP.guilds.slice(0, 1) };
      if (path === '/api/member/appeals') {
        if (options.guildId !== GUILD_B) throw new Error('Wrong server');
        if (options.method === 'POST') {
          submit(options.guildId, JSON.parse(options.body));
          failReload = true;
          return {};
        }
        if (failReload) throw new Error('Unavailable');
        return {
          guild_id: GUILD_B, appeals: [],
          cases: [42, 43].map((id) => ({
            id, action: 'warn_yellow', reason: 'Spam', created_at: '2026-12-07T00:00:00Z',
            already_appealed: submit.mock.calls.length > 0, appeal_result: 'waiting',
          })),
        };
      }
      throw new Error('Unexpected request');
    });
    renderInRouter(<MemberAppeals />, ['/appeals?guild_id=' + GUILD_B]);
    const first = await screen.findByRole('button', { name: 'Appeal Case #42' });
    fireEvent.click(first);
    const explanation = screen.getByLabelText(/Appeal explanation for Case #42/);
    expect(explanation).toHaveFocus();
    fireEvent.change(explanation, { target: { value: 'Please review the context.' } });
    fireEvent.click(first);
    expect(explanation).toHaveValue('Please review the context.');
    fireEvent.click(screen.getByRole('button', { name: 'Appeal Case #43' }));
    expect(screen.getByRole('dialog')).toHaveAccessibleName('Discard your appeal draft?');
    fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
    expect(explanation).toHaveValue('Please review the context.');
    fireEvent.click(screen.getByRole('button', { name: 'Submit Appeal' }));
    expect(await screen.findByText(/Your appeal was submitted, but/)).toBeVisible();
    expect(screen.queryByRole('button', { name: 'Appeal Case #42' })).toBeNull();
    failReload = false;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await screen.findAllByText('Waiting for a decision');
    expect(submit).toHaveBeenCalledExactlyOnceWith(GUILD_B, { case_id: 42, reason: 'Please review the context.' });
  });

  it('renders signed-out MemberPortal inside 1320px shell with plain human copy (no AI slop)', async () => {
    vi.spyOn(api, 'apiFetch').mockRejectedValue(
      Object.assign(new Error('Unauthorized'), { status: 401 })
    );

    const { container } = renderInRouter(<MemberPortal />, ['/portal']);

    await waitFor(() => {
      expect(
        screen.getByRole('heading', {
          name: /Your XP, Tomato Game bag, Q&A, and privacy settings in one place\./i,
          level: 1,
        })
      ).toBeInTheDocument();
    });

    expect(container.querySelector('.max-w-\\[1320px\\]')).not.toBeNull();
    expect(screen.getByRole('main')).toBeInTheDocument();
    expect(screen.getByText(/explore your 14-day XP chart/i)).toBeInTheDocument();
    expect(screen.getByText(/Check your Tomato Bag, daily streak/i)).toBeInTheDocument();

    // Ensure AI slop phrases are completely gone
    expect(container.textContent).not.toMatch(/Member Self-Service Atlas/i);
    expect(container.textContent).not.toMatch(/one calm sheet/i);
    expect(container.textContent).not.toMatch(/scrub your 14-day/i);
    expect(container.textContent).not.toMatch(/botanical pouch/i);
    expect(container.textContent).not.toMatch(/scroll reveals/i);
    expect(container.textContent).not.toContain('—');
  });

  it('avoids double-load waterfall on bare /portal and renders plain Tomato Bag + opt-out guidance', async () => {
    const fetchSpy = vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint) => {
      if (endpoint === '/api/member/me') return SAMPLE_MEMBER;
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (endpoint === '/api/member/portal') {
        return makePortalResponse({
          tomato: {
            ...makePortalResponse().tomato,
            game_opted_out: true,
            play_mode: 'opted_out',
          },
        });
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`);
    });

    const { container } = renderInRouter(<MemberPortal />, ['/portal']);

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Alex', level: 1 })).toBeInTheDocument();
    });

    // Wait a tick for MemberServerPicker's /api/member/guilds fallback to normalize URL -> ?guild_id=GUILD_A
    await waitFor(() => {
      expect(
        fetchSpy.mock.calls.filter(([url]) => url === '/api/member/guilds').length
      ).toBe(1);
    });

    // FE-10: bare /portal -> primary guild MUST NOT trigger a second /api/member/portal or /api/member/me fetch
    expect(fetchSpy.mock.calls.filter(([url]) => url === '/api/member/portal').length).toBe(1);
    expect(fetchSpy.mock.calls.filter(([url]) => url === '/api/member/me').length).toBe(1);

    // COPY-01 & COPY-11: plain section copy + accurate /tomato-optout guidance
    expect(screen.getByText(/Jump straight to any section on this page\./i)).toBeInTheDocument();
    expect(screen.getByText('/tomato-optout')).toBeInTheDocument();
    expect(container.textContent).not.toMatch(/without waiting on scroll reveals/i);
    expect(container.textContent).not.toMatch(/Member Pouch/i);
    expect(container.textContent).not.toContain('—');
  });

  it('shows the paused state on the hub in place of an invitation to edit', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint) => {
      if (endpoint === '/api/member/me') return SAMPLE_MEMBER;
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (endpoint === '/api/member/portal') {
        return makePortalResponse({ profile: { paused: true, has_profile: false } });
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`);
    });
    renderInRouter(<MemberPortal />, [`/portal?guild_id=${GUILD_A}`]);
    await screen.findByText(/Your profile is paused/);
    expect(screen.getByText('Manage Profile')).toBeVisible();
    expect(screen.queryByText('Edit Profile')).not.toBeInTheDocument();
  });

  it('ignores stale cross-guild MemberProfile save responses and closes open Delete modal on Browser Back/Forward (FE-07)', async () => {
    const user = userEvent.setup();
    let resolveSaveGuildA;

    vi.spyOn(api, 'apiFetch').mockImplementation((endpoint, opts = {}) => {
      if (endpoint === '/api/member/me') return Promise.resolve({ ...SAMPLE_MEMBER, guild_id: opts.guildId ?? GUILD_A });
      if (endpoint === '/api/member/guilds') return Promise.resolve(SAMPLE_GUILDS_RESP);
      if (endpoint === '/api/member/profile' && (!opts.method || opts.method === 'GET')) {
        const gid = opts.guildId || GUILD_A;
        return Promise.resolve({
          user_id: SAMPLE_MEMBER.user_id,
          guild_id: gid,
          birthday_opted_out: false,
          birthday_announcements_enabled: true,
          guild_timezone: 'UTC',
          profile: {
            display_name: gid === GUILD_A ? 'Guild A Name' : 'Guild B Name',
            pronouns: gid === GUILD_A ? 'they/them' : 'she/her',
            bio: gid === GUILD_A ? 'Bio A' : 'Bio B',
            location: '',
            timezone: 'UTC',
            birthday_month: null,
            birthday_day: null,
            avatar_url: null,
          },
        });
      }
      if (endpoint === '/api/member/profile' && opts.method === 'PUT') {
        return new Promise((resolve) => {
          resolveSaveGuildA = resolve;
        });
      }
      return Promise.reject(new Error(`Unexpected call: ${endpoint}`));
    });

    let navFn;
    function NavHarness() {
      navFn = useNavigate();
      return null;
    }

    renderInRouter(
      <>
        <NavHarness />
        <MemberProfile />
      </>,
      [`/profile?guild_id=${GUILD_A}`]
    );

    const nameInput = await screen.findByLabelText(/Display Name/i);
    expect(nameInput).toHaveValue('Guild A Name');

    // Open Delete Profile confirmation modal on Guild A
    await user.click(screen.getByRole('button', { name: /Delete Profile/i }));
    expect(screen.getByText(/Delete your community profile\?/i)).toBeInTheDocument();
    // Plain copy (no "community profile table")
    expect(screen.queryByText(/community profile table/i)).not.toBeInTheDocument();

    // Simulate Browser Back/Forward navigating directly to Guild B
    navFn(`/profile?guild_id=${GUILD_B}`);

    await waitFor(() => {
      expect(screen.queryByText(/Delete your community profile\?/i)).not.toBeInTheDocument();
      expect(screen.getByLabelText(/Display Name/i)).toHaveValue('Guild B Name');
    });

    // Now trigger a save on Guild B, switch back to Guild A while in-flight, and verify Guild B's late response is ignored
    await user.clear(screen.getByLabelText(/Display Name/i));
    await user.type(screen.getByLabelText(/Display Name/i), 'Edited Guild B');
    await user.click(screen.getByRole('button', { name: /Save Profile/i }));

    // Switch back to Guild A before the PUT resolves
    navFn(`/profile?guild_id=${GUILD_A}`);
    await waitFor(() => {
      expect(screen.getByLabelText(/Display Name/i)).toHaveValue('Guild A Name');
    });

    // Now resolve the stale Guild B save response — MUST NOT overwrite Guild A's form!
    resolveSaveGuildA({
      user_id: SAMPLE_MEMBER.user_id,
      guild_id: GUILD_B,
      birthday_opted_out: false,
      birthday_announcements_enabled: true,
      guild_timezone: 'UTC',
      profile: {
        display_name: 'Stale Guild B Overwrite',
        pronouns: 'she/her',
        bio: 'Stale',
        location: '',
        timezone: 'UTC',
        birthday_month: null,
        birthday_day: null,
        avatar_url: null,
      },
    });

    await waitFor(() => {
      expect(screen.getByLabelText(/Display Name/i)).toHaveValue('Guild A Name');
    });
  });

  it('interpolates active guildName and uses plain member-friendly copy on MemberDonateClaim (COPY-07, COPY-09)', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint, options) => {
      if (endpoint === '/api/member/me') return { ...SAMPLE_MEMBER, guild_id: options.guildId };
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (endpoint === '/api/member/donations/status') {
        return {
          guild_id: GUILD_B,
          donation_url: 'https://givebutter.com/wlmn',
          self_service_claim_enabled: true,
          claim_ready: true,
          email_delivery_configured: true,
          is_guild_member: false,
          has_supporter_link: false,
          code_ttl_minutes: 15,
          links: [],
        };
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`);
    });

    const { container } = renderInRouter(<MemberDonateClaim />, [`/donate?guild_id=${GUILD_B}`]);

    await waitFor(() => {
      expect(
        screen.getByText(/Your Discord account is not currently in Sister Study Guild\./i)
      ).toBeInTheDocument();
    });

    expect(container.textContent).not.toMatch(/the WLMN Discord server/i);
    expect(container.textContent).not.toMatch(/HMAC-SHA256/i);
    expect(container.textContent).not.toMatch(/plaintext/i);
    expect(container.textContent).not.toMatch(/transactional email delivery/i);
    expect(container.textContent).not.toContain('—');
  });

  it('keeps an unavailable supporter link on its original server when only the primary is listed', async () => {
    const requests = [];
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
      if (path === '/api/member/me') return { ...SAMPLE_MEMBER, guild_id: GUILD_B, is_guild_member: false };
      if (path === '/api/member/guilds') return { ...SAMPLE_GUILDS_RESP, guilds: SAMPLE_GUILDS_RESP.guilds.slice(0, 1) };
      if (path === '/api/member/donations/status') {
        requests.push(options.guildId);
        throw Object.assign(new Error('Closed'), { status: 403, code: 'donations_not_enabled_for_guild' });
      }
      throw new Error('Unexpected request');
    });
    renderInRouter(<MemberDonateClaim />, ['/donate?guild_id=' + GUILD_B]);
    expect(await screen.findByText('Supporter Role Claiming Not Enabled for This Server')).toBeVisible();
    expect(requests).toEqual([GUILD_B]);
    expect(screen.queryByLabelText('Givebutter Donation Email')).toBeNull();
  });

  it('keeps a code tied to the submitted email and distinguishes linking from granting a role', async () => {
    let sent;
    const verified = vi.fn();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path, options) => {
      if (path === '/api/member/me') return SAMPLE_MEMBER;
      if (path === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (path === '/api/member/donations/status') return {
        guild_id: GUILD_A, is_guild_member: true, links: [],
        self_service_claim_enabled: true, claim_ready: true,
      };
      if (path === '/api/member/donations/claim/request') {
        return new Promise((resolve) => { sent = resolve; });
      }
      if (path === '/api/member/donations/claim/verify') {
        verified(options.guildId, JSON.parse(options.body));
        return { verified: true, role_granted: false, message: 'Staff will check the role.' };
      }
      throw new Error('Unexpected request');
    });
    renderInRouter(<MemberDonateClaim />, ['/donate?guild_id=' + GUILD_A]);
    const email = await screen.findByLabelText('Givebutter Donation Email');
    fireEvent.change(email, { target: { value: 'donor@example.com' } });
    fireEvent.click(screen.getByRole('button', { name: 'Send 6-Digit Verification Code' }));
    expect(email).toBeDisabled();
    await act(async () => sent({ message: 'Check your email.' }));
    const code = await screen.findByLabelText('6-Digit Verification Code');
    expect(code).toHaveFocus();
    fireEvent.change(code, { target: { value: '123456' } });
    fireEvent.click(screen.getByRole('button', { name: /Verify & Activate/ }));
    expect(await screen.findByText('Donation linked. Discord role pending.')).toBeVisible();
    expect(verified).toHaveBeenCalledExactlyOnceWith(GUILD_A, { email: 'donor@example.com', code: '123456' });
    expect(screen.queryByDisplayValue('123456')).toBeNull();
  });

  it('retries a failed leaderboard and hides previous standings when the time window changes', async () => {
    let retry = false;
    let finishWeek;
    vi.spyOn(api, 'apiFetch').mockImplementation(async (path) => {
      if (path === '/api/public/leaderboard/guilds') return SAMPLE_GUILDS_RESP;
      if (path === '/api/public/leaderboard/meta') {
        if (!retry) throw new Error('Settings unavailable');
        return { guild_id: GUILD_A, guild_name: 'WLMN Primary', enabled: true, show_xp: true };
      }
      if (path.includes('window=all_time')) return {
        guild_id: GUILD_A, total_ranked: 1,
        entries: [{ rank: 1, user_id: '1', display_name: 'Lifetime winner', level: 2, total_xp: 300, period_xp: 300 }],
      };
      if (path.includes('window=7d')) return new Promise((resolve) => { finishWeek = resolve; });
      throw new Error('Unexpected request');
    });
    renderInRouter(<PublicLeaderboard />, ['/leaderboard?guild_id=' + GUILD_A]);
    expect(await screen.findByRole('alert')).toHaveTextContent('Settings unavailable');
    retry = true;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await screen.findAllByText('Lifetime winner');
    fireEvent.click(screen.getByRole('button', { name: '7D' }));
    expect(screen.getByRole('status', { name: 'Loading standings' })).toBeVisible();
    expect(screen.queryByText('Lifetime winner')).toBeNull();
    await act(async () => finishWeek({ guild_id: GUILD_A, entries: [], total_ranked: 0 }));
    expect(await screen.findByText('No standings yet')).toBeVisible();
  });

  it('blocks rapid Enter-key double-submits on PublicPrivacyRequest via synchronous inFlightRef (FE-11)', async () => {
    let resolvePost;
    const postSpy = vi.fn(
      () =>
        new Promise((resolve) => {
          resolvePost = resolve;
        })
    );

    vi.spyOn(api, 'apiFetch').mockImplementation((endpoint, opts = {}) => {
      if (endpoint === '/api/public/privacy/request' && (!opts.method || opts.method === 'GET')) {
        return Promise.resolve({
          guild_id: GUILD_A,
          guild_name: 'WLMN Primary',
          title: 'Submit a Data Rights Request',
          intro: 'Ask for a copy or deletion of your data.',
          response_window_days: 30,
          request_types: [
            { value: 'access', label: 'Get a copy of your data', description: 'Export records.' },
          ],
        });
      }
      if (endpoint === '/api/public/privacy/request' && opts.method === 'POST') {
        return postSpy(opts);
      }
      return Promise.reject(new Error(`Unexpected endpoint: ${endpoint}`));
    });

    const { container } = renderInRouter(<PublicPrivacyRequest />, ['/privacy/request']);

    const idInput = await screen.findByLabelText(/Your Discord User ID/i);
    fireEvent.change(idInput, { target: { value: '123456789012345678' } });

    const form = container.querySelector('form');
    // Fire two synchronous submits back-to-back before React flushes disabled={submitting}
    fireEvent.submit(form);
    fireEvent.submit(form);

    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(postSpy.mock.calls[0][0].guildId).toBe(GUILD_A);

    resolvePost({ message: 'Your request has been logged.' });
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Request Received' })).toBeInTheDocument();
    });
  });

  it('fixes inverted fastest_reflex bar and supports meta.share_tomato_economy in PublicLeaderboard (COMM-24)', async () => {
    const user = userEvent.setup();

    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint) => {
      if (endpoint === '/api/public/leaderboard/guilds') {
        return {
          primary_guild_id: GUILD_A,
          guilds: [{ guild_id: GUILD_A, name: 'WLMN Primary', is_primary: true }],
        };
      }
      if (endpoint === '/api/public/leaderboard/meta') {
        return {
          guild_id: GUILD_A,
          guild_name: 'WLMN Primary',
          enabled: true,
          show_xp: true,
          show_tomato: true,
          share_tomato_economy: true,
          network_name: 'WLM Network',
          signed_in: false,
        };
      }
      if (endpoint.startsWith('/api/public/leaderboard/tomato')) {
        return {
          guild_id: GUILD_A,
          total_ranked: 3,
          tomato_scope_shared: true,
          network_name: 'WLM Network',
          entries: [
            {
              rank: 1,
              display_name: 'Lightning Fast',
              title: 'Quick',
              metric_value: 180,
              metric_unit: 'ms',
              coins: 100,
              duels_won: 1,
              duels_lost: 0,
              fastest_dodge_ms: 180,
            },
            {
              rank: 2,
              display_name: 'Mid Reflex',
              title: 'Steady',
              metric_value: 360,
              metric_unit: 'ms',
              coins: 80,
              duels_won: 1,
              duels_lost: 1,
              fastest_dodge_ms: 360,
            },
            {
              rank: 3,
              display_name: 'Slow Reflex',
              title: 'Relaxed',
              metric_value: 900,
              metric_unit: 'ms',
              coins: 50,
              duels_won: 0,
              duels_lost: 2,
              fastest_dodge_ms: 900,
            },
          ],
        };
      }
      return { total_ranked: 0, entries: [] };
    });

    renderInRouter(<PublicLeaderboard />, [`/leaderboard?guild_id=${GUILD_A}&tab=tomato`]);

    const reflexBtn = await screen.findByRole('button', { name: 'Fastest Reflex' });
    expect(screen.getByText(/Shared across WLM Network/i)).toBeInTheDocument();

    await user.click(reflexBtn);

    await waitFor(() => {
      expect(screen.getAllByText('Lightning Fast').length).toBeGreaterThanOrEqual(1);
    });

    const rows = screen.getAllByRole('row').slice(1); // skip thead
    const widths = rows.map((row) => {
      const bar = row.querySelector('.bg-band-apricot-fill');
      return parseInt(bar?.style?.width || '0', 10);
    });

    // Rank #1 (180ms) must have widest bar (100%), Rank #2 (360ms) 50%, Rank #3 (900ms) 20%
    expect(widths).toEqual([100, 50, 20]);
  });

  it('clears MemberAppeals draft on guild change and removes em dashes on MemberPrivacySettings', async () => {
    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint, options) => {
      if (endpoint === '/api/member/me') return { ...SAMPLE_MEMBER, guild_id: options.guildId };
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (endpoint === '/api/member/privacy/state') {
        return {
          guild_id: GUILD_A,
          privacy_scope_shared: false,
          restriction_options: [
            { key: 'xp_tracking', label: 'XP Tracking', active: true, paused: true },
            { key: 'game_participation', label: 'Tomato & Goose Games', active: false, paused: false },
          ],
          consent_options: [
            { key: 'profile_data', label: 'Community Profile', active: true, paused: false },
            { key: 'census_data', label: 'Onboarding Census', active: false, paused: true },
          ],
          opt_out_persistence_notice: 'Opt-outs remain active even after data deletion.',
        };
      }
      if (endpoint === '/api/member/appeals') {
        return {
          guild_id: options.guildId,
          cases: [
            {
              id: 42,
              action: 'warn_yellow',
              reason: 'Off-topic spam',
              created_at: '2026-12-07T00:00:00Z',
              already_appealed: false,
            },
          ],
          appeals: [],
        };
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`);
    });

    const { container: privacyContainer, unmount } = renderInRouter(<MemberPrivacySettings />, [
      `/privacy?guild_id=${GUILD_A}`,
    ]);
    await waitFor(() => {
      expect(screen.getByText('Paused: no new data is collected.')).toBeInTheDocument();
      expect(screen.getByText('Active: participating normally.')).toBeInTheDocument();
      expect(screen.getByText('Enabled: active consent recorded.')).toBeInTheDocument();
      expect(screen.getByText('Paused: submissions and edits are blocked.')).toBeInTheDocument();
    });
    expect(privacyContainer.textContent).not.toContain('—');
    unmount();

    const user = userEvent.setup();
    let navFn;
    function NavHarness() {
      navFn = useNavigate();
      return null;
    }
    const { container: appealsContainer } = renderInRouter(
      <>
        <NavHarness />
        <MemberAppeals />
      </>,
      [`/appeals?guild_id=${GUILD_A}`]
    );
    const appealBtn = await screen.findByRole('button', { name: /Appeal Case #42/i });
    await user.click(appealBtn);
    expect(screen.getByLabelText(/Appeal explanation for Case #42/i)).toBeInTheDocument();
    expect(appealsContainer.textContent).not.toMatch(/Explain calmly/i);
    expect(appealsContainer.textContent).not.toMatch(/[—–]/);

    // Browser Back/Forward to Guild B closes the appeal draft cleanly
    navFn(`/appeals?guild_id=${GUILD_B}`);
    await waitFor(() => {
      expect(screen.queryByLabelText(/Appeal explanation for Case #42/i)).not.toBeInTheDocument();
    });
  });

  it('renders signed-in MemberPortal Tomato Bag and interactive 14-day XP chart scrubber cleanly', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint) => {
      if (endpoint === '/api/member/me') return SAMPLE_MEMBER;
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (endpoint === '/api/member/portal') return makePortalResponse();
      throw new Error(`Unexpected endpoint: ${endpoint}`);
    });

    const { container } = renderInRouter(<MemberPortal />, [`/portal?guild_id=${GUILD_A}`]);

    await waitFor(() => {
      expect(screen.getByText('Tomato Bag (2)')).toBeInTheDocument();
    });

    expect(screen.getByText('14-Day XP Chart')).toBeInTheDocument();
    expect(screen.getAllByText('Level & XP').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('+120 XP')).toBeInTheDocument();

    // Clicking an earlier day bar updates the selected day readout
    const prevDayBtn = screen.getByRole('button', { name: /Dec 6: 80 XP/i });
    await user.click(prevDayBtn);
    expect(screen.getByText('+80 XP')).toBeInTheDocument();

    expect(container.textContent).not.toMatch(/Member Pouch/i);
    expect(container.textContent).not.toMatch(/Act I/i);
    expect(container.textContent).not.toContain('—');
  });

  it('closes open MemberDonateClaim unlink modal on Browser Back/Forward (FE-07)', async () => {
    const user = userEvent.setup();
    vi.spyOn(api, 'apiFetch').mockImplementation(async (endpoint, options) => {
      if (endpoint === '/api/member/me') return { ...SAMPLE_MEMBER, guild_id: options.guildId };
      if (endpoint === '/api/member/guilds') return SAMPLE_GUILDS_RESP;
      if (endpoint === '/api/member/donations/status') {
        return {
          guild_id: options.guildId,
          donation_url: 'https://givebutter.com/wlmn',
          self_service_claim_enabled: true,
          claim_ready: true,
          email_delivery_configured: true,
          is_guild_member: true,
          has_supporter_link: true,
          code_ttl_minutes: 15,
          links: [
            {
              id: 77,
              masked_email: 'a***@example.com',
              status: 'verified',
              linked_at: '2026-12-01T00:00:00Z',
              verified_at: '2026-12-01T00:01:00Z',
            },
          ],
        };
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`);
    });

    let navFn;
    function NavHarness() {
      navFn = useNavigate();
      return null;
    }

    renderInRouter(
      <>
        <NavHarness />
        <MemberDonateClaim />
      </>,
      [`/donate?guild_id=${GUILD_A}`]
    );

    const unlinkBtn = await screen.findByRole('button', { name: /Unlink/i });
    await user.click(unlinkBtn);
    expect(screen.getByText(/Unlink this donation\?/i)).toBeInTheDocument();

    // Navigating to Guild B via history closes the Guild A unlink modal cleanly
    navFn(`/donate?guild_id=${GUILD_B}`);
    await waitFor(() => {
      expect(screen.queryByText(/Unlink this donation\?/i)).not.toBeInTheDocument();
    });
  });
});
