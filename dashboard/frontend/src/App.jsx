import React, { useState, useEffect, useCallback, useMemo } from 'react';
import {
  Routes,
  Route,
  Navigate,
  Link,
  useLocation,
  useNavigate,
  useParams,
} from 'react-router-dom';
import Sidebar from './components/Sidebar';
import Header from './components/Header';
import BrandLogo from './components/BrandLogo';
import Dashboard from './pages/Dashboard';
import Members from './pages/Members';
import WelcomeWagon from './pages/WelcomeWagon';
import Moderation from './pages/Moderation';
import AutomodShield from './pages/AutomodShield';
import SamReports from './pages/SamReports';
import Community from './pages/Community';
import GooseEvents from './pages/GooseEvents';
import CommunityQa from './pages/CommunityQa';
import SuggestionBox from './pages/SuggestionBox';
import AskAMod from './pages/AskAMod';
import RolesPermissions from './pages/RolesPermissions';
import Configuration from './pages/Configuration';
import PrivacyAdmin from './pages/PrivacyAdmin';
import DonationsAdmin from './pages/DonationsAdmin';
import AnnouncementsProfiles from './pages/AnnouncementsProfiles';
import ServerPicker from './pages/ServerPicker';
import OwnerNetworks from './pages/OwnerNetworks';
import MemberProfile from './pages/MemberProfile';
import MemberDonateClaim from './pages/MemberDonateClaim';
import PublicPrivacyPolicy from './pages/PublicPrivacyPolicy';
import PublicPrivacyRequest from './pages/PublicPrivacyRequest';
import MemberPrivacySettings from './pages/MemberPrivacySettings';
import MemberAppeals from './pages/MemberAppeals';
import ConfigError from './components/ConfigError';
import ConfirmDialog from './components/ConfirmDialog';
import MemberDossierDrawer from './components/MemberDossierDrawer';
import { useToast } from './context/ToastContext';
import { ToastProvider } from './context/ToastProvider';
import { useGuilds } from './context/GuildContext';
import { GuildProvider } from './context/GuildProvider';
import { useGuildMetadata } from './context/GuildMetadataContext';
import { GuildMetadataProvider } from './context/GuildMetadataProvider';
import { DossierProvider } from './context/DossierProvider';
import { apiFetch, apiUrl, setActiveGuildId, setUnauthorizedHandler } from './api';

const PAGE_TITLES = {
  '': 'Overview',
  '/': 'Overview',
  '/members': 'Members',
  '/welcome-wagon': 'Welcome Wagon',
  '/moderation': 'Flags & Moderation',
  '/automod': 'Automod & Raid Shield',
  '/sam-reports': 'Channel Health',
  '/community': 'Community & Games',
  '/goose': 'Goose Events',
  '/qa': 'Community Q&A',
  '/suggestions': 'Suggestion Box',
  '/ask-a-mod': 'Ask a Mod',
  '/roles-permissions': 'Roles & Permissions',
  '/announcements': 'Announcements & Profiles',
  '/donations': 'Supporters & Donations',
  '/privacy-admin': 'Privacy & Data Requests',
  '/configuration': 'Setup & Settings',
};

const LEGACY_STAFF_SUBPATHS = [
  '/members',
  '/welcome-wagon',
  '/moderation',
  '/automod',
  '/sam-reports',
  '/community',
  '/goose',
  '/qa',
  '/suggestions',
  '/ask-a-mod',
  '/roles-permissions',
  '/announcements',
  '/donations',
  '/privacy-admin',
  '/configuration',
];

function extractGuildSubpath(pathname, guildId) {
  const prefix = `/g/${guildId}`;
  if (!pathname.startsWith(prefix)) return '/';
  const rest = pathname.slice(prefix.length);
  return rest === '' ? '/' : rest.replace(/\/+$/, '') || '/';
}

function PlatformShell({ status, user, onLogout, onSignedOutEverywhere, children }) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const { connectedGuilds, isBotOwner } = useGuilds();

  return (
    <div className="flex h-screen bg-gray-900 text-white overflow-hidden">
      <Sidebar
        user={user}
        guildId={null}
        guildName={null}
        activeGuild={null}
        connectedGuilds={connectedGuilds}
        isBotOwner={isBotOwner}
        mobileOpen={mobileMenuOpen}
        onClose={() => setMobileMenuOpen(false)}
      />
      <div className="flex flex-col flex-1 min-w-0">
        <Header
          status={status}
          user={user}
          activeGuild={null}
          onLogout={onLogout}
          onSignedOutEverywhere={onSignedOutEverywhere}
          onOpenMenu={() => setMobileMenuOpen(true)}
        />
        {status && !status.logged_in && (
          <div className="bg-amber-900/60 border-b border-amber-700 px-6 py-2 text-sm text-amber-200">
            The bot is currently reconnecting to Discord. Some live server actions will wait until it&apos;s back online.
          </div>
        )}
        <main className="flex-1 overflow-y-auto">{children}</main>
      </div>
    </div>
  );
}

function GuildScopedInner({ guildId, status, user, activeGuild, onLogout, onSignedOutEverywhere }) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const [hasUnsavedConfig, setHasUnsavedConfig] = useState(false);
  const [hasUnsavedRoles, setHasUnsavedRoles] = useState(false);
  const [pendingHref, setPendingHref] = useState(null);
  const { guildName, botDisplayName, botNickname } = useGuildMetadata();
  const { connectedGuilds, isBotOwner } = useGuilds();
  const location = useLocation();
  const navigate = useNavigate();

  const subPath = extractGuildSubpath(location.pathname, guildId);

  const effectiveUser = useMemo(
    () => ({
      ...user,
      guild_id: guildId,
      capabilities: activeGuild?.capabilities || user?.capabilities,
    }),
    [user, guildId, activeGuild]
  );

  useEffect(() => {
    const section = PAGE_TITLES[subPath] || 'Dashboard';
    const label = activeGuild?.name || guildName || 'WLM Staff';
    document.title = `${section} · ${label}`;
    if (subPath !== '/configuration') {
      setHasUnsavedConfig(false);
    }
    if (subPath !== '/roles-permissions') {
      setHasUnsavedRoles(false);
    }
  }, [subPath, activeGuild?.name, guildName]);

  const isDirty =
    (hasUnsavedConfig && subPath === '/configuration') ||
    (hasUnsavedRoles && subPath === '/roles-permissions');

  useEffect(() => {
    if (!isDirty) return undefined;
    const handleBeforeUnload = (e) => {
      e.preventDefault();
      e.returnValue = '';
    };
    window.addEventListener('beforeunload', handleBeforeUnload);
    return () => window.removeEventListener('beforeunload', handleBeforeUnload);
  }, [isDirty]);

  const handleGuardedNavigate = (href) => {
    if (hasUnsavedConfig && subPath === '/configuration' && href !== `/g/${guildId}/configuration`) {
      setPendingHref(href);
      return false;
    }
    if (
      hasUnsavedRoles &&
      subPath === '/roles-permissions' &&
      href !== `/g/${guildId}/roles-permissions`
    ) {
      setPendingHref(href);
      return false;
    }
    return true;
  };

  const caps = effectiveUser?.capabilities;
  const canManageWelcomeWagon = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const isAdmin = Boolean(caps && caps.is_admin);
  const donationsEnabled = Boolean(!activeGuild || activeGuild.share_givebutter_supporters);

  const guildHome = `/g/${guildId}`;

  return (
    <div className="flex h-screen bg-gray-900 text-white overflow-hidden">
      <Sidebar
        user={effectiveUser}
        guildId={guildId}
        guildName={guildName}
        activeGuild={activeGuild}
        connectedGuilds={connectedGuilds}
        isBotOwner={isBotOwner}
        mobileOpen={mobileMenuOpen}
        onClose={() => setMobileMenuOpen(false)}
        onBeforeNavigate={handleGuardedNavigate}
      />
      <div className="flex flex-col flex-1 min-w-0">
        <Header
          status={status}
          user={effectiveUser}
          activeGuild={activeGuild}
          botDisplayName={botDisplayName}
          botNickname={botNickname}
          onLogout={onLogout}
          onSignedOutEverywhere={onSignedOutEverywhere}
          onOpenMenu={() => setMobileMenuOpen(true)}
        />
        {status && !status.logged_in && (
          <div className="bg-amber-900/60 border-b border-amber-700 px-6 py-2 text-sm text-amber-200">
            The bot is currently reconnecting to Discord. Some live server actions will wait until it&apos;s back online.
          </div>
        )}
        {activeGuild && !activeGuild.setup_completed && isAdmin && subPath !== '/configuration' && (
          <div className="bg-indigo-950/80 border-b border-indigo-600/60 px-6 py-2.5 text-sm text-indigo-100 flex flex-wrap items-center justify-between gap-2">
            <span>
              <strong>{activeGuild.name}</strong> hasn&apos;t completed initial setup yet. Pick your
              moderation channels, onboarding roles, and optional modules in the Setup Wizard.
            </span>
            <Link
              to={`/g/${guildId}/configuration`}
              className="px-3 py-1 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white shrink-0 transition"
            >
              Open Setup Wizard
            </Link>
          </div>
        )}
        <main className="flex-1 overflow-y-auto">
          <Routes>
            <Route path="/" element={<Dashboard user={effectiveUser} />} />
            <Route path="/members" element={<Members user={effectiveUser} />} />
            <Route
              path="/welcome-wagon"
              element={
                canManageWelcomeWagon ? (
                  <WelcomeWagon user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route
              path="/moderation"
              element={
                canModerate ? (
                  <Moderation user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route
              path="/automod"
              element={
                canModerate ? (
                  <AutomodShield user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route path="/sam-reports" element={<SamReports user={effectiveUser} />} />
            <Route path="/community" element={<Community user={effectiveUser} />} />
            <Route path="/goose" element={<GooseEvents user={effectiveUser} />} />
            <Route path="/qa" element={<CommunityQa user={effectiveUser} />} />
            <Route path="/suggestions" element={<SuggestionBox user={effectiveUser} />} />
            <Route
              path="/ask-a-mod"
              element={
                canModerate ? (
                  <AskAMod user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route
              path="/roles-permissions"
              element={
                <RolesPermissions user={effectiveUser} onDirtyChange={setHasUnsavedRoles} />
              }
            />
            <Route
              path="/announcements"
              element={
                canModerate ? (
                  <AnnouncementsProfiles user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route
              path="/donations"
              element={
                isAdmin && donationsEnabled ? (
                  <DonationsAdmin user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route
              path="/privacy-admin"
              element={
                isAdmin ? (
                  <PrivacyAdmin user={effectiveUser} />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route
              path="/configuration"
              element={
                isAdmin ? (
                  <Configuration
                    user={effectiveUser}
                    onDirtyChange={setHasUnsavedConfig}
                    onBeforeNavigate={handleGuardedNavigate}
                  />
                ) : (
                  <Navigate to={guildHome} replace />
                )
              }
            />
            <Route path="*" element={<Navigate to={guildHome} replace />} />
          </Routes>
        </main>
      </div>
      <MemberDossierDrawer user={effectiveUser} activeGuild={activeGuild} />
      <ConfirmDialog
        open={Boolean(pendingHref)}
        variant="warning"
        title="Leave without saving changes?"
        description={
          subPath === '/roles-permissions'
            ? 'You have unsaved role priority changes. If you leave now, those changes will be discarded.'
            : 'You have unsaved changes in Setup & Settings. If you leave now, those edits will be discarded.'
        }
        confirmLabel="Discard Changes"
        cancelLabel="Stay Here"
        onConfirm={() => {
          const dest = pendingHref;
          setPendingHref(null);
          setHasUnsavedConfig(false);
          setHasUnsavedRoles(false);
          setMobileMenuOpen(false);
          if (dest) navigate(dest);
        }}
        onCancel={() => setPendingHref(null)}
      />
    </div>
  );
}

function GuildScopedRoute({ status, user, onLogout, onSignedOutEverywhere }) {
  const { guildId } = useParams();
  const { connectedGuilds, loadedOnce, selectGuild } = useGuilds();
  const validSnowflake = Boolean(guildId && /^\d{15,22}$/.test(guildId));

  // Set module-level guild scope synchronously before children mount and issue fetches.
  if (validSnowflake) {
    setActiveGuildId(guildId);
  }

  useEffect(() => {
    if (validSnowflake) {
      selectGuild(guildId);
    }
  }, [guildId, validSnowflake, selectGuild]);

  if (!validSnowflake) {
    return <Navigate to="/servers" replace />;
  }

  const activeGuild = connectedGuilds.find((g) => g.guild_id === guildId) || null;
  if (loadedOnce && !activeGuild) {
    return <Navigate to="/servers" replace />;
  }

  return (
    <GuildMetadataProvider
      key={guildId}
      enabled={Boolean(user)}
      guildId={guildId}
      botOnline={Boolean(status?.logged_in)}
    >
      <DossierProvider key={guildId}>
        <GuildScopedInner
          guildId={guildId}
          status={status}
          user={user}
          activeGuild={activeGuild}
          onLogout={onLogout}
          onSignedOutEverywhere={onSignedOutEverywhere}
        />
      </DossierProvider>
    </GuildMetadataProvider>
  );
}

function LegacyGuildRedirect({ subPath = '' }) {
  const location = useLocation();
  const { connectedGuilds, loadedOnce, resolveDefaultGuildId } = useGuilds();

  const targetGid = resolveDefaultGuildId();
  if (targetGid) {
    const dest = `/g/${targetGid}${subPath}${location.search || ''}`;
    return <Navigate to={dest} replace />;
  }

  if (!loadedOnce && connectedGuilds.length === 0) {
    return (
      <div className="bg-gray-900 text-white h-screen flex flex-col items-center justify-center gap-3 p-6">
        <BrandLogo className="h-16 w-auto opacity-95" />
        <p className="text-sm text-gray-300">Loading your Discord servers...</p>
      </div>
    );
  }

  return <Navigate to="/servers" replace />;
}

function AuthenticatedApp({ status, user, onLogout, onSignedOutEverywhere }) {
  const { isBotOwner } = useGuilds();

  return (
    <Routes>
      <Route
        path="/servers"
        element={
          <PlatformShell
            status={status}
            user={user}
            onLogout={onLogout}
            onSignedOutEverywhere={onSignedOutEverywhere}
          >
            <ServerPicker />
          </PlatformShell>
        }
      />
      <Route
        path="/owner/networks"
        element={
          isBotOwner ? (
            <PlatformShell
              status={status}
              user={user}
              onLogout={onLogout}
              onSignedOutEverywhere={onSignedOutEverywhere}
            >
              <OwnerNetworks />
            </PlatformShell>
          ) : (
            <Navigate to="/servers" replace />
          )
        }
      />
      <Route
        path="/g/:guildId/*"
        element={
          <GuildScopedRoute
            status={status}
            user={user}
            onLogout={onLogout}
            onSignedOutEverywhere={onSignedOutEverywhere}
          />
        }
      />
      <Route path="/" element={<LegacyGuildRedirect subPath="" />} />
      {LEGACY_STAFF_SUBPATHS.map((sub) => (
        <Route key={sub} path={sub} element={<LegacyGuildRedirect subPath={sub} />} />
      ))}
      <Route path="*" element={<LegacyGuildRedirect subPath="" />} />
    </Routes>
  );
}

function AppInner() {
  const toast = useToast();
  const location = useLocation();
  const [status, setStatus] = useState(null);
  const [user, setUser] = useState(null);
  const [sessionExpired, setSessionExpired] = useState(false);
  const [staffAccessDenied, setStaffAccessDenied] = useState(false);
  const [localAuthBlockedMessage, setLocalAuthBlockedMessage] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  const [authErrorParam] = useState(() =>
    new URLSearchParams(window.location.search).get('auth_error')
  );

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    if (params.has('auth_error')) {
      params.delete('auth_error');
      const next = params.toString();
      const cleanUrl = `${window.location.pathname}${next ? `?${next}` : ''}${window.location.hash}`;
      window.history.replaceState({}, '', cleanUrl);
    }
  }, []);

  useEffect(() => {
    setUnauthorizedHandler((detail, code) => {
      setUser(null);
      setActiveGuildId(null);
      if (code === 'local_bypass_rejected') {
        setLocalAuthBlockedMessage(
          detail || 'Local development bypass cannot be used through proxies or non-loopback hosts.'
        );
        setSessionExpired(false);
      } else {
        setSessionExpired(true);
      }
      setStaffAccessDenied(false);
    });
    return () => setUnauthorizedHandler(null);
  }, []);

  const loadBootstrap = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      setLocalAuthBlockedMessage(null);
      setStaffAccessDenied(false);
      const statusData = await apiFetch('/api/status', { suppressUnauthorized: true });
      setStatus(statusData);

      if ((statusData.missing_config || []).length === 0) {
        try {
          const me = await apiFetch('/api/auth/me', { suppressUnauthorized: true });
          setUser(me);
          setSessionExpired(false);
          setStaffAccessDenied(false);
          setLocalAuthBlockedMessage(null);
        } catch (authErr) {
          if (authErr.status === 401 || authErr.status === 403) {
            setUser(null);
            if (authErr.status === 403) {
              setStaffAccessDenied(true);
              setSessionExpired(false);
            } else if (!statusData.auth_required) {
              setLocalAuthBlockedMessage(
                authErr.message || 'Authentication was rejected for this connection.'
              );
              setSessionExpired(false);
            } else if (
              authErr.code === 'staff_access_revoked' ||
              authErr.message?.toLowerCase().includes('revoked')
            ) {
              setSessionExpired(true);
            }
          } else {
            throw authErr;
          }
        }
      }
    } catch (e) {
      setError(e.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadBootstrap();
  }, [loadBootstrap]);

  useEffect(() => {
    const timer = window.setInterval(async () => {
      try {
        const fresh = await apiFetch('/api/status', { suppressUnauthorized: true });
        setStatus((prev) => {
          if (prev && JSON.stringify(prev) === JSON.stringify(fresh)) {
            return prev;
          }
          return fresh;
        });
      } catch {
        // Keep current status on transient network hiccups
      }
    }, 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const handleLogout = async () => {
    try {
      await apiFetch('/api/auth/logout', { method: 'POST', suppressUnauthorized: true });
      setUser(null);
      setActiveGuildId(null);
      setSessionExpired(false);
      setStaffAccessDenied(false);
    } catch (e) {
      toast.error(`Couldn't sign you out right now: ${e.message}`);
    }
  };

  const handleSignedOutEverywhere = () => {
    setUser(null);
    setActiveGuildId(null);
    setSessionExpired(false);
    setStaffAccessDenied(false);
    toast.success('Signed out of all active browsers.');
  };

  const staffLoginHref = useMemo(() => {
    const params = new URLSearchParams(location.search);
    params.delete('auth_error');
    const qs = params.toString();
    const returnTo = `${location.pathname}${qs ? `?${qs}` : ''}`;
    if (
      returnTo &&
      returnTo !== '/' &&
      returnTo.startsWith('/') &&
      !returnTo.startsWith('//') &&
      returnTo.length <= 256
    ) {
      return apiUrl(`/api/auth/login?return_to=${encodeURIComponent(returnTo)}`);
    }
    return apiUrl('/api/auth/login');
  }, [location.pathname, location.search]);

  if (loading) {
    return (
      <div className="bg-gray-900 text-white h-screen flex flex-col items-center justify-center gap-4 p-6">
        <BrandLogo className="h-20 w-auto opacity-95" />
        <p className="text-sm text-gray-300">Loading WLM Staff Dashboard...</p>
      </div>
    );
  }

  if (error) {
    return (
      <div className="bg-gray-900 text-white h-screen flex flex-col items-center justify-center p-6">
        <div className="bg-gray-800 border border-red-500/80 rounded-xl p-6 max-w-lg w-full">
          <BrandLogo className="h-14 w-auto mb-4" />
          <h1 className="text-xl font-bold text-red-400 mb-2">Can&apos;t Reach the Bot Right Now</h1>
          <p className="text-sm text-gray-300 mb-4">
            The dashboard couldn&apos;t connect to the bot server ({error}).
          </p>
          <button
            type="button"
            onClick={loadBootstrap}
            className="bg-indigo-600 hover:bg-indigo-500 text-white text-sm font-semibold px-4 py-2 rounded-lg"
          >
            Try Again
          </button>
        </div>
      </div>
    );
  }

  if (status && (status.missing_config || []).length > 0) {
    return <ConfigError missingKeys={status.missing_config} onRetry={loadBootstrap} />;
  }

  if (status && !status.auth_required && !user) {
    return (
      <div className="min-h-screen bg-gray-900 text-white flex items-center justify-center p-4">
        <div className="bg-gray-800 border border-amber-500/70 rounded-xl shadow-xl p-8 max-w-lg w-full">
          <BrandLogo className="h-14 w-auto mb-4" />
          <h1 className="text-xl font-bold text-amber-300 mb-2">Dashboard Access Blocked</h1>
          <p className="text-sm text-gray-300 leading-relaxed mb-4">
            {localAuthBlockedMessage ||
              'Local development bypass is disabled for this connection. Open the dashboard directly from localhost (127.0.0.1) or configure Discord OAuth.'}
          </p>
          <button
            type="button"
            onClick={loadBootstrap}
            className="bg-indigo-600 hover:bg-indigo-500 text-white text-sm font-semibold px-4 py-2 rounded-lg"
          >
            Try Again
          </button>
        </div>
      </div>
    );
  }

  if (status && status.auth_required && !user) {
    return (
      <div className="min-h-screen bg-gray-900 text-white flex items-center justify-center p-4">
        <div className="bg-gray-800 border border-gray-700 rounded-xl shadow-xl p-8 max-w-md w-full text-center">
          <BrandLogo className="h-24 w-auto mx-auto mb-5" />
          <h1 className="text-2xl font-bold mb-2">WLM Staff Dashboard</h1>
          <p className="text-sm text-gray-400 mb-6">
            Sign in with Discord to manage your connected servers, invite the bot to a new server,
            review flags, check channel health, and configure community settings.
          </p>

          {staffAccessDenied && (
            <div className="mb-4 p-3 rounded-lg bg-red-900/50 border border-red-500 text-red-200 text-sm">
              Your currently signed-in Discord account does not have staff or server-management
              permissions on any eligible Discord server. Member self-service portals are linked
              below.
            </div>
          )}
          {!staffAccessDenied && sessionExpired && (
            <div className="mb-4 p-3 rounded-lg bg-amber-900/50 border border-amber-600 text-amber-200 text-sm">
              Your session expired. Sign in again to continue.
            </div>
          )}
          {authErrorParam === 'unauthorized' && (
            <div className="mb-4 p-3 rounded-lg bg-red-900/50 border border-red-500 text-red-200 text-sm">
              Your Discord account does not have staff or server-management permissions on an
              eligible server.
            </div>
          )}
          {authErrorParam === 'cancelled' && (
            <div className="mb-4 p-3 rounded-lg bg-amber-900/50 border border-amber-600 text-amber-200 text-sm">
              Discord sign-in was cancelled.
            </div>
          )}
          {authErrorParam === 'oauth_failed' && (
            <div className="mb-4 p-3 rounded-lg bg-red-900/50 border border-red-500 text-red-200 text-sm">
              Discord sign-in failed or timed out. Please try again.
            </div>
          )}
          {authErrorParam === 'discord_unavailable' && (
            <div className="mb-4 p-3 rounded-lg bg-amber-900/50 border border-amber-600 text-amber-200 text-sm">
              Discord was temporarily unavailable while checking your roles. Please try again.
            </div>
          )}

          {status.oauth_configured ? (
            <a
              href={staffLoginHref}
              className="inline-block w-full bg-indigo-600 hover:bg-indigo-500 text-white font-semibold py-3 px-4 rounded-lg transition"
            >
              Sign in with Discord
            </a>
          ) : (
            <div className="text-left bg-gray-900 border border-amber-600/60 rounded-lg p-4 text-sm text-gray-300 space-y-2">
              <p className="font-semibold text-amber-300">Discord sign-in isn&apos;t set up yet</p>
              <p>
                Add <code className="text-amber-200">DISCORD_CLIENT_ID</code>,{' '}
                <code className="text-amber-200">DISCORD_CLIENT_SECRET</code>, and{' '}
                <code className="text-amber-200">DISCORD_REDIRECT_URI</code> to <code>.env</code>, or
                enable local dev mode on <code>127.0.0.1</code>.
              </p>
            </div>
          )}
          <div className="mt-6 pt-4 border-t border-gray-700 flex flex-wrap justify-center gap-4 text-xs text-gray-400">
            <Link to="/legal/privacy" className="hover:text-indigo-300 transition">
              Privacy Policy
            </Link>
            <Link to="/privacy" className="hover:text-indigo-300 transition">
              My Privacy Settings
            </Link>
            <Link to="/profile" className="hover:text-indigo-300 transition">
              My Community Profile
            </Link>
            <Link to="/privacy/request" className="hover:text-indigo-300 transition">
              Data Request Form
            </Link>
            <Link to="/appeals" className="hover:text-indigo-300 transition">
              Moderation Appeals
            </Link>
            <Link to="/donate" className="hover:text-amber-300 transition">
              Support &amp; Claim Role
            </Link>
          </div>
        </div>
      </div>
    );
  }

  return (
    <GuildProvider user={user} enabled={Boolean(user)}>
      <AuthenticatedApp
        status={status}
        user={user}
        onLogout={handleLogout}
        onSignedOutEverywhere={handleSignedOutEverywhere}
      />
    </GuildProvider>
  );
}

function AppRouter() {
  const location = useLocation();
  const normalizedPath =
    location.pathname.length > 1 ? location.pathname.replace(/\/+$/, '') : location.pathname;

  if (normalizedPath === '/legal/privacy') {
    return <PublicPrivacyPolicy />;
  }
  if (normalizedPath === '/privacy/request') {
    return <PublicPrivacyRequest />;
  }
  if (normalizedPath === '/privacy') {
    return <MemberPrivacySettings />;
  }
  if (normalizedPath === '/profile') {
    return <MemberProfile />;
  }
  if (normalizedPath === '/appeals') {
    return <MemberAppeals />;
  }
  if (normalizedPath === '/donate') {
    return <MemberDonateClaim />;
  }
  return <AppInner />;
}

function App() {
  return (
    <ToastProvider>
      <AppRouter />
    </ToastProvider>
  );
}

export default App;
