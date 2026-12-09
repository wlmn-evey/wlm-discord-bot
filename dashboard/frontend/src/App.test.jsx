import React, { useState } from 'react';
import { MemoryRouter, Link, useNavigate } from 'react-router-dom';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from './api';
import App from './App';
import { PreferencesProvider } from './context/PreferencesProvider';
import { ToastProvider } from './context/ToastProvider';
import { useToast } from './context/ToastContext';
import { useAbortableRequest } from './hooks/useAbortableRequest';
import { hasOpenModal, popModal, pushModal } from './components/modalStack';
import MySessionsModal from './components/MySessionsModal';
import QuickJumpModal from './components/QuickJumpModal';
import ComfortControls from './components/ComfortControls';
import ErrorBoundary from './components/ErrorBoundary';
import AnimatedNumber from './components/AnimatedNumber';
import PageGuideLayout from './components/PageGuideLayout';

// Lightweight lazy route & shell stubs so App shell tests exercise real routing,
// contexts, dirty navigation blockers, guild gates, and 401 re-auth overlays
// without racing background dynamic imports during test cleanup.
vi.mock('./components/Sidebar', () => ({
  default: function MockSidebar() {
    return <nav aria-label="Mock sidebar" />;
  },
}));

vi.mock('./components/Header', () => ({
  default: function MockHeader() {
    return <header aria-label="Mock header" />;
  },
}));

vi.mock('./components/MemberDossierDrawer', () => ({
  default: function MockDossierDrawer() {
    return null;
  },
}));

vi.mock('./pages/Dashboard', () => ({
  default: function MockDashboard({ activeGuild }) {
    return (
      <div data-testid="mock-dashboard">
        <h1>Dashboard for {activeGuild?.name || 'Unknown'}</h1>
      </div>
    );
  },
}));

vi.mock('./pages/ServerPicker', () => ({
  default: function MockServerPicker() {
    return <div data-testid="mock-server-picker">Server Directory Page</div>;
  },
}));

vi.mock('./pages/Members', () => ({
  default: function MockMembers() {
    return <div data-testid="mock-members">Members Page</div>;
  },
}));

vi.mock('./pages/RehearsalStudio', () => ({
  default: function MockRehearsalStudio({ activeGuild }) {
    return (
      <div data-testid="mock-rehearsal-studio">
        <h1>Rehearsal Studio for {activeGuild?.name || 'Unknown'}</h1>
      </div>
    );
  },
}));

vi.mock('./pages/Configuration', () => ({
  default: function MockConfiguration({ onDirtyChange, onSkipSetup }) {
    const [draft, setDraft] = useState('initial');
    const navigate = useNavigate();
    return (
      <div data-testid="mock-configuration">
        <h1>Setup &amp; Settings</h1>
        {onSkipSetup && (
          <button type="button" onClick={onSkipSetup}>
            Skip to Dashboard
          </button>
        )}
        <label htmlFor="cfg-draft">Draft setting</label>
        <input
          id="cfg-draft"
          value={draft}
          onChange={(e) => {
            setDraft(e.target.value);
            onDirtyChange?.(true);
          }}
        />
        <Link to="/g/111111111111111111/members">Go to Members Link</Link>
        <button type="button" onClick={() => navigate(-1)}>
          Go Back
        </button>
        <button
          type="button"
          onClick={() => {
            api.apiFetch('/api/config', { method: 'PUT', body: JSON.stringify({ draft }) }).catch(() => {});
          }}
        >
          Trigger Save
        </button>
      </div>
    );
  },
}));

const GUILD_A = {
  guild_id: '111111111111111111',
  name: 'Alpha Learning Hub',
  is_primary: true,
  setup_completed: true,
  share_givebutter_supporters: true,
  capabilities: {
    is_admin: true,
    is_moderator: true,
    is_welcome_wagon: true,
  },
};

const STAFF_USER = {
  id: '999000000000000001',
  username: 'evey',
  display_name: 'Evey Admin',
  is_bot_owner: false,
  primary_guild_id: GUILD_A.guild_id,
  managed_guilds: [GUILD_A],
  capabilities: GUILD_A.capabilities,
};

function makeJsonResponse(body, { status = 200, contentType = 'application/json' } = {}) {
  const textBody = typeof body === 'string' ? body : JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: status === 200 ? 'OK' : 'Error',
    headers: new Headers({ 'content-type': contentType }),
    json: async () => (typeof body === 'string' ? JSON.parse(body) : body),
    text: async () => textBody,
  };
}

describe('App shell: auth, 401 re-auth overlay, guild access gating, and dirty navigation guard (TEST-03, FE-02, FE-03, FE-09)', () => {
  const originalFetch = globalThis.fetch;
  const originalScrollTo = window.scrollTo;

  beforeEach(() => {
    window.localStorage.clear();
    window.scrollTo = vi.fn();
    api.setActiveGuildId(null);
    api.setUnauthorizedHandler(null);
    globalThis.fetch = vi.fn();
  });

  afterEach(() => {
    window.scrollTo = originalScrollTo;
    api.setActiveGuildId(null);
    api.setUnauthorizedHandler(null);
    globalThis.fetch = originalFetch;
  });

  it('preserves ?return_to= deep links on the staff sign-in link (FE-02)', async () => {
    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse({ detail: 'Not signed in' }, { status: 401 });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={['/g/111111111111111111/audit-log?entry=42']}>
        <App />
      </MemoryRouter>
    );

    const signInLink = await screen.findByRole('link', { name: /sign in with discord/i });
    expect(signInLink).toHaveAttribute(
      'href',
      `/api/auth/login?return_to=${encodeURIComponent('/g/111111111111111111/audit-log?entry=42')}`
    );
  });

  it('waits for guildsLoaded before mounting guild routes or writing wlm_last_guild_id and redirects unauthorized guilds (FE-09)', async () => {
    window.localStorage.setItem('wlm_last_guild_id', GUILD_A.guild_id);

    let resolveGuilds;
    const guildsPromise = new Promise((resolve) => {
      resolveGuilds = resolve;
    });

    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse(STAFF_USER);
      }
      if (url === '/api/auth/guilds') {
        return guildsPromise;
      }
      return makeJsonResponse({});
    });

    const unauthorizedGuildId = '222222222222222222';
    render(
      <MemoryRouter initialEntries={[`/g/${unauthorizedGuildId}/configuration`]}>
        <App />
      </MemoryRouter>
    );

    // Waiting gate shown while /api/auth/guilds is pending
    expect(await screen.findByRole('status', { name: /verifying server access/i })).toBeInTheDocument();
    // Must NOT have queried unauthorized metadata or overwritten localStorage
    const calledUrls = globalThis.fetch.mock.calls.map(([u]) => u);
    expect(calledUrls).not.toContain(`/api/guilds/${unauthorizedGuildId}/guild/metadata`);
    expect(window.localStorage.getItem('wlm_last_guild_id')).toBe(GUILD_A.guild_id);

    // Resolve /api/auth/guilds with only Guild A -> redirects to /servers
    await act(async () => {
      resolveGuilds(
        makeJsonResponse({
          connected_guilds: [GUILD_A],
          invitable_guilds: [],
          primary_guild_id: GUILD_A.guild_id,
          bot_client_id: '123',
          allowlist_enabled: false,
        })
      );
    });

    expect(await screen.findByTestId('mock-server-picker')).toBeInTheDocument();
    expect(window.localStorage.getItem('wlm_last_guild_id')).toBe(GUILD_A.guild_id);
  });

  it('keeps the workspace and unsaved edits mounted behind a portaled 401 re-auth overlay and resumes once /api/auth/me recovers (FE-02)', async () => {
    const user = userEvent.setup();
    let sessionAlive = true;

    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        if (!sessionAlive) {
          return makeJsonResponse({ detail: 'Session expired' }, { status: 401 });
        }
        return makeJsonResponse(STAFF_USER);
      }
      if (url === '/api/auth/guilds') {
        return makeJsonResponse({
          connected_guilds: [GUILD_A],
          invitable_guilds: [],
          primary_guild_id: GUILD_A.guild_id,
        });
      }
      if (url.endsWith('/guild/metadata')) {
        return makeJsonResponse({
          guild_id: GUILD_A.guild_id,
          guild_name: GUILD_A.name,
          bot_connected: true,
          channels: [],
          roles: [],
        });
      }
      if (url.endsWith('/config')) {
        return makeJsonResponse({ detail: 'Session expired mid-edit', code: 'session_expired' }, { status: 401 });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={[`/g/${GUILD_A.guild_id}/configuration`]}>
        <App />
      </MemoryRouter>
    );

    const input = await screen.findByLabelText('Draft setting');
    await user.clear(input);
    await user.type(input, 'unsaved-value-42');
    expect(input).toHaveValue('unsaved-value-42');

    // Simulate session expiry on Save
    sessionAlive = false;
    await user.click(screen.getByRole('button', { name: 'Trigger Save' }));

    const reauthDialog = await screen.findByRole('dialog', { name: /session expired/i });
    expect(reauthDialog).toBeInTheDocument();
    expect(document.body.contains(reauthDialog)).toBe(true);

    // Workspace and unsaved draft are STILL mounted!
    expect(screen.getByLabelText('Draft setting')).toHaveValue('unsaved-value-42');

    // Re-auth link includes ?return_to=
    const newTabLink = screen.getByRole('link', { name: /sign in in new tab/i });
    expect(newTabLink).toHaveAttribute(
      'href',
      `/api/auth/login?return_to=${encodeURIComponent(`/g/${GUILD_A.guild_id}/configuration`)}`
    );

    // Cmd+K is ignored while the blocking re-auth modal is open (FE-03)
    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(screen.queryByRole('dialog', { name: 'Quick Jump' })).not.toBeInTheDocument();

    // User finishes re-auth in new tab and clicks Resume Session
    sessionAlive = true;
    await user.click(screen.getByRole('button', { name: /resume session/i }));

    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: /session expired/i })).not.toBeInTheDocument();
    });
    // Unsaved draft survived the 401 round-trip intact!
    expect(screen.getByLabelText('Draft setting')).toHaveValue('unsaved-value-42');
  });

  it('guards <Link> clicks and back navigation when a page is dirty, and lets the user stay or discard (FE-03)', async () => {
    const user = userEvent.setup();

    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse(STAFF_USER);
      }
      if (url === '/api/auth/guilds') {
        return makeJsonResponse({
          connected_guilds: [GUILD_A],
          invitable_guilds: [],
          primary_guild_id: GUILD_A.guild_id,
        });
      }
      if (url.endsWith('/guild/metadata')) {
        return makeJsonResponse({
          guild_id: GUILD_A.guild_id,
          guild_name: GUILD_A.name,
          bot_connected: true,
          channels: [],
          roles: [],
        });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={[`/g/${GUILD_A.guild_id}`, `/g/${GUILD_A.guild_id}/configuration`]}>
        <App />
      </MemoryRouter>
    );

    const input = await screen.findByLabelText('Draft setting');
    await user.type(input, '-edited');

    // Attempt to leave via an unguarded <Link>
    await user.click(screen.getByRole('link', { name: 'Go to Members Link' }));
    expect(await screen.findByRole('dialog', { name: /leave without saving changes/i })).toBeInTheDocument();

    // Stay Here keeps the dirty form intact
    await user.click(screen.getByRole('button', { name: 'Stay Here' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: /leave without saving changes/i })).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('mock-configuration')).toBeInTheDocument();

    // Attempt Browser Back (navigate(-1)) while dirty -> blocked by ConfirmDialog
    await user.click(screen.getByRole('button', { name: 'Go Back' }));
    expect(await screen.findByRole('dialog', { name: /leave without saving changes/i })).toBeInTheDocument();

    // Discard Changes completes the back navigation to Dashboard
    await user.click(screen.getByRole('button', { name: 'Discard Changes' }));
    expect(await screen.findByTestId('mock-dashboard')).toBeInTheDocument();
  });

  it('redirects first-run admins landing on /g/:id to /configuration and respects Skip to Dashboard', async () => {
    const user = userEvent.setup();
    window.sessionStorage.clear();
    const unconfiguredGuild = { ...GUILD_A, setup_completed: false };

    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'Community Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse({ ...STAFF_USER, managed_guilds: [unconfiguredGuild] });
      }
      if (url === '/api/auth/guilds') {
        return makeJsonResponse({
          connected_guilds: [unconfiguredGuild],
          invitable_guilds: [],
          primary_guild_id: unconfiguredGuild.guild_id,
        });
      }
      if (url.endsWith('/guild/metadata')) {
        return makeJsonResponse({
          guild_id: unconfiguredGuild.guild_id,
          guild_name: unconfiguredGuild.name,
          bot_connected: true,
          channels: [],
          roles: [],
        });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={[`/g/${unconfiguredGuild.guild_id}`]}>
        <App />
      </MemoryRouter>
    );

    // Auto-guided into Setup & Settings on first run
    expect(await screen.findByTestId('mock-configuration')).toBeInTheDocument();

    // Clicking Skip to Dashboard persists session skip and opens Dashboard
    await user.click(screen.getByRole('button', { name: 'Skip to Dashboard' }));
    expect(await screen.findByTestId('mock-dashboard')).toBeInTheDocument();
    expect(window.sessionStorage.getItem(`wlm_setup_skipped_${unconfiguredGuild.guild_id}`)).toBe('true');
  });

  it('launches the 2,500-Member Sandbox from the unauthenticated sign-in screen via /sandbox and exits back to sign-in', async () => {
    const user = userEvent.setup();
    window.sessionStorage.clear();

    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse({ detail: 'Not signed in' }, { status: 401 });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={['/']}>
        <App />
      </MemoryRouter>
    );

    const sandboxBtn = await screen.findByRole('link', { name: /Try 2,500-Member Sandbox/i });
    expect(sandboxBtn).toHaveAttribute('href', '/sandbox');

    await user.click(sandboxBtn);

    // Seamless transition into Northwind Makers Sandbox setup with calm top banner
    expect(await screen.findByTestId('mock-configuration')).toBeInTheDocument();
    expect(
      await screen.findByText(/Interactive 2,500-Member Sandbox \(Northwind Makers\)/i)
    ).toBeInTheDocument();

    // Navigating to Rehearsal Studio inside Sandbox works without logging in
    await user.click(screen.getByRole('link', { name: /Open Rehearsal Studio/i }));
    expect(await screen.findByTestId('mock-rehearsal-studio')).toBeInTheDocument();

    // Exiting Sandbox while unauthenticated returns cleanly to Sign-In screen
    await user.click(screen.getByRole('button', { name: /Exit Sandbox/i }));
    expect(await screen.findByRole('link', { name: /sign in with discord/i })).toBeInTheDocument();
  });

  it('allows authenticated staff to launch /sandbox and exit cleanly back to /servers', async () => {
    const user = userEvent.setup();
    window.sessionStorage.clear();

    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse(STAFF_USER);
      }
      if (url === '/api/auth/guilds') {
        return makeJsonResponse({
          connected_guilds: [GUILD_A],
          invitable_guilds: [],
          primary_guild_id: GUILD_A.guild_id,
        });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={['/sandbox']}>
        <App />
      </MemoryRouter>
    );

    expect(await screen.findByTestId('mock-configuration')).toBeInTheDocument();
    expect(
      await screen.findByText(/Interactive 2,500-Member Sandbox \(Northwind Makers\)/i)
    ).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: /Exit Sandbox/i }));
    expect(await screen.findByTestId('mock-server-picker')).toBeInTheDocument();
  });

  it('shows the calm live RehearsalBanner when a connected server has rehearsal_mode active', async () => {
    globalThis.fetch.mockImplementation(async (url) => {
      if (url === '/api/status') {
        return makeJsonResponse({
          logged_in: true,
          bot_tag: 'WLM Bot',
          auth_required: true,
          oauth_configured: true,
          missing_config: [],
        });
      }
      if (url === '/api/auth/me') {
        return makeJsonResponse(STAFF_USER);
      }
      if (url === '/api/auth/guilds') {
        return makeJsonResponse({
          connected_guilds: [{ ...GUILD_A, rehearsal_mode: true }],
          invitable_guilds: [],
          primary_guild_id: GUILD_A.guild_id,
        });
      }
      if (url.endsWith('/guild/metadata')) {
        return makeJsonResponse({
          guild_id: GUILD_A.guild_id,
          guild_name: GUILD_A.name,
          bot_connected: true,
          rehearsal_mode: true,
          staged_actions: [
            {
              id: 'stg-1',
              synthetic_id: 'staged:stg-1',
              action_type: 'create_channel',
              display_name: '#flag-alerts',
              status: 'staged',
            },
          ],
          channels: [],
          roles: [],
        });
      }
      if (url.endsWith('/rehearsal/status')) {
        return makeJsonResponse({
          rehearsal_mode: true,
          staged_count: 1,
          shadow_summary: { total_events: 9 },
        });
      }
      return makeJsonResponse({});
    });

    render(
      <MemoryRouter initialEntries={[`/g/${GUILD_A.guild_id}/configuration`]}>
        <App />
      </MemoryRouter>
    );

    expect(
      await screen.findByText(/zero Discord changes, role edits, or DMs are sent/i)
    ).toBeInTheDocument();
    expect(await screen.findByText(/1 staged · 9 shadow events/i)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /Review & Go Live/i })).toHaveAttribute(
      'href',
      `/g/${GUILD_A.guild_id}/rehearsal?tab=go-live`
    );
  });
});

describe('Core hooks, modals, and primitives hardening (FE-05, FE-08, FE-13, FE-14, FE-16, FE-19, FE-20, DESIGN-10)', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    window.localStorage.clear();
    globalThis.fetch = vi.fn();
  });

  afterEach(() => {
    globalThis.fetch = originalFetch;
  });

  it('returns an already-aborted signal when useAbortableRequest.begin() is called after unmount (FE-08)', () => {
    let guardRef = null;
    function Harness() {
      guardRef = useAbortableRequest();
      return null;
    }

    const { unmount } = render(<Harness />);
    const live = guardRef.begin();
    expect(live.signal.aborted).toBe(false);
    expect(live.isCurrent()).toBe(true);

    unmount();
    expect(live.signal.aborted).toBe(true);
    expect(live.isCurrent()).toBe(false);

    const staleAfterUnmount = guardRef.begin();
    expect(staleAfterUnmount.signal.aborted).toBe(true);
    expect(staleAfterUnmount.isCurrent()).toBe(false);
  });

  it('shows an explicit error banner and Retry button in MySessionsModal on API failure instead of an empty state (FE-08)', async () => {
    const user = userEvent.setup();
    globalThis.fetch
      .mockResolvedValueOnce(makeJsonResponse({ error: 'Sessions endpoint offline' }, { status: 503 }))
      .mockResolvedValueOnce(
        makeJsonResponse({
          sessions: [
            {
              session_id: 'sess-1',
              user_agent: 'Firefox 130',
              is_current: true,
              created_at: '2026-12-08T00:00:00Z',
              last_seen_at: '2026-12-08T01:00:00Z',
            },
          ],
        })
      );

    render(
      <PreferencesProvider>
        <ToastProvider>
          <MySessionsModal open onClose={vi.fn()} onSignedOutEverywhere={vi.fn()} />
        </ToastProvider>
      </PreferencesProvider>
    );

    const errorAlert = await screen.findByText(/Could not load active sessions: Sessions endpoint offline/i);
    expect(errorAlert).toBeInTheDocument();
    expect(screen.queryByText(/No signed-in browser sessions found/i)).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('Firefox 130')).toBeInTheDocument();
  });

  it('allows Home/End caret movement, matches label+keywords, and shows truncation count in QuickJumpModal (FE-13)', async () => {
    const user = userEvent.setup();

    render(
      <MemoryRouter>
        <PreferencesProvider>
          <QuickJumpModal
            open
            onClose={vi.fn()}
            guildId={GUILD_A.guild_id}
            activeGuild={GUILD_A}
            user={STAFF_USER}
            connectedGuilds={[GUILD_A]}
            isBotOwner
          />
        </PreferencesProvider>
      </MemoryRouter>
    );

    // Truncated default count shown
    expect(screen.getByText(/Showing 12 of \d+/i)).toBeInTheDocument();

    const input = screen.getByRole('combobox', { name: /search pages and settings/i });
    const homeEvent = new KeyboardEvent('keydown', { key: 'Home', bubbles: true, cancelable: true });
    input.dispatchEvent(homeEvent);
    expect(homeEvent.defaultPrevented).toBe(false);

    // Searching label text "all servers" finds "All Servers & Add Bot"
    await user.type(input, 'all servers');
    expect(screen.getByRole('option', { name: /All Servers & Add Bot/i })).toBeInTheDocument();
  });

  it('registers ErrorBoundary drawer mode on modalStack and blocks sibling Escape listeners (FE-05, FE-16)', () => {
    const consoleSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    const siblingEscape = vi.fn();
    window.addEventListener('keydown', siblingEscape);

    function Boom() {
      throw new Error('Drawer boom');
    }
    const onReset = vi.fn();

    function DrawerBoundaryHarness() {
      const [open, setOpen] = useState(true);
      return (
        <ErrorBoundary
          variant="drawer"
          title="Drawer failed"
          onReset={() => {
            onReset();
            setOpen(false);
          }}
        >
          {open ? <Boom /> : <div data-testid="closed-drawer">Closed</div>}
        </ErrorBoundary>
      );
    }

    render(<DrawerBoundaryHarness />);

    expect(hasOpenModal()).toBe(true);
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onReset).toHaveBeenCalledTimes(1);
    expect(siblingEscape).not.toHaveBeenCalled();
    expect(screen.getByTestId('closed-drawer')).toBeInTheDocument();
    expect(hasOpenModal()).toBe(false);

    window.removeEventListener('keydown', siblingEscape);
    consoleSpy.mockRestore();
  });

  it('does not double-subtract ToastProvider pause elapsed time across hover + focus transitions (FE-14)', async () => {
    window.localStorage.setItem('wlm_motion', 'calm');
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
    try {
      function Trigger() {
        const toast = useToast();
        return (
          <button type="button" onClick={() => toast.info('Hold steady', 5000)}>
            Show Toast
          </button>
        );
      }

      render(
        <PreferencesProvider>
          <ToastProvider>
            <Trigger />
          </ToastProvider>
        </PreferencesProvider>
      );

      fireEvent.click(screen.getByRole('button', { name: 'Show Toast' }));
      const toastEl = screen.getByRole('status');

      // Hover after 1s (4s should remain)
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      fireEvent.mouseEnter(toastEl);

      // Wait 4s while hovered, then focus inside the toast (must NOT subtract another 4s!)
      act(() => {
        vi.advanceTimersByTime(4000);
      });
      fireEvent.focus(toastEl);

      // Leave mouse & blur -> ~4000ms must still remain!
      fireEvent.mouseLeave(toastEl, { relatedTarget: document.body });
      fireEvent.blur(toastEl, { relatedTarget: document.body });

      act(() => {
        vi.advanceTimersByTime(2500);
      });
      expect(screen.getByRole('status')).toBeInTheDocument();

      act(() => {
        vi.advanceTimersByTime(1600);
      });
      vi.useRealTimers();
      await waitFor(() => {
        expect(screen.queryByRole('status')).not.toBeInTheDocument();
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it('uses plain Light/Dark copy in ComfortControls, restores focus on Escape, and aligns PageGuideLayout button (FE-19, COPY-09, DESIGN-10)', async () => {
    const user = userEvent.setup();
    render(
      <PreferencesProvider>
        <ComfortControls />
        <PageGuideLayout pageKey="dashboard" title="Overview">
          <div>Content</div>
        </PageGuideLayout>
      </PreferencesProvider>
    );

    const themeBtn = screen.getByRole('button', { name: 'Switch to Dark mode' });
    expect(themeBtn).toBeInTheDocument();

    const trigger = screen.getByRole('button', { name: /display and sensory comfort settings/i });
    await user.click(trigger);
    expect(screen.getByRole('dialog', { name: /display and sensory comfort settings/i })).toBeInTheDocument();
    expect(screen.getByText(/Turns off background motion and page transitions/i)).toBeInTheDocument();

    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(
        screen.queryByRole('dialog', { name: /display and sensory comfort settings/i })
      ).not.toBeInTheDocument();
    });

    const guideBtn = screen.getByRole('button', { name: 'Page Guide' });
    expect(guideBtn.className).toContain('py-1.5');
    expect(guideBtn.className).toContain('rounded-lg');
    expect(guideBtn.className).toContain('text-xs');
    expect(guideBtn.className).not.toContain('shadow-2xs');
  });

  it('handles duration={0} in AnimatedNumber without producing NaN and exposes modalStack hasOpenModal (FE-20, FE-03)', () => {
    render(
      <PreferencesProvider>
        <AnimatedNumber value={1234} duration={0} />
      </PreferencesProvider>
    );
    expect(screen.getByText('1,234')).toBeInTheDocument();

    expect(hasOpenModal()).toBe(false);
    pushModal('test-modal');
    expect(hasOpenModal()).toBe(true);
    popModal('test-modal');
    expect(hasOpenModal()).toBe(false);
  });
});
