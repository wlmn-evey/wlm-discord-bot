import React, {
  Suspense,
  lazy,
  useState,
  useEffect,
  useLayoutEffect,
  useCallback,
  useMemo,
  useRef,
} from 'react';
import {
  Routes,
  Route,
  Navigate,
  Link,
  useLocation,
  useNavigate,
  useParams,
  useSearchParams,
} from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowRightIcon,
} from '@heroicons/react/24/outline';
import BrandLogo from './components/BrandLogo';
import ComfortControls from './components/ComfortControls';
import MolecularField from './components/MolecularField';
import ConfigError from './components/ConfigError';
import ConfirmDialog from './components/ConfirmDialog';
import ErrorBoundary from './components/ErrorBoundary';
import { useToast } from './context/ToastContext';
import { ToastProvider } from './context/ToastProvider';
import { PreferencesProvider } from './context/PreferencesProvider';
import { useGuilds } from './context/GuildContext';
import { GuildProvider } from './context/GuildProvider';
import { useGuildMetadata } from './context/GuildMetadataContext';
import { GuildMetadataProvider } from './context/GuildMetadataProvider';
import { useDossier } from './context/DossierContext';
import { DossierProvider } from './context/DossierProvider';
import { PAGE_TITLES, findNavMeta } from './navigation';
import { apiFetch, apiUrl, setActiveGuildId, setUnauthorizedHandler } from './api';

const Sidebar = lazy(() => import('./components/Sidebar'));
const Header = lazy(() => import('./components/Header'));
const QuickJumpModal = lazy(() => import('./components/QuickJumpModal'));

const Dashboard = lazy(() => import('./pages/Dashboard'));
const Members = lazy(() => import('./pages/Members'));
const WelcomeWagon = lazy(() => import('./pages/WelcomeWagon'));
const Moderation = lazy(() => import('./pages/Moderation'));
const AutomodShield = lazy(() => import('./pages/AutomodShield'));
const SamReports = lazy(() => import('./pages/SamReports'));
const Community = lazy(() => import('./pages/Community'));
const GooseEvents = lazy(() => import('./pages/GooseEvents'));
const CommunityQa = lazy(() => import('./pages/CommunityQa'));
const SuggestionBox = lazy(() => import('./pages/SuggestionBox'));
const AskAMod = lazy(() => import('./pages/AskAMod'));
const RolesPermissions = lazy(() => import('./pages/RolesPermissions'));
const ChannelsStudio = lazy(() => import('./pages/ChannelsStudio'));
const Configuration = lazy(() => import('./pages/Configuration'));
const PrivacyAdmin = lazy(() => import('./pages/PrivacyAdmin'));
const AuditLog = lazy(() => import('./pages/AuditLog'));
const DonationsAdmin = lazy(() => import('./pages/DonationsAdmin'));
const AnnouncementsProfiles = lazy(() => import('./pages/AnnouncementsProfiles'));
const ServerPicker = lazy(() => import('./pages/ServerPicker'));
const OwnerNetworks = lazy(() => import('./pages/OwnerNetworks'));
const MemberPortal = lazy(() => import('./pages/MemberPortal'));
const PublicLeaderboard = lazy(() => import('./pages/PublicLeaderboard'));
const MemberProfile = lazy(() => import('./pages/MemberProfile'));
const MemberDonateClaim = lazy(() => import('./pages/MemberDonateClaim'));
const PublicPrivacyPolicy = lazy(() => import('./pages/PublicPrivacyPolicy'));
const PublicPrivacyRequest = lazy(() => import('./pages/PublicPrivacyRequest'));
const MemberPrivacySettings = lazy(() => import('./pages/MemberPrivacySettings'));
const MemberAppeals = lazy(() => import('./pages/MemberAppeals'));
const MemberDossierDrawer = lazy(() => import('./components/MemberDossierDrawer'));
const MySessionsModal = lazy(() => import('./components/MySessionsModal'));

function FullPageFallback() {
  return (
    <div
      role="status"
      aria-label="Loading page"
      className="wlm-atelier-bg text-ink min-h-screen flex flex-col items-center justify-center gap-4 p-6"
    >
      <BrandLogo className="h-14 w-auto opacity-95" />
      <p className="text-sm text-ink-muted">Loading view...</p>
    </div>
  );
}

function SectionRouteFallback() {
  return (
    <div
      role="status"
      aria-label="Loading section"
      className="max-w-[1520px] mx-auto space-y-5"
      style={{ padding: 'var(--wlm-page-pad)' }}
    >
      <div className="space-y-2.5">
        <div className="wlm-skeleton h-7 w-56" />
        <div className="wlm-skeleton h-4 w-96 max-w-full" />
      </div>
      <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
        <div className="wlm-surface p-5 space-y-3">
          <div className="wlm-skeleton h-4 w-28" />
          <div className="wlm-skeleton h-8 w-20" />
          <div className="wlm-skeleton h-3 w-full" />
        </div>
        <div className="wlm-surface p-5 space-y-3">
          <div className="wlm-skeleton h-4 w-32" />
          <div className="wlm-skeleton h-8 w-24" />
          <div className="wlm-skeleton h-3 w-full" />
        </div>
        <div className="wlm-surface p-5 space-y-3">
          <div className="wlm-skeleton h-4 w-24" />
          <div className="wlm-skeleton h-8 w-16" />
          <div className="wlm-skeleton h-3 w-full" />
        </div>
      </div>
      <div className="wlm-surface p-6 space-y-3">
        <div className="wlm-skeleton h-5 w-44" />
        <div className="wlm-skeleton h-14 w-full" />
        <div className="wlm-skeleton h-14 w-full" />
      </div>
    </div>
  );
}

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
  '/channels',
  '/announcements',
  '/donations',
  '/privacy-admin',
  '/audit-log',
  '/configuration',
];

function extractGuildSubpath(pathname, guildId) {
  const prefix = `/g/${guildId}`;
  if (!pathname.startsWith(prefix)) return '/';
  const rest = pathname.slice(prefix.length);
  return rest === '' ? '/' : rest.replace(/\/+$/, '') || '/';
}

function useQuickJumpShortcut(onOpen) {
  useEffect(() => {
    const onKeyDown = (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        onOpen();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onOpen]);
}

function PlatformShell({ status, user, onLogout, onSignedOutEverywhere, currentSection, children }) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const [quickJumpOpen, setQuickJumpOpen] = useState(false);
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const mainRef = useRef(null);
  const { connectedGuilds, isBotOwner } = useGuilds();
  const location = useLocation();

  const toggleQuickJump = useCallback(() => setQuickJumpOpen((v) => !v), []);
  useQuickJumpShortcut(toggleQuickJump);

  useEffect(() => {
    if (mainRef.current) {
      mainRef.current.scrollTop = 0;
    }
  }, [location.pathname]);

  const openSessions = status?.auth_required ? () => setSessionsOpen(true) : null;

  return (
    <div className="flex h-screen wlm-atelier-bg text-ink overflow-hidden">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-[80] focus:px-3.5 focus:py-2 focus:rounded-xl focus:bg-accent focus:text-on-accent focus:text-sm focus:font-semibold"
      >
        Skip to main content
      </a>
      <Suspense fallback={null}>
        <Sidebar
          user={user}
          guildId={null}
          guildName={null}
          activeGuild={null}
          connectedGuilds={connectedGuilds}
          isBotOwner={isBotOwner}
          mobileOpen={mobileMenuOpen}
          onClose={() => setMobileMenuOpen(false)}
          onOpenQuickJump={() => setQuickJumpOpen(true)}
          onOpenSessions={openSessions}
        />
      </Suspense>
      <div className="flex flex-col flex-1 min-w-0">
        <Suspense fallback={null}>
          <Header
            status={status}
            user={user}
            activeGuild={null}
            currentSection={currentSection}
            onLogout={onLogout}
            onSignedOutEverywhere={onSignedOutEverywhere}
            onOpenMenu={() => setMobileMenuOpen(true)}
            onOpenQuickJump={() => setQuickJumpOpen(true)}
            onOpenSessions={openSessions}
          />
        </Suspense>
        {status && !status.logged_in && (
          <div className="bg-ochre-bg border-b border-ochre-border px-6 py-2.5 text-sm text-ochre-ink">
            The bot is currently reconnecting to Discord. Live server actions will wait until it returns online.
          </div>
        )}
        <main ref={mainRef} id="main-content" className="flex-1 overflow-y-auto">
          <ErrorBoundary
            key={location.pathname}
            variant="section"
            title="This view ran into a snag"
            description="An unexpected display error occurred in this view. Your session is safe — try again or choose another section from the sidebar."
          >
            <div className="wlm-page-enter">
              <Suspense fallback={<SectionRouteFallback />}>{children}</Suspense>
            </div>
          </ErrorBoundary>
        </main>
      </div>
      <Suspense fallback={null}>
        <QuickJumpModal
          open={quickJumpOpen}
          onClose={() => setQuickJumpOpen(false)}
          guildId={null}
          activeGuild={null}
          user={user}
          connectedGuilds={connectedGuilds}
          isBotOwner={isBotOwner}
        />
      </Suspense>
      {status?.auth_required && (
        <Suspense fallback={null}>
          <MySessionsModal
            open={sessionsOpen}
            onClose={() => setSessionsOpen(false)}
            onSignedOutEverywhere={onSignedOutEverywhere}
          />
        </Suspense>
      )}
    </div>
  );
}

function GuildScopedInner({ guildId, status, user, activeGuild, onLogout, onSignedOutEverywhere }) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const [quickJumpOpen, setQuickJumpOpen] = useState(false);
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const [hasUnsavedConfig, setHasUnsavedConfig] = useState(false);
  const [hasUnsavedRoles, setHasUnsavedRoles] = useState(false);
  const [hasUnsavedChannels, setHasUnsavedChannels] = useState(false);
  const [pendingHref, setPendingHref] = useState(null);
  const mainRef = useRef(null);
  const { guildName, error: metadataError, loading: metadataLoading, refreshMetadata } = useGuildMetadata();
  const { connectedGuilds, isBotOwner } = useGuilds();
  const { target: dossierTarget, closeDossier } = useDossier();
  const location = useLocation();
  const navigate = useNavigate();

  const toggleQuickJump = useCallback(() => setQuickJumpOpen((v) => !v), []);
  useQuickJumpShortcut(toggleQuickJump);

  useEffect(() => {
    if (mainRef.current) {
      mainRef.current.scrollTop = 0;
    }
  }, [location.pathname]);

  const openSessions = status?.auth_required ? () => setSessionsOpen(true) : null;

  const subPath = extractGuildSubpath(location.pathname, guildId);
  const navMeta = useMemo(() => findNavMeta(subPath), [subPath]);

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
    if (subPath !== '/channels') {
      setHasUnsavedChannels(false);
    }
  }, [subPath, activeGuild?.name, guildName]);

  const isDirty =
    (hasUnsavedConfig && subPath === '/configuration') ||
    (hasUnsavedRoles && subPath === '/roles-permissions') ||
    (hasUnsavedChannels && subPath === '/channels');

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
    if (hasUnsavedChannels && subPath === '/channels' && href !== `/g/${guildId}/channels`) {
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
    <div className="flex h-screen wlm-atelier-bg text-ink overflow-hidden">
      <a
        href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:top-3 focus:left-3 focus:z-[80] focus:px-3.5 focus:py-2 focus:rounded-xl focus:bg-accent focus:text-on-accent focus:text-sm focus:font-semibold"
      >
        Skip to main content
      </a>
      <Suspense fallback={null}>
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
          onOpenQuickJump={() => setQuickJumpOpen(true)}
          onOpenSessions={openSessions}
        />
      </Suspense>
      <div className="flex flex-col flex-1 min-w-0">
        <Suspense fallback={null}>
          <Header
            status={status}
            user={effectiveUser}
            activeGuild={activeGuild}
            currentSection={navMeta.name}
            currentGroup={navMeta.groupLabel}
            onLogout={onLogout}
            onSignedOutEverywhere={onSignedOutEverywhere}
            onOpenMenu={() => setMobileMenuOpen(true)}
            onOpenQuickJump={() => setQuickJumpOpen(true)}
            onOpenSessions={openSessions}
          />
        </Suspense>
        {status && !status.logged_in && (
          <div className="bg-ochre-bg border-b border-ochre-border px-6 py-2.5 text-sm text-ochre-ink">
            The bot is currently reconnecting to Discord. Live server actions will wait until it returns online.
          </div>
        )}
        {metadataError && (
          <div
            role="alert"
            className="bg-clay-bg border-b border-clay-border px-6 py-2.5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-2"
          >
            <span>
              Could not load Discord channels and roles ({metadataError}). Some pickers may be temporarily incomplete.
            </span>
            <button
              type="button"
              disabled={metadataLoading}
              onClick={refreshMetadata}
              className="wlm-pressable px-3 py-1 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50 shrink-0"
            >
              {metadataLoading ? 'Retrying...' : 'Retry'}
            </button>
          </div>
        )}
        {activeGuild && !activeGuild.setup_completed && isAdmin && subPath !== '/configuration' && (
          <div className="bg-accent-soft border-b border-accent-border px-6 py-2.5 text-sm text-ink flex flex-wrap items-center justify-between gap-2">
            <span>
              <strong>{activeGuild.name}</strong> has not finished initial setup yet. Pick your
              moderation channels, onboarding roles, and optional modules in Setup &amp; Settings.
            </span>
            <Link
              to={`/g/${guildId}/configuration`}
              className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent shrink-0"
            >
              Open Setup Wizard
            </Link>
          </div>
        )}
        <main ref={mainRef} id="main-content" className="flex-1 overflow-y-auto">
          <ErrorBoundary
            key={location.pathname}
            variant="section"
            title="This section ran into a snag"
            description="An unexpected display error occurred on this page. Your navigation and other tools are unaffected — try again or switch sections."
          >
            <div className="wlm-page-enter">
              <Suspense fallback={<SectionRouteFallback />}>
                <Routes>
              <Route path="/" element={<Dashboard user={effectiveUser} activeGuild={activeGuild} />} />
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
                path="/channels"
                element={
                  isAdmin ? (
                    <ChannelsStudio user={effectiveUser} onDirtyChange={setHasUnsavedChannels} />
                  ) : (
                    <Navigate to={guildHome} replace />
                  )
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
                path="/audit-log"
                element={
                  isAdmin ? (
                    <AuditLog user={effectiveUser} activeGuild={activeGuild} />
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
              </Suspense>
            </div>
          </ErrorBoundary>
        </main>
      </div>
      <ErrorBoundary
        resetKey={dossierTarget?.userId || 'closed'}
        variant="drawer"
        title="Couldn't display member dossier"
        description="An unexpected display error occurred while rendering this member's dossier. The rest of your dashboard is unaffected."
        onReset={closeDossier}
      >
        <Suspense fallback={null}>
          <MemberDossierDrawer user={effectiveUser} activeGuild={activeGuild} />
        </Suspense>
      </ErrorBoundary>
      <Suspense fallback={null}>
        <QuickJumpModal
          open={quickJumpOpen}
          onClose={() => setQuickJumpOpen(false)}
          guildId={guildId}
          activeGuild={activeGuild}
          user={effectiveUser}
          connectedGuilds={connectedGuilds}
          isBotOwner={isBotOwner}
          onBeforeNavigate={handleGuardedNavigate}
        />
      </Suspense>
      {status?.auth_required && (
        <Suspense fallback={null}>
          <MySessionsModal
            open={sessionsOpen}
            onClose={() => setSessionsOpen(false)}
            onSignedOutEverywhere={onSignedOutEverywhere}
          />
        </Suspense>
      )}
      <ConfirmDialog
        open={Boolean(pendingHref)}
        variant="warning"
        title="Leave without saving changes?"
        description={
          subPath === '/roles-permissions'
            ? 'You have unsaved role priority changes. If you leave now, those changes will be discarded.'
            : subPath === '/channels'
              ? 'You have unsaved channel changes. If you leave now, those edits or order changes will be discarded.'
              : 'You have unsaved changes in Setup & Settings. If you leave now, those edits will be discarded.'
        }
        confirmLabel="Discard Changes"
        cancelLabel="Stay Here"
        onConfirm={() => {
          const dest = pendingHref;
          setPendingHref(null);
          setHasUnsavedConfig(false);
          setHasUnsavedRoles(false);
          setHasUnsavedChannels(false);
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

  // Set module-level guild scope in layout phase before child effects issue fetches,
  // and clear it cleanly when leaving the guild-scoped route.
  useLayoutEffect(() => {
    if (!validSnowflake) return undefined;
    setActiveGuildId(guildId);
    return () => {
      setActiveGuildId(null);
    };
  }, [guildId, validSnowflake]);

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
      <div className="wlm-atelier-bg text-ink h-screen flex flex-col items-center justify-center gap-4 p-6">
        <BrandLogo className="h-16 w-auto opacity-95" />
        <p className="text-sm text-ink-muted">Loading your Discord servers...</p>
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
            currentSection="Server Directory"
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
              currentSection="Community Networks"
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
  const [status, setStatus] = useState(null);
  const [user, setUser] = useState(null);
  const [sessionExpired, setSessionExpired] = useState(false);
  const [staffAccessDenied, setStaffAccessDenied] = useState(false);
  const [localAuthBlockedMessage, setLocalAuthBlockedMessage] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  const [searchParams, setSearchParams] = useSearchParams();
  const [authErrorParam] = useState(() => searchParams.get('auth_error'));

  useEffect(() => {
    if (!searchParams.has('auth_error')) return;
    const next = new URLSearchParams(searchParams);
    next.delete('auth_error');
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);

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
    let inFlight = false;
    let cancelled = false;
    const timer = window.setInterval(async () => {
      if (document.hidden || inFlight) return;
      inFlight = true;
      try {
        const fresh = await apiFetch('/api/status', { suppressUnauthorized: true });
        if (cancelled) return;
        setStatus((prev) => {
          if (prev && JSON.stringify(prev) === JSON.stringify(fresh)) {
            return prev;
          }
          return fresh;
        });
      } catch {
        // Keep current status on transient network hiccups
      } finally {
        inFlight = false;
      }
    }, 30_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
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

  if (loading) {
    return (
      <div className="wlm-atelier-bg text-ink h-screen flex flex-col items-center justify-center gap-4 p-6">
        <BrandLogo className="h-18 w-auto opacity-95" />
        <p className="text-sm text-ink-muted">Loading WLM Staff Dashboard...</p>
      </div>
    );
  }

  if (error) {
    return (
      <div className="wlm-atelier-bg text-ink h-screen flex flex-col items-center justify-center p-6 relative">
        <div className="fixed top-4 right-4 z-30">
          <ComfortControls />
        </div>
        <motion.div
          initial={{ opacity: 0, y: 12, scale: 0.985 }}
          animate={{ opacity: 1, y: 0, scale: 1 }}
          transition={{ duration: 0.36, ease: [0.16, 1, 0.3, 1] }}
          className="wlm-surface p-7 max-w-lg w-full space-y-4"
        >
          <BrandLogo className="h-12 w-auto" />
          <div>
            <h1 className="font-display text-xl font-bold text-clay-ink">
              Can&apos;t Reach the Bot Right Now
            </h1>
            <p className="text-sm text-ink-secondary mt-1.5 leading-relaxed">
              The dashboard could not connect to the bot server ({error}).
            </p>
          </div>
          <button
            type="button"
            onClick={loadBootstrap}
            className="wlm-pressable bg-accent hover:bg-accent-hover text-on-accent text-sm font-semibold px-4 py-2.5 rounded-xl"
          >
            Try Again
          </button>
        </motion.div>
      </div>
    );
  }

  if (status && (status.missing_config || []).length > 0) {
    return <ConfigError missingKeys={status.missing_config} onRetry={loadBootstrap} />;
  }

  if (status && !status.auth_required && !user) {
    return (
      <div className="min-h-screen wlm-atelier-bg text-ink flex items-center justify-center p-4 relative">
        <div className="fixed top-4 right-4 z-30">
          <ComfortControls />
        </div>
        <motion.div
          initial={{ opacity: 0, y: 12, scale: 0.985 }}
          animate={{ opacity: 1, y: 0, scale: 1 }}
          transition={{ duration: 0.36, ease: [0.16, 1, 0.3, 1] }}
          className="wlm-surface p-7 sm:p-8 max-w-lg w-full space-y-4"
        >
          <BrandLogo className="h-12 w-auto" />
          <div>
            <h1 className="font-display text-xl font-bold text-ochre-ink">
              Dashboard Access Blocked
            </h1>
            <p className="text-sm text-ink-secondary leading-relaxed mt-1.5">
              {localAuthBlockedMessage ||
                'Local development bypass is disabled for this connection. Open the dashboard directly from localhost (127.0.0.1) or configure Discord OAuth.'}
            </p>
          </div>
          <button
            type="button"
            onClick={loadBootstrap}
            className="wlm-pressable bg-accent hover:bg-accent-hover text-on-accent text-sm font-semibold px-4 py-2.5 rounded-xl"
          >
            Try Again
          </button>
        </motion.div>
      </div>
    );
  }

  if (status && status.auth_required && !user) {
    const portalLinks = [
      { num: '01', to: '/portal', label: 'Member Hub', desc: '14-day XP ledger, Tomato pouch & activity' },
      { num: '02', to: '/leaderboard', label: 'Leaderboards', desc: 'Public XP & 11-category Tomato rankings' },
      { num: '03', to: '/profile', label: 'Community Profile', desc: 'Bio, pronouns, timezone & birthday' },
      { num: '04', to: '/privacy', label: 'Privacy Settings', desc: 'Data exports, consents & granular opt-outs' },
      { num: '05', to: '/appeals', label: 'Moderation Appeals', desc: 'Check case history or submit an appeal' },
      { num: '06', to: '/donate', label: 'Supporter Role', desc: 'Link a Givebutter contribution' },
    ];

    return (
      <div className="min-h-screen bg-canvas text-ink flex flex-col">
        {/* Top Utility Strip */}
        <header className="border-b border-line bg-card px-4 sm:px-6 py-3">
          <div className="max-w-[1160px] mx-auto flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-3">
              <BrandLogo className="h-9 w-auto" />
              <div className="hidden sm:block leading-tight">
                <span className="font-atlas text-sm font-extrabold tracking-tight text-ink block">
                  Wanna Learn More Network
                </span>
                <span className="font-mono text-[11px] text-ink-muted block">
                  Staff Console &amp; Member Atlas
                </span>
              </div>
            </div>
            <div className="flex items-center gap-2.5">
              <span
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs font-medium border ${
                  status.logged_in
                    ? 'bg-sage-bg text-sage-ink border-sage-border'
                    : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                }`}
              >
                <span
                  className={`h-2 w-2 rounded-full ${
                    status.logged_in ? 'wlm-status-dot bg-sage-fill' : 'bg-ochre-fill'
                  }`}
                  aria-hidden="true"
                />
                <span>{status.logged_in ? status.bot_tag || 'Bot Online' : 'Reconnecting'}</span>
              </span>
              <ComfortControls />
            </div>
          </div>
        </header>

        {/* Main Asymmetric Printshop Atlas Entry */}
        <main className="flex-1 flex items-center justify-center px-4 sm:px-6 py-8 sm:py-12">
          <div className="w-full max-w-[1160px] border border-line rounded-2xl overflow-hidden grid grid-cols-1 lg:grid-cols-12">
            {/* Left 7 Cols: Drenched Deep Lagoon Staff & Community Entry */}
            <section className="lg:col-span-7 wlm-band-lagoon relative overflow-hidden p-7 sm:p-10 flex flex-col justify-between gap-8">
              <MolecularField density={18} />
              <div className="relative z-10 space-y-5">
                <p className="font-mono text-xs font-semibold uppercase tracking-[0.12em] text-band-lagoon-muted">
                  WLMN / Community Operations
                </p>
                <h1 className="font-atlas text-3xl sm:text-4xl font-extrabold tracking-tight text-band-lagoon-ink leading-[1.12]">
                  A calm command center for a busy learning network.
                </h1>
                <p className="text-base text-band-lagoon-muted leading-relaxed max-w-[54ch]">
                  Sign in with Discord to triage member flags, welcome newcomers, inspect channel
                  health in the SAM Observatory, and manage connected sister servers.
                </p>

                <div className="space-y-2.5">
                  {staffAccessDenied && (
                    <div className="p-3.5 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm leading-relaxed">
                      Your signed-in Discord account does not have staff or server-management
                      permissions on an eligible server. Member self-service portals are linked on
                      the right.
                    </div>
                  )}
                  {!staffAccessDenied && sessionExpired && (
                    <div className="p-3.5 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink text-sm">
                      Your session expired. Sign in again to continue.
                    </div>
                  )}
                  {authErrorParam === 'unauthorized' && (
                    <div className="p-3.5 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm">
                      Your Discord account does not have staff or server-management permissions on
                      an eligible server.
                    </div>
                  )}
                  {authErrorParam === 'cancelled' && (
                    <div className="p-3.5 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink text-sm">
                      Discord sign-in was cancelled.
                    </div>
                  )}
                  {authErrorParam === 'oauth_failed' && (
                    <div className="p-3.5 rounded-xl bg-clay-bg border border-clay-border text-clay-ink text-sm">
                      Discord sign-in failed or timed out. Please try again.
                    </div>
                  )}
                  {authErrorParam === 'discord_unavailable' && (
                    <div className="p-3.5 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink text-sm">
                      Discord was temporarily unavailable while checking your roles. Please try
                      again.
                    </div>
                  )}
                </div>

                {status.oauth_configured ? (
                  <div className="flex flex-wrap items-center gap-3 pt-1">
                    <a
                      href={apiUrl('/api/auth/login')}
                      className="group wlm-pressable inline-flex items-center justify-center gap-2 rounded-xl bg-band-lagoon-ink text-band-lagoon font-semibold py-3.5 px-6 text-sm hover:opacity-95 transition-opacity"
                    >
                      <span>Sign in with Discord</span>
                      <ArrowRightIcon
                        className="h-4 w-4 transition-transform duration-150 group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </a>
                    <Link
                      to="/portal"
                      className="wlm-pressable inline-flex items-center justify-center gap-2 rounded-xl border border-band-lagoon-line bg-band-lagoon-surface hover:opacity-95 text-band-lagoon-ink font-semibold py-3.5 px-5 text-sm"
                    >
                      <span>Open Member Hub</span>
                    </Link>
                  </div>
                ) : (
                  <div className="rounded-xl border border-band-lagoon-line bg-band-lagoon-surface p-4 text-sm text-band-lagoon-ink space-y-2">
                    <p className="font-semibold text-band-lagoon-warm">
                      Discord sign-in is not set up yet
                    </p>
                    <p className="leading-relaxed text-band-lagoon-muted">
                      Add <code className="font-mono text-band-lagoon-ink">DISCORD_CLIENT_ID</code>,{' '}
                      <code className="font-mono text-band-lagoon-ink">DISCORD_CLIENT_SECRET</code>,
                      and{' '}
                      <code className="font-mono text-band-lagoon-ink">DISCORD_REDIRECT_URI</code> to{' '}
                      <code className="font-mono">.env</code>, or enable local dev mode on{' '}
                      <code className="font-mono">127.0.0.1</code>.
                    </p>
                  </div>
                )}
              </div>

              <div className="relative z-10 pt-5 border-t border-band-lagoon-line/70 flex flex-wrap items-center gap-x-5 gap-y-2 font-mono text-xs text-band-lagoon-muted">
                <span>Built-in Calm Motion</span>
                <span aria-hidden="true">·</span>
                <span>Daylight &amp; Twilight Themes</span>
                <span aria-hidden="true">·</span>
                <span>Atkinson Hyperlegible Type</span>
              </div>
            </section>

            {/* Right 5 Cols: Hairline Member Self-Service Index */}
            <aside className="lg:col-span-5 bg-card flex flex-col justify-between border-t lg:border-t-0 lg:border-l border-line">
              <div>
                <div className="px-6 py-4 border-b border-line bg-canvas/70">
                  <h2 className="font-display text-xs font-extrabold uppercase tracking-[0.1em] text-ink">
                    Member Self-Service Portals
                  </h2>
                  <p className="text-xs text-ink-muted mt-0.5">
                    Everyday tools for community members, no staff role needed.
                  </p>
                </div>

                <ul className="divide-y divide-line">
                  {portalLinks.map((portal) => (
                    <li key={portal.to}>
                      <Link
                        to={portal.to}
                        className="group px-6 py-3.5 flex items-center justify-between gap-3 hover:bg-hover/65 transition-colors"
                      >
                        <div className="flex items-baseline gap-3 min-w-0">
                          <span className="font-mono text-xs font-bold text-ink-muted shrink-0">
                            {portal.num}
                          </span>
                          <div className="min-w-0">
                            <span className="font-atlas text-sm font-bold text-ink group-hover:text-accent-ink block truncate">
                              {portal.label}
                            </span>
                            <span className="text-xs text-ink-muted block truncate mt-0.5">
                              {portal.desc}
                            </span>
                          </div>
                        </div>
                        <ArrowRightIcon
                          className="h-4 w-4 text-ink-muted group-hover:text-accent-ink shrink-0 transition-transform duration-150 group-hover:translate-x-0.5"
                          aria-hidden="true"
                        />
                      </Link>
                    </li>
                  ))}
                </ul>
              </div>

              <div className="wlm-band-sage px-6 py-3.5 border-t border-band-sage-line flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-band-sage-ink">Public Privacy &amp; Data</span>
                <div className="flex items-center gap-3 text-band-sage-accent font-semibold">
                  <Link to="/legal/privacy" className="hover:underline">
                    Privacy Policy
                  </Link>
                  <span aria-hidden="true" className="text-band-sage-muted">
                    ·
                  </span>
                  <Link to="/privacy/request" className="hover:underline">
                    Data Request Form
                  </Link>
                </div>
              </div>
            </aside>
          </div>
        </main>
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

  useEffect(() => {
    window.scrollTo(0, 0);
  }, [location.pathname]);

  const portalElement =
    normalizedPath === '/portal' ? (
      <MemberPortal />
    ) : normalizedPath === '/leaderboard' ? (
      <PublicLeaderboard />
    ) : normalizedPath === '/legal/privacy' ? (
      <PublicPrivacyPolicy />
    ) : normalizedPath === '/privacy/request' ? (
      <PublicPrivacyRequest />
    ) : normalizedPath === '/privacy' ? (
      <MemberPrivacySettings />
    ) : normalizedPath === '/profile' ? (
      <MemberProfile />
    ) : normalizedPath === '/appeals' ? (
      <MemberAppeals />
    ) : normalizedPath === '/donate' ? (
      <MemberDonateClaim />
    ) : null;

  if (portalElement) {
    return (
      <ErrorBoundary key={location.pathname} variant="page">
        <Suspense fallback={<FullPageFallback />}>{portalElement}</Suspense>
      </ErrorBoundary>
    );
  }

  return (
    <ErrorBoundary variant="page">
      <AppInner />
    </ErrorBoundary>
  );
}

function App() {
  return (
    <PreferencesProvider>
      <ToastProvider>
        <AppRouter />
      </ToastProvider>
    </PreferencesProvider>
  );
}

export default App;
