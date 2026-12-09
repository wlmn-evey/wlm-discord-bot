import React, {
  Suspense,
  lazy,
  useContext,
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
  UNSAFE_NavigationContext,
  useLocation,
  useNavigate,
  useParams,
  useSearchParams,
} from 'react-router-dom';
import { motion } from 'motion/react';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowTopRightOnSquareIcon,
  BeakerIcon,
  ExclamationTriangleIcon,
} from '@heroicons/react/24/outline';
import BrandLogo from './components/BrandLogo';
import ComfortControls from './components/ComfortControls';
import MolecularField from './components/MolecularField';
import ConfigError from './components/ConfigError';
import ConfirmDialog from './components/ConfirmDialog';
import ErrorBoundary from './components/ErrorBoundary';
import ModalPortal from './components/ModalPortal';
import RehearsalBanner from './components/rehearsal/RehearsalBanner';
import { hasOpenModal, useModalEscape } from './components/modalStack';
import { useFocusTrap } from './hooks/useFocusTrap';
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
import { SANDBOX_GUILD_ID, SANDBOX_USER, isSandboxGuildId } from './sandbox';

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
const RehearsalStudio = lazy(() => import('./pages/RehearsalStudio'));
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
      className="bg-canvas text-ink min-h-screen flex flex-col items-center justify-center gap-4 p-6"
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
        <div className="wlm-ledger rounded-xl p-5 space-y-3">
          <div className="wlm-skeleton h-4 w-28" />
          <div className="wlm-skeleton h-8 w-20" />
          <div className="wlm-skeleton h-3 w-full" />
        </div>
        <div className="wlm-ledger rounded-xl p-5 space-y-3">
          <div className="wlm-skeleton h-4 w-32" />
          <div className="wlm-skeleton h-8 w-24" />
          <div className="wlm-skeleton h-3 w-full" />
        </div>
        <div className="wlm-ledger rounded-xl p-5 space-y-3">
          <div className="wlm-skeleton h-4 w-24" />
          <div className="wlm-skeleton h-8 w-16" />
          <div className="wlm-skeleton h-3 w-full" />
        </div>
      </div>
      <div className="wlm-ledger rounded-xl p-6 space-y-3">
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
  '/rehearsal',
];

function isSandboxPathname(pathname) {
  if (!pathname) return false;
  const normalized = pathname.length > 1 ? pathname.replace(/\/+$/, '') : pathname;
  return (
    normalized === '/sandbox' ||
    normalized === `/g/${SANDBOX_GUILD_ID}` ||
    normalized.startsWith(`/g/${SANDBOX_GUILD_ID}/`)
  );
}

function extractGuildSubpath(pathname, guildId) {
  const prefix = `/g/${guildId}`;
  if (!pathname.startsWith(prefix)) return '/';
  const rest = pathname.slice(prefix.length);
  return rest === '' ? '/' : rest.replace(/\/+$/, '') || '/';
}

function buildStaffLoginHref(pathname, search = '') {
  const candidate = `${pathname || '/'}${search || ''}`;
  if (candidate && candidate !== '/' && candidate.startsWith('/') && !candidate.startsWith('//')) {
    return apiUrl(`/api/auth/login?return_to=${encodeURIComponent(candidate)}`);
  }
  return apiUrl('/api/auth/login');
}

function resolveTargetPathname(to, currentPathname) {
  if (typeof to === 'string') {
    if (!to) return currentPathname;
    try {
      const base = new URL(currentPathname || '/', 'http://localhost');
      return new URL(to, base).pathname.replace(/\/+$/, '') || '/';
    } catch {
      return to.split(/[?#]/)[0].replace(/\/+$/, '') || '/';
    }
  }
  if (to && typeof to === 'object' && typeof to.pathname === 'string') {
    return to.pathname.replace(/\/+$/, '') || '/';
  }
  return currentPathname;
}

function useQuickJumpShortcut(onOpen, isQuickJumpOpen = false) {
  useEffect(() => {
    const onKeyDown = (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        if (!isQuickJumpOpen && hasOpenModal()) {
          return;
        }
        e.preventDefault();
        onOpen();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [onOpen, isQuickJumpOpen]);
}

function useDirtyNavigationBlocker(isDirty, location, onBlock, bypassGuardRef) {
  const navCtx = useContext(UNSAFE_NavigationContext);
  const navigator = navCtx?.navigator;
  const onBlockRef = useRef(onBlock);
  onBlockRef.current = onBlock;

  const currentPathname = (location.pathname || '/').replace(/\/+$/, '') || '/';
  const currentFullUrl = `${location.pathname}${location.search || ''}${location.hash || ''}`;
  const lastHistoryStateRef = useRef(
    typeof window !== 'undefined' ? window.history.state : null
  );

  useEffect(() => {
    if (typeof window !== 'undefined') {
      lastHistoryStateRef.current = window.history.state;
    }
  }, [location.pathname, location.search, location.hash]);

  useEffect(() => {
    if (!isDirty || !navigator) return undefined;

    const origPush = typeof navigator.push === 'function' ? navigator.push : null;
    const origReplace = typeof navigator.replace === 'function' ? navigator.replace : null;
    const origGo = typeof navigator.go === 'function' ? navigator.go : null;

    if (origPush) {
      navigator.push = function guardedPush(to, state, opts) {
        if (bypassGuardRef.current) {
          return origPush.call(navigator, to, state, opts);
        }
        const nextPath = resolveTargetPathname(to, currentPathname);
        if (nextPath === currentPathname) {
          return origPush.call(navigator, to, state, opts);
        }
        onBlockRef.current({
          run: () => origPush.call(navigator, to, state, opts),
        });
        return undefined;
      };
    }

    if (origReplace) {
      navigator.replace = function guardedReplace(to, state, opts) {
        if (bypassGuardRef.current) {
          return origReplace.call(navigator, to, state, opts);
        }
        const nextPath = resolveTargetPathname(to, currentPathname);
        if (nextPath === currentPathname) {
          return origReplace.call(navigator, to, state, opts);
        }
        onBlockRef.current({
          run: () => origReplace.call(navigator, to, state, opts),
        });
        return undefined;
      };
    }

    if (origGo) {
      navigator.go = function guardedGo(delta) {
        if (bypassGuardRef.current || delta === 0) {
          return origGo.call(navigator, delta);
        }
        onBlockRef.current({
          run: () => origGo.call(navigator, delta),
        });
        return undefined;
      };
    }

    const handlePopState = (e) => {
      if (bypassGuardRef.current) return;
      const nextPath = (window.location.pathname || '/').replace(/\/+$/, '') || '/';
      if (nextPath === currentPathname) return;
      const targetUrl = `${window.location.pathname}${window.location.search || ''}${window.location.hash || ''}`;
      e.stopImmediatePropagation();
      try {
        window.history.pushState(lastHistoryStateRef.current, '', currentFullUrl);
      } catch {
        // Ignore restricted history API contexts
      }
      onBlockRef.current({
        run: () => {
          if (origReplace) {
            origReplace.call(navigator, targetUrl);
          } else if (origPush) {
            origPush.call(navigator, targetUrl);
          }
        },
      });
    };

    window.addEventListener('popstate', handlePopState, true);

    return () => {
      window.removeEventListener('popstate', handlePopState, true);
      if (origPush) navigator.push = origPush;
      if (origReplace) navigator.replace = origReplace;
      if (origGo) navigator.go = origGo;
    };
  }, [isDirty, navigator, currentPathname, currentFullUrl, bypassGuardRef]);
}

function SessionReauthModal({ open, detail, loginHref, onRecovered, onSignOutToLogin }) {
  const panelRef = useRef(null);
  const [checking, setChecking] = useState(false);
  const [statusMessage, setStatusMessage] = useState(null);
  const inFlightRef = useRef(false);

  useFocusTrap(panelRef, open);
  useModalEscape(open, () => {}, true);

  const checkSession = useCallback(
    async ({ silent = false } = {}) => {
      if (inFlightRef.current) return;
      inFlightRef.current = true;
      if (!silent) {
        setChecking(true);
        setStatusMessage(null);
      }
      try {
        const me = await apiFetch('/api/auth/me', { suppressUnauthorized: true });
        if (me) {
          setStatusMessage(null);
          onRecovered(me);
        }
      } catch (err) {
        if (!silent) {
          setStatusMessage(
            err?.status === 401
              ? 'Still signed out. Finish signing in with Discord in the other tab, then click Resume Session.'
              : err?.message || 'Could not check your session right now. Please try again.'
          );
        }
      } finally {
        inFlightRef.current = false;
        if (!silent) {
          setChecking(false);
        }
      }
    },
    [onRecovered]
  );

  useEffect(() => {
    if (!open) {
      setStatusMessage(null);
      setChecking(false);
      return undefined;
    }
    const onFocusOrVisible = () => {
      if (!document.hidden) {
        checkSession({ silent: true });
      }
    };
    window.addEventListener('focus', onFocusOrVisible);
    document.addEventListener('visibilitychange', onFocusOrVisible);
    const pollId = window.setInterval(() => {
      if (!document.hidden) {
        checkSession({ silent: true });
      }
    }, 4000);
    return () => {
      window.removeEventListener('focus', onFocusOrVisible);
      document.removeEventListener('visibilitychange', onFocusOrVisible);
      window.clearInterval(pollId);
    };
  }, [open, checkSession]);

  if (!open) return null;

  return (
    <ModalPortal>
      <div
        className="fixed inset-0 z-[75] flex items-center justify-center p-4"
        role="dialog"
        aria-modal="true"
        aria-labelledby="session-reauth-title"
      >
        <div
          className="fixed inset-0 backdrop-blur-[2px]"
          style={{ backgroundColor: 'var(--scrim)' }}
          aria-hidden="true"
        />
        <div
          ref={panelRef}
          tabIndex={-1}
          className="wlm-popover relative z-10 w-full max-w-md rounded-2xl p-6 space-y-4 focus:outline-none"
        >
          <div className="flex items-start gap-3">
            <div className="p-2.5 rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink shrink-0">
              <ExclamationTriangleIcon className="h-5 w-5" aria-hidden="true" />
            </div>
            <div className="min-w-0">
              <h2
                id="session-reauth-title"
                className="font-display text-lg font-bold text-ink tracking-tight"
              >
                Session Expired
              </h2>
              <p className="text-sm text-ink-secondary mt-1 leading-relaxed">
                {detail ||
                  'Your staff session ended, but your open page and any unsaved edits are still preserved behind this dialog.'}
              </p>
            </div>
          </div>

          <p className="text-xs text-ink-muted leading-relaxed">
            Sign back in with Discord in a new tab so your current edits stay untouched, then
            return here to resume automatically.
          </p>

          {statusMessage && (
            <div
              role="status"
              className="rounded-xl bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-xs text-ochre-ink"
            >
              {statusMessage}
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2.5 pt-1">
            <a
              href={loginHref}
              target="_blank"
              rel="noopener noreferrer"
              className="wlm-pressable inline-flex items-center justify-center gap-1.5 rounded-xl bg-accent hover:bg-accent-hover text-on-accent text-sm font-semibold px-4 py-2.5"
            >
              <span>Sign in in New Tab</span>
              <ArrowTopRightOnSquareIcon className="h-4 w-4" aria-hidden="true" />
            </a>
            <button
              type="button"
              disabled={checking}
              onClick={() => checkSession({ silent: false })}
              className="wlm-pressable inline-flex items-center justify-center gap-1.5 rounded-xl border border-line bg-card hover:bg-hover text-ink text-sm font-semibold px-4 py-2.5 disabled:opacity-50"
            >
              <ArrowPathIcon
                className={`h-4 w-4 ${checking ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
              <span>{checking ? 'Checking...' : 'Resume Session'}</span>
            </button>
          </div>

          <div className="pt-2 border-t border-line flex items-center justify-between gap-2 text-xs">
            <span className="text-ink-muted">Want to discard unsaved work instead?</span>
            <button
              type="button"
              onClick={onSignOutToLogin}
              className="font-semibold text-clay-ink hover:underline"
            >
              Go to Sign-In Screen
            </button>
          </div>
        </div>
      </div>
    </ModalPortal>
  );
}

function PlatformShell({ status, user, onLogout, onSignedOutEverywhere, currentSection, children }) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const [quickJumpOpen, setQuickJumpOpen] = useState(false);
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const mainRef = useRef(null);
  const { connectedGuilds, isBotOwner } = useGuilds();
  const location = useLocation();

  const toggleQuickJump = useCallback(() => setQuickJumpOpen((v) => !v), []);
  useQuickJumpShortcut(toggleQuickJump, quickJumpOpen);

  useEffect(() => {
    if (mainRef.current) {
      mainRef.current.scrollTop = 0;
    }
  }, [location.pathname]);

  const openSessions = status?.auth_required ? () => setSessionsOpen(true) : null;

  return (
    <div className="flex h-screen bg-canvas text-ink overflow-hidden">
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
            description="An unexpected display error occurred in this view. Your session is safe. Try again or choose another section from the sidebar."
          >
            <Suspense fallback={<SectionRouteFallback />}>{children}</Suspense>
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

function GuildScopedInner({
  guildId,
  status,
  user,
  activeGuild,
  hasRealSession = true,
  onLogout,
  onSignedOutEverywhere,
}) {
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);
  const [quickJumpOpen, setQuickJumpOpen] = useState(false);
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const [hasUnsavedConfig, setHasUnsavedConfig] = useState(false);
  const [hasUnsavedRoles, setHasUnsavedRoles] = useState(false);
  const [hasUnsavedChannels, setHasUnsavedChannels] = useState(false);
  const [pendingNav, setPendingNav] = useState(null);
  const bypassGuardRef = useRef(false);
  const mainRef = useRef(null);
  const { guildName, error: metadataError, loading: metadataLoading, refreshMetadata } = useGuildMetadata();
  const { connectedGuilds, isBotOwner, isSandboxActive, exitSandbox } = useGuilds();
  const { target: dossierTarget, closeDossier } = useDossier();
  const location = useLocation();
  const navigate = useNavigate();
  const isSandbox = Boolean(isSandboxActive || isSandboxGuildId(guildId));

  const toggleQuickJump = useCallback(() => setQuickJumpOpen((v) => !v), []);
  useQuickJumpShortcut(toggleQuickJump, quickJumpOpen);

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
      capabilities: activeGuild?.capabilities || null,
    }),
    [user, guildId, activeGuild]
  );

  useEffect(() => {
    const section = PAGE_TITLES[subPath] || 'Dashboard';
    const label = activeGuild?.name || guildName || 'Staff Console';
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

  useDirtyNavigationBlocker(isDirty, location, setPendingNav, bypassGuardRef);

  const handleGuardedNavigate = useCallback(
    (href) => {
      if (!isDirty) return true;
      const nextPath = resolveTargetPathname(href, location.pathname);
      const currentPath = (location.pathname || '/').replace(/\/+$/, '') || '/';
      if (nextPath === currentPath) return true;
      setPendingNav({ run: () => navigate(href) });
      return false;
    },
    [isDirty, location.pathname, navigate]
  );

  const handleExitSandbox = useCallback(() => {
    const dest = hasRealSession ? '/servers' : '/';
    if (!handleGuardedNavigate(dest)) return;
    exitSandbox();
    navigate(dest);
  }, [hasRealSession, handleGuardedNavigate, exitSandbox, navigate]);

  const caps = effectiveUser?.capabilities;
  const canManageWelcomeWagon = Boolean(caps && (caps.is_admin || caps.is_welcome_wagon));
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const canAccessAutomod = Boolean(
    caps && (caps.is_admin || caps.is_moderator || caps.is_welcome_wagon)
  );
  const isAdmin = Boolean(caps && caps.is_admin);
  const donationsEnabled = Boolean(!activeGuild || activeGuild.share_givebutter_supporters);

  const guildHome = `/g/${guildId}`;
  const setupSkipKey = `wlm_setup_skipped_${guildId}`;
  const [setupSkipped, setSetupSkipped] = useState(() => {
    try {
      return window.sessionStorage.getItem(setupSkipKey) === 'true';
    } catch {
      return false;
    }
  });

  useEffect(() => {
    try {
      setSetupSkipped(window.sessionStorage.getItem(`wlm_setup_skipped_${guildId}`) === 'true');
    } catch {
      setSetupSkipped(false);
    }
  }, [guildId]);

  const handleSkipSetup = useCallback(() => {
    try {
      window.sessionStorage.setItem(`wlm_setup_skipped_${guildId}`, 'true');
    } catch {
      // Ignore storage errors in private browsing
    }
    setSetupSkipped(true);
    navigate(guildHome);
  }, [guildId, guildHome, navigate]);

  const isPreviewQuery = useMemo(() => {
    try {
      return new URLSearchParams(location.search).get('preview') === '1';
    } catch {
      return false;
    }
  }, [location.search]);

  useEffect(() => {
    if (!isPreviewQuery || !guildId) return;
    try {
      window.sessionStorage.setItem(`wlm_setup_skipped_${guildId}`, 'true');
    } catch {
      // Ignore storage errors
    }
    setSetupSkipped(true);
  }, [isPreviewQuery, guildId]);

  const shouldGuideToSetup = Boolean(
    activeGuild && !activeGuild.setup_completed && isAdmin && !setupSkipped && !isPreviewQuery
  );

  return (
    <div className="flex h-screen bg-canvas text-ink overflow-hidden">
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
        {!isSandbox && status && !status.logged_in && (
          <div className="bg-ochre-bg border-b border-ochre-border px-6 py-2.5 text-sm text-ochre-ink">
            The bot is currently reconnecting to Discord. Live server actions will wait until it returns online.
          </div>
        )}
        <RehearsalBanner
          guildId={guildId}
          isSandbox={isSandbox}
          isAdmin={isAdmin}
          currentSubPath={subPath}
          onExitSandbox={handleExitSandbox}
        />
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
        {activeGuild &&
          !activeGuild.setup_completed &&
          isAdmin &&
          subPath !== '/configuration' &&
          subPath !== '/rehearsal' && (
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
            description="An unexpected display error occurred on this page. Your navigation and other tools are unaffected. Try again or switch sections."
          >
              <Suspense fallback={<SectionRouteFallback />}>
                <Routes>
              <Route
                path="/"
                element={
                  shouldGuideToSetup ? (
                    <Navigate to={`/g/${guildId}/configuration`} replace />
                  ) : (
                    <Dashboard user={effectiveUser} activeGuild={activeGuild} />
                  )
                }
              />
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
                  canAccessAutomod ? (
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
                      activeGuild={activeGuild}
                      onSkipSetup={handleSkipSetup}
                      onDirtyChange={setHasUnsavedConfig}
                      onBeforeNavigate={handleGuardedNavigate}
                    />
                  ) : (
                    <Navigate to={guildHome} replace />
                  )
                }
              />
              <Route
                path="/rehearsal"
                element={
                  isAdmin ? (
                    <RehearsalStudio user={effectiveUser} activeGuild={activeGuild} />
                  ) : (
                    <Navigate to={guildHome} replace />
                  )
                }
              />
                <Route path="*" element={<Navigate to={guildHome} replace />} />
                </Routes>
              </Suspense>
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
        open={Boolean(pendingNav)}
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
          const action = pendingNav;
          setPendingNav(null);
          bypassGuardRef.current = true;
          setHasUnsavedConfig(false);
          setHasUnsavedRoles(false);
          setHasUnsavedChannels(false);
          setMobileMenuOpen(false);
          try {
            action?.run?.();
          } finally {
            queueMicrotask(() => {
              bypassGuardRef.current = false;
            });
          }
        }}
        onCancel={() => setPendingNav(null)}
      />
    </div>
  );
}

function GuildScopedRoute({ status, user, onLogout, onSignedOutEverywhere }) {
  const { guildId } = useParams();
  const {
    connectedGuilds,
    guildsLoaded,
    loadedOnce,
    selectGuild,
    sandboxGuild,
    enterSandbox,
    exitSandbox,
  } = useGuilds();
  const isGuildsReady = guildsLoaded ?? loadedOnce;
  const validSnowflake = Boolean(guildId && /^\d{15,22}$/.test(guildId));
  const isSandbox = isSandboxGuildId(guildId);
  const activeGuild = isSandbox
    ? sandboxGuild
    : validSnowflake
      ? connectedGuilds.find((g) => g.guild_id === guildId) || null
      : null;
  const authorized = isSandbox
    ? Boolean(sandboxGuild)
    : Boolean(validSnowflake && isGuildsReady && activeGuild);
  const effectiveAuthUser = user || (isSandbox ? SANDBOX_USER : null);
  const effectiveStatus = useMemo(() => {
    if (!isSandbox) return status;
    return {
      ...(status || {}),
      logged_in: true,
      bot_tag: status?.bot_tag || 'Community Bot (Sandbox)',
      auth_required: Boolean(user && status?.auth_required),
    };
  }, [isSandbox, status, user]);

  // Set module-level guild scope only after guild access is verified,
  // and clear it cleanly when leaving the guild-scoped route.
  useLayoutEffect(() => {
    if (!authorized) return undefined;
    setActiveGuildId(guildId);
    return () => {
      setActiveGuildId(null);
    };
  }, [guildId, authorized]);

  useEffect(() => {
    if (!authorized) return undefined;
    if (isSandbox) {
      enterSandbox();
      return () => {
        exitSandbox();
      };
    }
    selectGuild(guildId);
    return undefined;
  }, [guildId, authorized, isSandbox, enterSandbox, exitSandbox, selectGuild]);

  if (!validSnowflake) {
    return <Navigate to={user ? '/servers' : '/'} replace />;
  }

  if (!isSandbox && !isGuildsReady) {
    return (
      <div
        role="status"
        aria-label="Verifying server access"
        className="bg-canvas text-ink h-screen flex flex-col items-center justify-center gap-4 p-6"
      >
        <BrandLogo className="h-16 w-auto opacity-95" />
        <p className="text-sm text-ink-muted">Loading server access...</p>
      </div>
    );
  }

  if (!activeGuild) {
    return <Navigate to={user ? '/servers' : '/'} replace />;
  }

  return (
    <GuildMetadataProvider
      key={guildId}
      enabled={Boolean(effectiveAuthUser)}
      guildId={guildId}
      botOnline={isSandbox ? true : Boolean(status?.logged_in)}
    >
      <DossierProvider key={guildId}>
        <GuildScopedInner
          guildId={guildId}
          status={effectiveStatus}
          user={effectiveAuthUser}
          activeGuild={activeGuild}
          hasRealSession={Boolean(user)}
          onLogout={onLogout}
          onSignedOutEverywhere={onSignedOutEverywhere}
        />
      </DossierProvider>
    </GuildMetadataProvider>
  );
}

function SandboxLauncherRoute() {
  const { enterSandbox } = useGuilds();
  useLayoutEffect(() => {
    enterSandbox();
  }, [enterSandbox]);
  return <Navigate to={`/g/${SANDBOX_GUILD_ID}/configuration`} replace />;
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
      <div className="bg-canvas text-ink h-screen flex flex-col items-center justify-center gap-4 p-6">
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
      <Route path="/sandbox" element={<SandboxLauncherRoute />} />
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
  const location = useLocation();
  const [status, setStatus] = useState(null);
  const [user, setUser] = useState(null);
  const userRef = useRef(null);
  const [reauthPrompt, setReauthPrompt] = useState(null);
  const [sessionExpired, setSessionExpired] = useState(false);
  const [staffAccessDenied, setStaffAccessDenied] = useState(false);
  const [localAuthBlockedMessage, setLocalAuthBlockedMessage] = useState(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);

  userRef.current = user;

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
      if (code === 'local_bypass_rejected') {
        setUser(null);
        setActiveGuildId(null);
        setReauthPrompt(null);
        setLocalAuthBlockedMessage(
          detail || 'Local development bypass cannot be used through proxies or non-loopback hosts.'
        );
        setSessionExpired(false);
        setStaffAccessDenied(false);
        return;
      }

      if (userRef.current) {
        // Keep the active workspace mounted so unsaved edits are preserved while re-authenticating.
        setReauthPrompt((prev) =>
          prev || {
            detail:
              detail ||
              'Your staff session expired. Sign in again in a new tab to resume without losing unsaved edits.',
            code: code || null,
          }
        );
        return;
      }

      setUser(null);
      setActiveGuildId(null);
      setSessionExpired(true);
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

      if ((statusData.missing_config || []).length === 0 && !statusData.rehearsal_sandbox) {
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
      setReauthPrompt(null);
      setSessionExpired(false);
      setStaffAccessDenied(false);
    } catch (e) {
      toast.error(`Couldn't sign you out right now: ${e.message}`);
    }
  };

  const handleSignedOutEverywhere = () => {
    setUser(null);
    setActiveGuildId(null);
    setReauthPrompt(null);
    setSessionExpired(false);
    setStaffAccessDenied(false);
    toast.success('Signed out of all active browsers.');
  };

  const handleReauthRecovered = useCallback(
    (freshUser) => {
      setUser(freshUser);
      setReauthPrompt(null);
      setSessionExpired(false);
      toast.success('Session restored. You can continue your work.');
    },
    [toast]
  );

  const handleLeaveToSignIn = useCallback(() => {
    setReauthPrompt(null);
    setUser(null);
    setActiveGuildId(null);
    setSessionExpired(true);
    setStaffAccessDenied(false);
  }, []);

  const staffLoginHref = buildStaffLoginHref(location.pathname, location.search);
  const isSandboxRoute = isSandboxPathname(location.pathname);

  if (loading) {
    return (
      <div className="bg-canvas text-ink h-screen flex flex-col items-center justify-center gap-4 p-6">
        <BrandLogo className="h-18 w-auto opacity-95" />
        <p className="text-sm text-ink-muted">Loading Staff Console...</p>
      </div>
    );
  }

  if (error && !isSandboxRoute) {
    return (
      <div className="bg-canvas text-ink h-screen flex flex-col items-center justify-center p-6 relative">
        <div className="fixed top-4 right-4 z-30">
          <ComfortControls />
        </div>
        <motion.div
          initial={{ opacity: 0, y: 12, scale: 0.985 }}
          animate={{ opacity: 1, y: 0, scale: 1 }}
          transition={{ duration: 0.36, ease: [0.16, 1, 0.3, 1] }}
          className="wlm-ledger rounded-xl p-7 max-w-lg w-full space-y-4"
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

  if (status && (status.missing_config || []).length > 0 && !isSandboxRoute) {
    return <ConfigError missingKeys={status.missing_config} onRetry={loadBootstrap} />;
  }

  if (status && !status.auth_required && !user && !isSandboxRoute) {
    return (
      <div className="min-h-screen bg-canvas text-ink flex items-center justify-center p-4 relative">
        <div className="fixed top-4 right-4 z-30">
          <ComfortControls />
        </div>
        <motion.div
          initial={{ opacity: 0, y: 12, scale: 0.985 }}
          animate={{ opacity: 1, y: 0, scale: 1 }}
          transition={{ duration: 0.36, ease: [0.16, 1, 0.3, 1] }}
          className="wlm-ledger rounded-xl p-7 sm:p-8 max-w-lg w-full space-y-4"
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

  if (status && status.auth_required && !user && !isSandboxRoute) {
    const portalLinks = [
      { num: '01', to: '/portal', label: 'Member Hub', desc: '14-day XP chart, Tomato Bag & activity' },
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
                  {status?.organization_name || 'Community Staff Console'}
                </span>
                <span className="font-mono text-[11px] text-ink-muted block">
                  Discord Operations &amp; Member Hub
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

        {/* Main Asymmetric Entry */}
        <main className="flex-1 flex items-center justify-center px-4 sm:px-6 py-8 sm:py-12">
          <div className="w-full max-w-[1160px] border border-line rounded-2xl overflow-hidden grid grid-cols-1 lg:grid-cols-12">
            {/* Left 7 Cols: Deep Lagoon Staff & Community Entry */}
            <section className="lg:col-span-7 wlm-band-lagoon relative overflow-hidden p-7 sm:p-10 flex flex-col justify-between gap-8">
              <MolecularField density={18} />
              <div className="relative z-10 space-y-5">
                <p className="font-mono text-xs font-semibold uppercase tracking-[0.12em] text-band-lagoon-muted">
                  Staff Console
                </p>
                <h1 className="font-atlas text-3xl sm:text-4xl font-extrabold tracking-tight text-band-lagoon-ink leading-[1.12]">
                  Manage your Discord community without the clutter.
                </h1>
                <p className="text-base text-band-lagoon-muted leading-relaxed max-w-[54ch]">
                  Sign in with Discord to triage member flags, welcome newcomers, inspect Channel
                  Health, and manage connected sister servers.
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
                      href={staffLoginHref}
                      className="group wlm-pressable inline-flex items-center justify-center gap-2 rounded-xl bg-band-lagoon-ink text-band-lagoon font-semibold py-3.5 px-6 text-sm hover:opacity-95 transition-opacity"
                    >
                      <span>Sign in with Discord</span>
                      <ArrowRightIcon
                        className="h-4 w-4 transition-transform duration-150 group-hover:translate-x-0.5"
                        aria-hidden="true"
                      />
                    </a>
                    <Link
                      to="/sandbox"
                      className="wlm-pressable inline-flex items-center justify-center gap-2 rounded-xl border border-band-lagoon-line bg-band-lagoon-surface hover:opacity-95 text-band-lagoon-ink font-semibold py-3.5 px-5 text-sm"
                    >
                      <BeakerIcon className="h-4 w-4" aria-hidden="true" />
                      <span>Try 2,500-Member Sandbox</span>
                    </Link>
                    <Link
                      to="/portal"
                      className="wlm-pressable inline-flex items-center justify-center gap-2 rounded-xl border border-band-lagoon-line bg-band-lagoon-surface hover:opacity-95 text-band-lagoon-ink font-semibold py-3.5 px-5 text-sm"
                    >
                      <span>Open Member Hub</span>
                    </Link>
                  </div>
                ) : (
                  <div className="rounded-xl border border-band-lagoon-line bg-band-lagoon-surface p-4 text-sm text-band-lagoon-ink space-y-3">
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
                    <div className="pt-1">
                      <Link
                        to="/sandbox"
                        className="wlm-pressable inline-flex items-center justify-center gap-2 rounded-xl bg-band-lagoon-ink text-band-lagoon font-semibold py-2.5 px-4 text-xs hover:opacity-95 transition-opacity"
                      >
                        <BeakerIcon className="h-4 w-4" aria-hidden="true" />
                        <span>Try 2,500-Member Sandbox</span>
                      </Link>
                    </div>
                  </div>
                )}
              </div>

              <div className="relative z-10 pt-5 border-t border-band-lagoon-line/70 flex flex-wrap items-center gap-x-5 gap-y-2 font-mono text-xs text-band-lagoon-muted">
                <span>Calm Motion</span>
                <span aria-hidden="true">·</span>
                <span>Light &amp; Dark Themes</span>
                <span aria-hidden="true">·</span>
                <span>High-Legibility Text</span>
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
      <SessionReauthModal
        open={Boolean(reauthPrompt)}
        detail={reauthPrompt?.detail}
        loginHref={staffLoginHref}
        onRecovered={handleReauthRecovered}
        onSignOutToLogin={handleLeaveToSignIn}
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
