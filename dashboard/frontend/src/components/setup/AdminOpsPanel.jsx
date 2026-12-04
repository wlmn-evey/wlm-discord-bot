import React, { useCallback, useEffect, useState } from 'react';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  ExclamationTriangleIcon,
  ShieldExclamationIcon,
  UsersIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { roleColorHex } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';
import ConfirmDialog from '../ConfirmDialog';

function ResolvedRolePill({ roleId }) {
  const { getRole } = useGuildMetadata();
  const role = getRole(roleId);
  if (!roleId) return <span className="text-xs text-gray-400">Not configured</span>;
  return (
    <span className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200">
      <span
        className="h-2 w-2 rounded-full shrink-0"
        style={{ backgroundColor: roleColorHex(role?.color) }}
      />
      @{role ? role.name : 'Configured role'}
    </span>
  );
}

function ResolvedChannelPill({ channelId }) {
  const { getChannel } = useGuildMetadata();
  const ch = getChannel(channelId);
  if (!channelId) return <span className="text-xs text-gray-400">Not configured</span>;
  return (
    <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-xs bg-gray-900 border border-gray-700 text-indigo-200">
      #{ch ? ch.name : 'Configured channel'}
    </span>
  );
}

function formatSessionRoles(s) {
  if (s.is_admin) return 'Admin';
  const roles = [];
  if (s.is_moderator) roles.push('Moderator');
  if (s.is_welcome_wagon) roles.push('Welcome Wagon');
  return roles.length > 0 ? roles.join(' & ') : 'Staff';
}

function AdminOpsPanel({ config, currentUserId, isBotOwner = false }) {
  const toast = useToast();
  const [sessions, setSessions] = useState([]);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionsError, setSessionsError] = useState(null);
  const [syncing, setSyncing] = useState(false);
  const [backingUp, setBackingUp] = useState(false);
  const [revokeTarget, setRevokeTarget] = useState(null);
  const [revoking, setRevoking] = useState(false);
  const sessionsGuard = useAbortableRequest();

  const loadAdminSessions = useCallback(async () => {
    const { signal, isCurrent } = sessionsGuard.begin();
    try {
      setLoadingSessions(true);
      setSessionsError(null);
      const data = await apiFetch('/api/admin/sessions', { signal });
      if (!isCurrent()) return;
      setSessions(data.sessions || []);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setSessionsError(err.message || 'Could not load active staff sessions.');
    } finally {
      if (isCurrent()) setLoadingSessions(false);
    }
  }, [sessionsGuard]);

  useEffect(() => {
    loadAdminSessions();
  }, [loadAdminSessions]);

  const handleSyncCommands = async () => {
    try {
      setSyncing(true);
      const res = await apiFetch('/api/actions/sync-commands', { method: 'POST' });
      toast.success(res.message || 'Slash commands synced to Discord.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSyncing(false);
    }
  };

  const handleDownloadBackup = async () => {
    try {
      setBackingUp(true);
      const filename = await apiDownload('/api/owner/backup', {
        method: 'POST',
        filenameFallback: 'wlm-bot-backup.json',
      });
      toast.success(`Downloaded clean database backup (${filename}).`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBackingUp(false);
    }
  };

  const handleRevokeUserSessions = async () => {
    if (!revokeTarget) return;
    try {
      setRevoking(true);
      const res = await apiFetch(
        `/api/admin/sessions/user/${encodeURIComponent(revokeTarget.user_id)}`,
        { method: 'DELETE' }
      );
      toast.success(
        `Signed out ${revokeTarget.display_name} (${res.revoked_count} active ${
          res.revoked_count === 1 ? 'session' : 'sessions'
        }).`
      );
      setRevokeTarget(null);
      await loadAdminSessions();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRevoking(false);
    }
  };

  return (
    <div className="space-y-6">
      {config?.session_secret_ephemeral && (
        <div className="rounded-xl bg-amber-950/60 border border-amber-600/80 p-4 flex items-start gap-3">
          <ExclamationTriangleIcon className="h-5 w-5 text-amber-400 shrink-0 mt-0.5" />
          <div className="text-xs text-amber-100 space-y-1">
            <p className="font-semibold text-amber-200">Temporary Session Secret Active</p>
            <p className="leading-relaxed">
              <code>SESSION_SECRET</code> is not set in your server environment yet, so staff will be
              asked to sign in again whenever the bot restarts. Add a permanent random secret to{' '}
              <code>.env</code> for seamless restarts.
            </p>
          </div>
        </div>
      )}

      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3">
        <h4 className="text-sm font-semibold text-white">Connected Discord Roles &amp; Waiting Room</h4>
        <p className="text-xs text-gray-400">
          Live summary of this server&apos;s saved onboarding, Welcome Wagon, and moderator mappings.
          Edit any of these in Steps 1–3 above.
        </p>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-1 text-xs">
          <div className="space-y-1">
            <span className="text-gray-400 block">Waiting Room Channel</span>
            <ResolvedChannelPill channelId={config?.approval_waiting_room_channel_id} />
          </div>
          <div className="space-y-1">
            <span className="text-gray-400 block">Unapproved Role</span>
            <ResolvedRolePill roleId={config?.approval_unapproved_role_id} />
          </div>
          <div className="space-y-1">
            <span className="text-gray-400 block">Approved Member Role</span>
            <ResolvedRolePill roleId={config?.approval_member_role_id} />
          </div>
          <div className="space-y-1">
            <span className="text-gray-400 block">New In Town Role</span>
            <ResolvedRolePill roleId={config?.welcome_new_in_town_role_id} />
          </div>
          <div className="space-y-1">
            <span className="text-gray-400 block">Welcome Wagon Role</span>
            <ResolvedRolePill roleId={config?.welcome_wagon_role_id} />
          </div>
          <div className="space-y-1">
            <span className="text-gray-400 block">Moderator Roles</span>
            <div className="flex flex-wrap gap-1.5">
              {(config?.flag_moderator_role_ids || []).length > 0 ? (
                config.flag_moderator_role_ids.map((rid) => (
                  <ResolvedRolePill key={rid} roleId={rid} />
                ))
              ) : (
                <span className="text-gray-500">Server Moderators / Admins only</span>
              )}
            </div>
          </div>
        </div>
        {(config?.flag_notify_user_ids || []).length > 0 && (
          <p className="text-xs text-gray-400 pt-1">
            Flag DM alerts also notify {config.flag_notify_user_ids.length} configured staff{' '}
            {config.flag_notify_user_ids.length === 1 ? 'account' : 'accounts'}.
          </p>
        )}
      </div>

      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3">
        <h4 className="text-sm font-semibold text-white">Bot Maintenance &amp; Backups</h4>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div className="rounded-lg bg-gray-800 border border-gray-700 p-3.5 flex flex-col justify-between gap-3">
            <div>
              <p className="text-sm font-medium text-white">Refresh Slash Commands</p>
              <p className="text-xs text-gray-400 mt-1">
                Re-registers all Discord slash commands in your server if a new command isn&apos;t showing up yet.
              </p>
            </div>
            <button
              type="button"
              disabled={syncing}
              onClick={handleSyncCommands}
              className="inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
            >
              <ArrowPathIcon className={`h-4 w-4 ${syncing ? 'animate-spin' : ''}`} />
              {syncing ? 'Syncing Commands...' : 'Sync Slash Commands'}
            </button>
          </div>

          {isBotOwner ? (
            <div className="rounded-lg bg-gray-800 border border-gray-700 p-3.5 flex flex-col justify-between gap-3">
              <div>
                <p className="text-sm font-medium text-white">Download Platform Database Backup</p>
                <p className="text-xs text-gray-400 mt-1">
                  Bot Owner only. Downloads a session-scrubbed backup across all connected servers.
                </p>
              </div>
              <button
                type="button"
                disabled={backingUp}
                onClick={handleDownloadBackup}
                className="inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
              >
                <ArrowDownTrayIcon className="h-4 w-4" />
                {backingUp ? 'Preparing Backup...' : 'Download Backup (.json)'}
              </button>
            </div>
          ) : (
            <div className="rounded-lg bg-gray-800/70 border border-gray-700/80 p-3.5 flex flex-col justify-between gap-2">
              <div>
                <p className="text-sm font-medium text-white">Platform Backups</p>
                <p className="text-xs text-gray-400 mt-1">
                  Full database exports are restricted to the Bot Owner to keep every server&apos;s
                  data isolated. Use Privacy &amp; Data Requests or Member CSV exports for this
                  server&apos;s records.
                </p>
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <UsersIcon className="h-4 w-4 text-indigo-300" />
            <h4 className="text-sm font-semibold text-white">
              Active Staff Dashboard Sessions ({sessions.length})
            </h4>
          </div>
          <button
            type="button"
            onClick={loadAdminSessions}
            className="text-xs text-indigo-300 hover:text-indigo-200"
          >
            Refresh
          </button>
        </div>
        {loadingSessions ? (
          <p className="text-xs text-gray-400">Checking signed-in staff...</p>
        ) : sessionsError ? (
          <div className="rounded-lg bg-red-950/40 border border-red-700/60 px-3 py-2 text-xs text-red-200 flex items-center justify-between gap-2">
            <span>Couldn&apos;t load active sessions: {sessionsError}</span>
            <button
              type="button"
              onClick={loadAdminSessions}
              className="px-2 py-1 rounded bg-clay-fill hover:opacity-90 text-on-accent font-semibold shrink-0"
            >
              Retry
            </button>
          </div>
        ) : sessions.length === 0 ? (
          <p className="text-xs text-gray-400">No active signed-in staff sessions right now.</p>
        ) : (
          <div className="space-y-2">
            {sessions.map((s) => {
              const isOwnAccount = Boolean(currentUserId && s.user_id === String(currentUserId));
              return (
                <div
                  key={s.session_id}
                  className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-gray-800 border border-gray-700 px-3 py-2.5 text-xs"
                >
                  <div className="min-w-0">
                    <p className="font-medium text-white">
                      {s.display_name}{' '}
                      <span className="text-gray-400 font-normal">(@{s.username})</span>
                      {s.is_current && (
                        <span className="ml-2 px-1.5 py-0.5 rounded bg-emerald-900/70 text-emerald-300 text-[10px]">
                          This browser
                        </span>
                      )}
                    </p>
                    <p className="text-gray-400 mt-0.5">
                      Last seen <TimeDisplay value={s.last_seen_at || s.created_at} /> ·{' '}
                      {formatSessionRoles(s)}
                    </p>
                  </div>
                  {isOwnAccount ? (
                    <span className="text-[11px] text-gray-400">
                      {s.is_current ? 'Current session' : 'Manage via Header → Sessions'}
                    </span>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setRevokeTarget(s)}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-red-900/50 hover:bg-clay-fill text-red-200 hover:text-on-accent border border-red-700/60 transition"
                    >
                      <ShieldExclamationIcon className="h-3.5 w-3.5" />
                      Force Sign Out
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      <ConfirmDialog
        open={Boolean(revokeTarget)}
        variant="danger"
        title={`Force sign out ${revokeTarget?.display_name}?`}
        description="This immediately revokes all active dashboard sessions for this staff member and records the action in the moderation log."
        confirmLabel="Force Sign Out"
        busy={revoking}
        onConfirm={handleRevokeUserSessions}
        onCancel={() => setRevokeTarget(null)}
      />
    </div>
  );
}

export default AdminOpsPanel;
