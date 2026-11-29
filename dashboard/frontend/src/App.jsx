import React, { useState, useEffect, useCallback } from 'react';
import { Routes, Route, Navigate } from 'react-router-dom';
import Sidebar from './components/Sidebar';
import Header from './components/Header';
import Dashboard from './pages/Dashboard';
import WelcomeWagon from './pages/WelcomeWagon';
import Moderation from './pages/Moderation';
import SamReports from './pages/SamReports';
import Community from './pages/Community';
import Configuration from './pages/Configuration';
import ConfigError from './components/ConfigError';
import { apiFetch, apiUrl, setUnauthorizedHandler } from './api';

function App() {
  const [status, setStatus] = useState(null);
  const [user, setUser] = useState(null);
  const [sessionExpired, setSessionExpired] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [mobileMenuOpen, setMobileMenuOpen] = useState(false);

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
    setUnauthorizedHandler(() => {
      setUser(null);
      setSessionExpired(true);
    });
    return () => setUnauthorizedHandler(null);
  }, []);

  const loadBootstrap = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      const statusData = await apiFetch('/api/status', { suppressUnauthorized: true });
      setStatus(statusData);

      if ((statusData.missing_config || []).length === 0) {
        try {
          const me = await apiFetch('/api/auth/me', { suppressUnauthorized: true });
          setUser(me);
          setSessionExpired(false);
        } catch (authErr) {
          if (authErr.status === 401 || authErr.status === 403) {
            setUser(null);
            if (authErr.status === 403 || authErr.message?.toLowerCase().includes('revoked')) {
              setSessionExpired(true);
            }
          } else {
            throw authErr;
          }
        }
      }
    } catch (e) {
      console.error('Failed to bootstrap dashboard:', e);
      setError(e.message);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadBootstrap();
  }, [loadBootstrap]);

  const handleLogout = async () => {
    try {
      await apiFetch('/api/auth/logout', { method: 'POST', suppressUnauthorized: true });
      setUser(null);
      setSessionExpired(false);
    } catch (e) {
      setError(`Sign-out failed: ${e.message}`);
    }
  };

  if (loading) {
    return (
      <div className="bg-gray-900 text-white h-screen flex items-center justify-center">
        Loading WLM Dashboard...
      </div>
    );
  }

  if (error) {
    return (
      <div className="bg-gray-900 text-white h-screen flex flex-col items-center justify-center p-6">
        <div className="bg-gray-800 border border-red-500 rounded-lg p-6 max-w-lg w-full">
          <h1 className="text-xl font-bold text-red-400 mb-2">Backend Unreachable</h1>
          <p className="text-gray-300 mb-4">Could not reach the bot API: {error}</p>
          <button
            onClick={loadBootstrap}
            className="bg-indigo-600 hover:bg-indigo-500 text-white font-semibold px-4 py-2 rounded"
          >
            Retry
          </button>
        </div>
      </div>
    );
  }

  if (status && (status.missing_config || []).length > 0) {
    return <ConfigError missingKeys={status.missing_config} />;
  }

  if (status && status.auth_required && !user) {
    return (
      <div className="min-h-screen bg-gray-900 text-white flex items-center justify-center p-4">
        <div className="bg-gray-800 border border-gray-700 rounded-xl shadow-xl p-8 max-w-md w-full text-center">
          <h1 className="text-2xl font-bold mb-2">WLM Staff Dashboard</h1>
          <p className="text-gray-400 mb-6">
            Sign in with your Discord staff account to manage Welcome Wagon, Moderation, SAM Reports, and bot settings.
          </p>

          {sessionExpired && (
            <div className="mb-4 p-3 rounded bg-yellow-900/50 border border-yellow-600 text-yellow-200 text-sm">
              Your session expired. Please sign in again.
            </div>
          )}
          {authErrorParam === 'unauthorized' && (
            <div className="mb-4 p-3 rounded bg-red-900/50 border border-red-500 text-red-200 text-sm">
              Your Discord account does not have a configured staff role in this server.
            </div>
          )}
          {authErrorParam === 'cancelled' && (
            <div className="mb-4 p-3 rounded bg-yellow-900/50 border border-yellow-600 text-yellow-200 text-sm">
              Discord sign-in was cancelled.
            </div>
          )}
          {authErrorParam === 'oauth_failed' && (
            <div className="mb-4 p-3 rounded bg-red-900/50 border border-red-500 text-red-200 text-sm">
              Discord authentication failed or expired. Please try signing in again.
            </div>
          )}
          {authErrorParam === 'discord_unavailable' && (
            <div className="mb-4 p-3 rounded bg-yellow-900/50 border border-yellow-600 text-yellow-200 text-sm">
              Discord&apos;s API was temporarily unavailable while verifying your roles. Please try again.
            </div>
          )}

          {status.oauth_configured ? (
            <a
              href={apiUrl('/api/auth/login')}
              className="inline-block w-full bg-indigo-600 hover:bg-indigo-500 text-white font-semibold py-3 px-4 rounded-lg transition"
            >
              Sign in with Discord
            </a>
          ) : (
            <div className="text-left bg-gray-900 border border-yellow-600/60 rounded-lg p-4 text-sm text-gray-300 space-y-2">
              <p className="font-semibold text-yellow-300">Discord OAuth2 not configured yet</p>
              <p>
                Set <code className="text-yellow-200">DISCORD_CLIENT_ID</code>,{' '}
                <code className="text-yellow-200">DISCORD_CLIENT_SECRET</code>, and{' '}
                <code className="text-yellow-200">DISCORD_REDIRECT_URI</code> in <code>.env</code>,
                or set <code className="text-yellow-200">DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL=true</code>{' '}
                for local <code>127.0.0.1</code> development.
              </p>
            </div>
          )}
        </div>
      </div>
    );
  }

  const caps = user?.capabilities;
  const canManageWelcomeWagon = !caps || caps.is_admin || caps.is_welcome_wagon;
  const canModerate = !caps || caps.is_admin || caps.is_moderator;
  const isAdmin = !caps || caps.is_admin;

  return (
    <div className="flex h-screen bg-gray-900 text-white overflow-hidden">
      <Sidebar user={user} mobileOpen={mobileMenuOpen} onClose={() => setMobileMenuOpen(false)} />
      <div className="flex flex-col flex-1 min-w-0">
        <Header
          status={status}
          user={user}
          onLogout={handleLogout}
          onOpenMenu={() => setMobileMenuOpen(true)}
        />
        {status && !status.logged_in && (
          <div className="bg-yellow-900/60 border-b border-yellow-700 px-6 py-2 text-sm text-yellow-200">
            Bot is currently disconnected from Discord.
          </div>
        )}
        <div className="flex-1 overflow-y-auto">
          <Routes>
            <Route path="/" element={<Dashboard user={user} />} />
            <Route
              path="/welcome-wagon"
              element={canManageWelcomeWagon ? <WelcomeWagon /> : <Navigate to="/" replace />}
            />
            <Route
              path="/moderation"
              element={canModerate ? <Moderation /> : <Navigate to="/" replace />}
            />
            <Route path="/sam-reports" element={<SamReports user={user} />} />
            <Route path="/community" element={<Community />} />
            <Route
              path="/configuration"
              element={isAdmin ? <Configuration /> : <Navigate to="/" replace />}
            />
            <Route path="*" element={<Navigate to="/" replace />} />
          </Routes>
        </div>
      </div>
    </div>
  );
}

export default App;
