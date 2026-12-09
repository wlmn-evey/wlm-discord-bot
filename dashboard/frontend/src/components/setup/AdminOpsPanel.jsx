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
import StepUpConfirmModal, { STEP_UP_HEADER_NAME } from '../StepUpConfirmModal';

function ResolvedRolePill({ roleId }) {
  const { getRole } = useGuildMetadata();
  const role = getRole(roleId);
  if (!roleId) return <span className="text-xs text-ink-muted">Not configured</span>;
  return (
    <span className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs bg-inset border border-line text-ink">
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
  if (!channelId) return <span className="text-xs text-ink-muted">Not configured</span>;
  return (
    <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-xs font-mono bg-accent-soft border border-accent-border text-accent-ink">
      #{ch ? ch.name : 'Configured channel'}
    </span>
  );
}

function formatSessionRoles(s) {
  if (s.is_admin) return 'Admin';
  const roles = [];
  if (s.is_moderator) roles.push('Moderator');
  if (s.is_welcome_wagon) roles.push('Welcome Team');
  return roles.length > 0 ? roles.join(' & ') : 'Staff';
}

function AdminOpsPanel({ config, form = null, currentUserId, isBotOwner = false }) {
  const toast = useToast();
  const [sessions, setSessions] = useState([]);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionsError, setSessionsError] = useState(null);
  const [syncing, setSyncing] = useState(false);
  const [backingUp, setBackingUp] = useState(false);
  const [revokeTarget, setRevokeTarget] = useState(null);
  const [revoking, setRevoking] = useState(false);
  const sessionsGuard = useAbortableRequest();

  const summary = form || config || {};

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
        filenameFallback: 'server-bot-backup.json',
      });
      toast.success(`Downloaded clean database backup (${filename}).`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBackingUp(false);
    }
  };

  const handleRevokeUserSessions = async (stepUpToken) => {
    if (!revokeTarget) return;
    try {
      setRevoking(true);
      const res = await apiFetch(
        `/api/admin/sessions/user/${encodeURIComponent(revokeTarget.user_id)}`,
        {
          method: 'DELETE',
          headers: stepUpToken ? { [STEP_UP_HEADER_NAME]: stepUpToken } : {},
        }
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
      throw err;
    } finally {
      setRevoking(false);
    }
  };

  return (
    <div className="space-y-5">
      {config?.session_secret_ephemeral && (
        <div
          role="alert"
          className="rounded-xl bg-ochre-bg border border-ochre-border p-4 flex items-start gap-3"
        >
          <ExclamationTriangleIcon className="h-5 w-5 text-ochre-ink shrink-0 mt-0.5" aria-hidden="true" />
          <div className="text-xs text-ochre-ink space-y-1">
            <p className="font-semibold">Temporary Session Secret Active</p>
            <p className="leading-relaxed">
              <code className="font-mono font-semibold">SESSION_SECRET</code> is not set in your server
              environment yet, so staff will be asked to sign in again whenever the bot restarts. Add a
              permanent random secret to <code className="font-mono font-semibold">.env</code> for
              seamless restarts.
            </p>
          </div>
        </div>
      )}

      <div className="rounded-xl border border-line overflow-hidden bg-card divide-y divide-line">
        <div className="px-4 py-3 bg-inset/35">
          <h4 className="font-display text-sm font-bold text-ink">
            Mapped Discord Channels &amp; Roles Summary
          </h4>
          <p className="text-xs text-ink-secondary mt-0.5">
            Live summary of this server&apos;s onboarding, welcome team, moderation, and restricted
            role mappings. Edit any of these in Steps 1 to 3 above.
          </p>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-px bg-line text-xs">
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Waiting Room Channel
            </span>
            <ResolvedChannelPill channelId={summary.approval_waiting_room_channel_id} />
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Waiting Room / Unapproved Role
            </span>
            <ResolvedRolePill roleId={summary.approval_unapproved_role_id} />
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Approved Member Role
            </span>
            <ResolvedRolePill roleId={summary.approval_member_role_id} />
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Newcomer Role
            </span>
            <ResolvedRolePill roleId={summary.welcome_new_in_town_role_id} />
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Welcome Team Role
            </span>
            <ResolvedRolePill roleId={summary.welcome_wagon_role_id} />
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Moderation Log Channel
            </span>
            <ResolvedChannelPill channelId={summary.mod_log_channel_id} />
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Moderator Roles
            </span>
            <div className="flex flex-wrap gap-1.5">
              {(summary.flag_moderator_role_ids || []).length > 0 ? (
                summary.flag_moderator_role_ids.map((rid) => (
                  <ResolvedRolePill key={rid} roleId={rid} />
                ))
              ) : (
                <span className="text-ink-muted">Server Administrators only</span>
              )}
            </div>
          </div>
          <div className="bg-card px-4 py-3 space-y-1.5">
            <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
              Restricted / Mute Roles
            </span>
            <div className="flex flex-wrap gap-1.5">
              {(summary.restricted_role_ids || []).length > 0 ? (
                summary.restricted_role_ids.map((rid) => (
                  <ResolvedRolePill key={rid} roleId={rid} />
                ))
              ) : (
                <span className="text-ink-muted">None configured</span>
              )}
            </div>
          </div>
        </div>

        {(summary.flag_notify_user_ids || []).length > 0 && (
          <div className="px-4 py-2.5 bg-inset/25 text-xs text-ink-secondary">
            Flag DM alerts also notify{' '}
            <span className="font-mono font-semibold text-ink tabular-nums">
              {summary.flag_notify_user_ids.length}
            </span>{' '}
            configured staff {summary.flag_notify_user_ids.length === 1 ? 'account' : 'accounts'}.
          </div>
        )}
      </div>

      <div className="rounded-xl border border-line overflow-hidden bg-card divide-y divide-line">
        <div className="px-4 py-3 bg-inset/35">
          <h4 className="font-display text-sm font-bold text-ink">Bot Maintenance &amp; Backups</h4>
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 divide-y sm:divide-y-0 sm:divide-x divide-line bg-card">
          <div className="p-4 flex flex-col justify-between gap-3">
            <div>
              <p className="text-sm font-semibold text-ink">Refresh Slash Commands</p>
              <p className="text-xs text-ink-secondary mt-1 leading-relaxed">
                Re-registers all Discord slash commands in your server if a new command isn&apos;t showing up yet.
              </p>
            </div>
            <button
              type="button"
              disabled={syncing}
              onClick={handleSyncCommands}
              className="wlm-pressable inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
            >
              <ArrowPathIcon className={`h-4 w-4 ${syncing ? 'animate-spin' : ''}`} aria-hidden="true" />
              {syncing ? 'Syncing Commands...' : 'Sync Slash Commands'}
            </button>
          </div>

          {isBotOwner ? (
            <div className="p-4 flex flex-col justify-between gap-3">
              <div>
                <p className="text-sm font-semibold text-ink">Download Platform Database Backup</p>
                <p className="text-xs text-ink-secondary mt-1 leading-relaxed">
                  Bot Owner only. Downloads a session-scrubbed backup across all connected servers.
                </p>
              </div>
              <button
                type="button"
                disabled={backingUp}
                onClick={handleDownloadBackup}
                className="wlm-pressable inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
                {backingUp ? 'Preparing Backup...' : 'Download Backup (.json)'}
              </button>
            </div>
          ) : (
            <div className="p-4 bg-inset/20 flex flex-col justify-between gap-2">
              <div>
                <p className="text-sm font-semibold text-ink">Platform Backups</p>
                <p className="text-xs text-ink-secondary mt-1 leading-relaxed">
                  Full database exports are restricted to the Bot Owner to keep every server&apos;s
                  data isolated. Use Privacy &amp; Data Requests or Member CSV exports for this
                  server&apos;s records.
                </p>
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="rounded-xl border border-line overflow-hidden bg-card divide-y divide-line">
        <div className="px-4 py-3 bg-inset/35 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <UsersIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
            <h4 className="font-display text-sm font-bold text-ink">
              Active Staff Dashboard Sessions{' '}
              <span className="font-mono font-semibold text-ink-muted tabular-nums">
                ({sessions.length})
              </span>
            </h4>
          </div>
          <button
            type="button"
            onClick={loadAdminSessions}
            className="text-xs font-semibold text-accent-ink hover:underline"
          >
            Refresh
          </button>
        </div>

        {loadingSessions ? (
          <p className="px-4 py-4 text-xs text-ink-muted">Checking signed-in staff...</p>
        ) : sessionsError ? (
          <div className="bg-clay-bg px-4 py-3 text-xs text-clay-ink flex items-center justify-between gap-2">
            <span>Couldn&apos;t load active sessions: {sessionsError}</span>
            <button
              type="button"
              onClick={loadAdminSessions}
              className="wlm-pressable px-2.5 py-1 rounded-lg bg-clay-fill hover:opacity-90 text-on-accent font-semibold shrink-0"
            >
              Retry
            </button>
          </div>
        ) : sessions.length === 0 ? (
          <p className="px-4 py-4 text-xs text-ink-muted">No active signed-in staff sessions right now.</p>
        ) : (
          <div className="divide-y divide-line">
            {sessions.map((s) => {
              const isOwnAccount = Boolean(currentUserId && s.user_id === String(currentUserId));
              return (
                <div
                  key={s.session_id}
                  className="flex flex-wrap items-center justify-between gap-2 px-4 py-3 text-xs hover:bg-hover/60 transition-colors"
                >
                  <div className="min-w-0">
                    <p className="font-semibold text-ink">
                      {s.display_name}{' '}
                      <span className="text-ink-muted font-normal">(@{s.username})</span>
                      {s.is_current && (
                        <span className="ml-2 px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
                          This browser
                        </span>
                      )}
                    </p>
                    <p className="text-ink-muted mt-0.5">
                      Last seen <TimeDisplay value={s.last_seen_at || s.created_at} /> ·{' '}
                      {formatSessionRoles(s)}
                    </p>
                  </div>
                  {isOwnAccount ? (
                    <span className="text-[11px] text-ink-muted">
                      {s.is_current ? 'Current session' : 'Manage via Header > Sessions'}
                    </span>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setRevokeTarget(s)}
                      className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-clay-bg hover:bg-clay-fill text-clay-ink hover:text-on-accent border border-clay-border font-semibold transition-colors"
                    >
                      <ShieldExclamationIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Force Sign Out
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>

      <StepUpConfirmModal
        open={Boolean(revokeTarget)}
        actionType="session_revoke"
        targetId={revokeTarget ? String(revokeTarget.user_id) : ''}
        variant="danger"
        title={`Force sign out ${revokeTarget?.display_name || 'this staff member'}?`}
        description="This immediately ends every active dashboard session for this staff member in this server and records the action in the security audit and moderation logs."
        consequences={[
          'All signed-in browser sessions for this account in this server stop working immediately.',
          'The staff member will have to sign in with Discord again to regain dashboard access.',
        ]}
        confirmLabel="Force Sign Out"
        busy={revoking}
        onConfirm={handleRevokeUserSessions}
        onCancel={() => setRevokeTarget(null)}
      />
    </div>
  );
}

export default AdminOpsPanel;
