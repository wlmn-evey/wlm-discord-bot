import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowsRightLeftIcon,
  BarsArrowUpIcon,
  ExclamationTriangleIcon,
  ShieldExclamationIcon,
  TableCellsIcon,
  UserCircleIcon,
} from '@heroicons/react/24/outline';
import PageGuideLayout from '../components/PageGuideLayout';
import ConfirmDialog from '../components/ConfirmDialog';
import ChannelAccessMatrix from '../components/roles/ChannelAccessMatrix';
import ChannelOverwriteModal from '../components/roles/ChannelOverwriteModal';
import PermissionConflictChecker from '../components/roles/PermissionConflictChecker';
import RolePriorityManager from '../components/roles/RolePriorityManager';
import RulesCascadeVisualizer from '../components/roles/RulesCascadeVisualizer';
import UserPermissionsVisualizer from '../components/roles/UserPermissionsVisualizer';
import { TEXT_OVERWRITE_PERMS, VOICE_OVERWRITE_PERMS } from '../components/roles/permissionDefs';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { handleRovingKeyDown } from '../utils/a11y';

const PERM_LABEL_TO_KEY = new Map(
  [...TEXT_OVERWRITE_PERMS, ...VOICE_OVERWRITE_PERMS].map((p) => [p.label.toLowerCase(), p.key])
);

export default function RolesPermissions({ user, onDirtyChange }) {
  const toast = useToast();
  const { refreshMetadata } = useGuildMetadata();
  const { openDossier } = useDossier();
  const [searchParams, setSearchParams] = useSearchParams();
  const urlUserId = searchParams.get('user');

  const canOpenDossier = Boolean(
    user?.capabilities && (user.capabilities.is_admin || user.capabilities.is_moderator)
  );

  const [data, setData] = useState(null);
  const dataRef = useRef(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [activeTab, setActiveTab] = useState(() => (urlUserId ? 'user' : 'matrix'));
  const [rolesDirty, setRolesDirty] = useState(false);
  const [pendingTabAction, setPendingTabAction] = useState(null);
  const [focusedRoleId, setFocusedRoleId] = useState(null);
  const [selectedCell, setSelectedCell] = useState(null);
  const [debugUserId, setDebugUserId] = useState(urlUserId || null);
  const [cascadeSeed, setCascadeSeed] = useState({
    channelId: null,
    roleIds: null,
    permKey: null,
  });

  const handleDirtyChange = useCallback(
    (dirty) => {
      setRolesDirty(Boolean(dirty));
      onDirtyChange?.(Boolean(dirty));
    },
    [onDirtyChange]
  );

  const applyTabSwitch = useCallback(
    (tab) => {
      setActiveTab(tab);
      if (tab !== 'user' && searchParams.has('user')) {
        const next = new URLSearchParams(searchParams);
        next.delete('user');
        setSearchParams(next, { replace: true });
      }
    },
    [searchParams, setSearchParams]
  );

  const guardTabAction = useCallback(
    (targetTab, afterSwitch, meta = null) => {
      if (activeTab === 'priorities' && targetTab !== 'priorities' && rolesDirty) {
        setPendingTabAction({ targetTab, afterSwitch, ...meta });
        return;
      }
      afterSwitch?.();
      applyTabSwitch(targetTab);
    },
    [activeTab, rolesDirty, applyTabSwitch]
  );

  const guardTabActionRef = useRef(guardTabAction);
  useEffect(() => {
    guardTabActionRef.current = guardTabAction;
  }, [guardTabAction]);

  useEffect(() => {
    if (urlUserId) {
      guardTabActionRef.current('user', () => setDebugUserId(urlUserId), {
        clearUserParamOnCancel: true,
      });
    }
  }, [urlUserId]);

  const matrixGuard = useAbortableRequest();
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const roleTabIds = useMemo(
    () => ['matrix', 'conflicts', 'cascade', 'user', 'priorities'],
    []
  );

  const loadMatrix = useCallback(
    async ({ silent = false } = {}) => {
      const { signal, isCurrent } = matrixGuard.begin();
      const hasData = Boolean(dataRef.current);
      try {
        if (silent && hasData) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const res = await apiFetch('/api/roles/matrix', { signal });
        if (!isCurrent()) return;
        dataRef.current = res;
        setData(res);
        setError(null);
      } catch (e) {
        if (isAbortError(e) || !isCurrent()) return;
        const msg = e.message || 'Failed to load roles and permissions matrix.';
        if (silent && hasData) {
          toast.error(msg);
        } else {
          setError(msg);
        }
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [toast, matrixGuard]
  );

  useEffect(() => {
    loadMatrix();
  }, [loadMatrix]);

  const roles = useMemo(() => data?.roles || [], [data]);
  const channels = useMemo(() => data?.channels || [], [data]);
  const conflicts = useMemo(() => data?.conflicts || [], [data]);
  const roleCombos = useMemo(() => data?.role_combos || [], [data]);

  const stats = useMemo(() => {
    const contentChannels = channels.filter((c) => c.kind !== 'category');
    const categories = channels.filter((c) => c.kind === 'category');
    const staffRoles = roles.filter((r) => r.role_kind === 'staff').length;
    const cosmeticRoles = roles.filter((r) =>
      ['cosmetic', 'splatted', 'reward', 'booster'].includes(r.role_kind)
    ).length;
    const customOverwrites = channels.reduce((acc, ch) => {
      const count = Object.values(ch.access || {}).filter((a) => a.has_explicit_overwrite).length;
      return acc + count;
    }, 0);
    let conflictErrors = 0;
    let conflictWarnings = 0;
    let conflictInfo = 0;
    for (const c of conflicts) {
      if (c.severity === 'error') conflictErrors += 1;
      else if (c.severity === 'warning') conflictWarnings += 1;
      else conflictInfo += 1;
    }
    return {
      totalRoles: roles.length,
      staffRoles,
      cosmeticRoles,
      contentChannels: contentChannels.length,
      categories: categories.length,
      customOverwrites,
      conflictErrors,
      conflictWarnings,
      conflictInfo,
      actionableConflicts: conflictErrors + conflictWarnings,
    };
  }, [roles, channels, conflicts]);

  const handleSavePositions = async (positions) => {
    try {
      const res = await apiFetch('/api/roles/positions', {
        method: 'PUT',
        body: JSON.stringify({ positions }),
      });
      toast.success(
        `Saved ${res.updated_count} role ${res.updated_count === 1 ? 'priority' : 'priorities'} in Discord.`
      );
      handleDirtyChange(false);
      // Give Discord gateway a brief moment to update the bot's live role cache
      await new Promise((resolve) => window.setTimeout(resolve, 400));
      await Promise.all([loadMatrix({ silent: true }), refreshMetadata()]);
    } catch (e) {
      toast.error(e.message || 'Could not update role priorities.');
      throw e;
    }
  };

  const handleSaveOverwrite = async (channelId, roleId, allow, deny) => {
    try {
      const res = await apiFetch(`/api/roles/channels/${channelId}/overwrites/${roleId}`, {
        method: 'PUT',
        body: JSON.stringify({ allow, deny }),
      });
      toast.success(
        res.deleted
          ? 'Reset channel overwrite back to Inherit.'
          : 'Updated channel permissions in Discord.'
      );
      await new Promise((resolve) => window.setTimeout(resolve, 350));
      await loadMatrix({ silent: true });
    } catch (e) {
      toast.error(e.message || 'Could not update channel permissions.');
      throw e;
    }
  };

  const handleResetOverwrite = async (channelId, roleId) => {
    try {
      await apiFetch(`/api/roles/channels/${channelId}/overwrites/${roleId}`, {
        method: 'DELETE',
      });
      toast.success('Reset channel overwrite back to Inherit.');
      await new Promise((resolve) => window.setTimeout(resolve, 350));
      await loadMatrix({ silent: true });
    } catch (e) {
      toast.error(e.message || 'Could not reset channel overwrite.');
      throw e;
    }
  };

  const handleSwitchTab = (tab) => {
    guardTabAction(tab);
  };

  const handleInspectRoleInMatrix = (roleId) => {
    guardTabAction('matrix', () => setFocusedRoleId(roleId));
  };

  const handleToggleRoleHeader = (roleId) => {
    setFocusedRoleId((prev) => (prev === roleId ? null : roleId));
  };

  const handleInspectInCascade = ({ channelId, roleIds, permName, permKey }) => {
    const resolvedPermKey =
      permKey || (permName ? PERM_LABEL_TO_KEY.get(permName.toLowerCase()) || null : null);
    setCascadeSeed({
      channelId: channelId || null,
      roleIds: roleIds && roleIds.length > 0 ? roleIds : null,
      permKey: resolvedPermKey,
    });
    handleSwitchTab('cascade');
  };

  const handleApplyFixAction = (fix) => {
    if (!fix) return;
    if (fix.action_kind === 'open_priorities') {
      handleSwitchTab('priorities');
      return;
    }
    if (fix.action_kind === 'open_cascade') {
      handleInspectInCascade({ channelId: fix.channel_id });
      return;
    }
    if (fix.action_kind === 'open_overwrite' && fix.channel_id && fix.role_id) {
      const ch = channels.find((c) => c.id === fix.channel_id);
      const role = roles.find((r) => r.id === fix.role_id);
      const access = ch?.access?.[fix.role_id];
      if (!ch || !role || !access) {
        toast.error('Could not find that channel or role in the current matrix snapshot.');
        return;
      }
      setSelectedCell({
        channel: ch,
        role,
        access,
        suggestedFix:
          fix.suggested_allow != null && fix.suggested_deny != null
            ? {
                label: fix.label,
                detail: fix.detail,
                allow: fix.suggested_allow,
                deny: fix.suggested_deny,
              }
            : null,
      });
    }
  };

  const botTopRole = roles.find((r) => r.id === data?.bot_top_role_id) || null;

  return (
    <PageGuideLayout
      pageKey="roles-permissions"
      title="Roles & Permissions"
      subtitle="Bird's-eye view of role priorities, channel access, automated conflict checks, and Discord's permission cascade."
      actions={
        <button
          type="button"
          onClick={() => loadMatrix({ silent: true })}
          disabled={loading || refreshing}
          className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 border border-gray-700 text-gray-200 hover:bg-gray-700 disabled:opacity-50"
        >
          <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
          Refresh
        </button>
      }
    >
      {loading ? (
        <div className="bg-gray-800/70 border border-gray-700 rounded-xl p-10 text-center text-sm text-gray-400">
          Loading live Discord roles and channel permissions...
        </div>
      ) : error ? (
        <div className="bg-red-950/50 border border-red-700/60 rounded-xl p-6 text-sm text-red-200 space-y-3">
          <p className="font-semibold">Couldn&apos;t load the permissions chart</p>
          <p className="text-red-200/80">{error}</p>
          <button
            type="button"
            onClick={() => loadMatrix()}
            className="px-3.5 py-2 rounded-lg bg-red-600 hover:bg-red-500 text-white text-xs font-semibold"
          >
            Try Again
          </button>
        </div>
      ) : !data?.bot_connected ? (
        <div className="bg-amber-950/40 border border-amber-700/60 rounded-xl p-8 text-center space-y-2">
          <ExclamationTriangleIcon className="h-8 w-8 text-amber-400 mx-auto" />
          <p className="text-base font-semibold text-amber-200">Bot is offline or still syncing</p>
          <p className="text-xs text-amber-200/80 max-w-md mx-auto">
            Live roles and channel permission overwrites will appear as soon as the bot reconnects
            to Discord.
          </p>
        </div>
      ) : (
        <div className="space-y-5">
          {/* Summary KPI Strip */}
          <div className="grid grid-cols-2 lg:grid-cols-5 gap-3">
            <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4">
              <div className="text-xs text-gray-400">Server Roles</div>
              <div className="text-2xl font-bold text-white mt-1">{stats.totalRoles}</div>
              <div className="text-[11px] text-gray-400 mt-1">
                {stats.staffRoles} staff · {stats.cosmeticRoles} cosmetic/reward
              </div>
            </div>
            <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4">
              <div className="text-xs text-gray-400">Visible Channels</div>
              <div className="text-2xl font-bold text-white mt-1">{stats.contentChannels}</div>
              <div className="text-[11px] text-gray-400 mt-1">
                Across {stats.categories} {stats.categories === 1 ? 'category' : 'categories'}
                {data.hidden_channel_count > 0
                  ? ` · ${data.hidden_channel_count} hidden from bot`
                  : ''}
              </div>
            </div>
            <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4">
              <div className="text-xs text-gray-400">Channel Overwrites</div>
              <div className="text-2xl font-bold text-indigo-300 mt-1">
                {stats.customOverwrites}
              </div>
              <div className="text-[11px] text-gray-400 mt-1">
                Explicit role overrides active
              </div>
            </div>
            <button
              type="button"
              onClick={() => handleSwitchTab('conflicts')}
              className={`text-left rounded-xl p-4 border transition ${
                stats.conflictErrors > 0
                  ? 'bg-red-950/35 border-red-600/50 hover:border-red-500'
                  : stats.conflictWarnings > 0
                  ? 'bg-amber-950/30 border-amber-600/50 hover:border-amber-500'
                  : 'bg-gray-800/80 border-gray-700 hover:border-emerald-500/50'
              }`}
            >
              <div className="text-xs text-gray-400">Conflict Check</div>
              <div
                className={`text-2xl font-bold mt-1 ${
                  stats.conflictErrors > 0
                    ? 'text-red-300'
                    : stats.conflictWarnings > 0
                    ? 'text-amber-300'
                    : 'text-emerald-300'
                }`}
              >
                {stats.actionableConflicts === 0 ? 'Clear' : stats.actionableConflicts}
              </div>
              <div className="text-[11px] text-gray-300 mt-1">
                {stats.conflictErrors} {stats.conflictErrors === 1 ? 'error' : 'errors'} ·{' '}
                {stats.conflictWarnings} {stats.conflictWarnings === 1 ? 'warning' : 'warnings'}
                {stats.conflictInfo > 0 ? ` · ${stats.conflictInfo} hygiene` : ''}
              </div>
            </button>
            <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 col-span-2 lg:col-span-1">
              <div className="text-xs text-gray-400">Bot Hierarchy Ceiling</div>
              <div className="text-sm font-bold text-white mt-1.5 truncate">
                {botTopRole ? (
                  <>
                    @{botTopRole.name}{' '}
                    <span className="text-xs font-mono font-normal text-gray-400">
                      (pos #{data.bot_top_position})
                    </span>
                  </>
                ) : (
                  'Unknown'
                )}
              </div>
              <div className="text-[11px] mt-1">
                {data.bot_is_admin ? (
                  <span className="text-purple-300">✓ Administrator (position still applies)</span>
                ) : data.bot_can_manage_roles ? (
                  <span className="text-emerald-400">✓ Manage Roles enabled</span>
                ) : (
                  <span className="text-amber-400">⚠ Missing Manage Roles</span>
                )}
              </div>
            </div>
          </div>

          {data.hidden_channel_count > 0 && (
            <div className="rounded-xl bg-amber-950/35 border border-amber-700/50 px-4 py-2.5 text-xs text-amber-200 flex items-center gap-2">
              <ExclamationTriangleIcon className="h-4 w-4 text-amber-400 shrink-0" />
              <span>
                <strong>{data.hidden_channel_count}</strong> private{' '}
                {data.hidden_channel_count === 1 ? 'channel is' : 'channels are'} currently hidden
                from the bot and cannot be inspected here until the bot is granted{' '}
                <strong>View Channel</strong>.
              </span>
            </div>
          )}

          {/* View Tab Switcher */}
          <div
            className="flex flex-wrap items-center gap-2 border-b border-gray-800 pb-3"
            role="tablist"
            aria-label="Roles and permissions views"
          >
            <button
              id={`${tabPrefix}-tab-matrix`}
              ref={(el) => {
                tabRefs.current[0] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'matrix'}
              aria-controls={`${tabPrefix}-panel-matrix`}
              tabIndex={activeTab === 'matrix' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 0, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('matrix')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'matrix'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <TableCellsIcon className="h-4 w-4" aria-hidden="true" />
              Channel Access Matrix
            </button>
            <button
              id={`${tabPrefix}-tab-conflicts`}
              ref={(el) => {
                tabRefs.current[1] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'conflicts'}
              aria-controls={`${tabPrefix}-panel-conflicts`}
              tabIndex={activeTab === 'conflicts' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 1, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('conflicts')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'conflicts'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <ShieldExclamationIcon className="h-4 w-4" aria-hidden="true" />
              Conflict Check
              {stats.actionableConflicts > 0 ? (
                <span
                  className={`ml-0.5 px-1.5 py-0.5 rounded-full text-[10px] font-bold border ${
                    stats.conflictErrors > 0
                      ? 'bg-red-500/25 text-red-200 border-red-500/45'
                      : 'bg-amber-500/25 text-amber-200 border-amber-500/45'
                  }`}
                >
                  {stats.actionableConflicts}
                </span>
              ) : (
                <span className="ml-0.5 px-1.5 py-0.5 rounded-full text-[10px] font-semibold bg-emerald-500/20 text-emerald-200 border border-emerald-500/40">
                  ✓
                </span>
              )}
            </button>
            <button
              id={`${tabPrefix}-tab-cascade`}
              ref={(el) => {
                tabRefs.current[2] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'cascade'}
              aria-controls={`${tabPrefix}-panel-cascade`}
              tabIndex={activeTab === 'cascade' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 2, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('cascade')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'cascade'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <ArrowsRightLeftIcon className="h-4 w-4" aria-hidden="true" />
              Rules Cascade Visualizer
            </button>
            <button
              id={`${tabPrefix}-tab-user`}
              ref={(el) => {
                tabRefs.current[3] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'user'}
              aria-controls={`${tabPrefix}-panel-user`}
              tabIndex={activeTab === 'user' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 3, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('user')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'user'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <UserCircleIcon className="h-4 w-4" aria-hidden="true" />
              User Debugger
            </button>
            <button
              id={`${tabPrefix}-tab-priorities`}
              ref={(el) => {
                tabRefs.current[4] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'priorities'}
              aria-controls={`${tabPrefix}-panel-priorities`}
              tabIndex={activeTab === 'priorities' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 4, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('priorities')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'priorities'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <BarsArrowUpIcon className="h-4 w-4" aria-hidden="true" />
              Role Priority &amp; Hierarchy
              {data.bot_ceiling_compressed ? (
                <span className="ml-1 px-1.5 py-0.5 rounded-full text-[10px] bg-red-500/25 text-red-200 border border-red-500/45 font-bold">
                  Fix
                </span>
              ) : data.has_tied_positions ? (
                <span className="ml-1 px-1.5 py-0.5 rounded-full text-[10px] bg-amber-500/25 text-amber-200 border border-amber-500/45">
                  Ties
                </span>
              ) : (
                data.recommended_splatted_position != null && (
                  <span className="ml-1 px-1.5 py-0.5 rounded-full text-[10px] bg-red-500/25 text-red-200 border border-red-500/40">
                    Tip
                  </span>
                )
              )}
            </button>
          </div>

          <div
            id={`${tabPrefix}-panel-${activeTab}`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-${activeTab}`}
          >
          {activeTab === 'matrix' && (
            <ChannelAccessMatrix
              roles={roles}
              channels={channels}
              conflicts={conflicts}
              focusedRoleId={focusedRoleId}
              onClearFocusedRole={() => setFocusedRoleId(null)}
              onSelectRoleHeader={handleToggleRoleHeader}
              onSelectCell={(channel, role, access) =>
                setSelectedCell({ channel, role, access, suggestedFix: null })
              }
            />
          )}

          {activeTab === 'conflicts' && (
            <PermissionConflictChecker
              conflicts={conflicts}
              roles={roles}
              actorCanEdit={Boolean(data.actor_can_edit)}
              onApplyFixAction={handleApplyFixAction}
              onInspectInCascade={handleInspectInCascade}
              onOpenPriorities={() => handleSwitchTab('priorities')}
            />
          )}

          {activeTab === 'cascade' && (
            <RulesCascadeVisualizer
              roles={roles}
              channels={channels}
              roleCombos={roleCombos}
              botTopPosition={data.bot_top_position}
              botTopRoleId={data.bot_top_role_id}
              botCanManageRoles={data.bot_can_manage_roles}
              initialChannelId={cascadeSeed.channelId}
              initialRoleIds={cascadeSeed.roleIds}
              initialPermKey={cascadeSeed.permKey}
              onApplyFixAction={handleApplyFixAction}
              onOpenPriorities={() => handleSwitchTab('priorities')}
            />
          )}

          {activeTab === 'user' && (
            <UserPermissionsVisualizer
              roles={roles}
              channels={channels}
              botTopPosition={data.bot_top_position}
              botTopRoleId={data.bot_top_role_id}
              botCanManageRoles={data.bot_can_manage_roles}
              actorCanEdit={Boolean(data.actor_can_edit)}
              canOpenDossier={canOpenDossier}
              initialUserId={debugUserId}
              onOpenDossier={(uid, name) => openDossier(uid, name)}
              onApplyFixAction={handleApplyFixAction}
              onInspectInCascade={handleInspectInCascade}
              onOpenPriorities={() => handleSwitchTab('priorities')}
            />
          )}

          {activeTab === 'priorities' && (
            <RolePriorityManager
              roles={roles}
              totalContentChannels={stats.contentChannels}
              botTopRoleId={data.bot_top_role_id}
              botTopPosition={data.bot_top_position}
              actorTopPosition={data.actor_top_position}
              botCanManageRoles={data.bot_can_manage_roles}
              actorCanEdit={data.actor_can_edit}
              splattedRoleId={data.splatted_role_id}
              recommendedSplattedPosition={data.recommended_splatted_position}
              hasTiedPositions={Boolean(data.has_tied_positions)}
              botCeilingCompressed={Boolean(data.bot_ceiling_compressed)}
              availableManageableSlots={data.available_manageable_slots ?? 0}
              manageableRoleCount={data.manageable_role_count ?? 0}
              recommendedRoleOrder={data.recommended_role_order || []}
              onSavePositions={handleSavePositions}
              onInspectRoleInMatrix={handleInspectRoleInMatrix}
              onDirtyChange={handleDirtyChange}
            />
          )}
          </div>
        </div>
      )}

      <ChannelOverwriteModal
        open={Boolean(selectedCell)}
        channel={selectedCell?.channel}
        role={selectedCell?.role}
        roles={roles}
        access={selectedCell?.access}
        suggestedFix={selectedCell?.suggestedFix || null}
        canEdit={Boolean(data?.actor_can_edit)}
        onClose={() => setSelectedCell(null)}
        onSave={handleSaveOverwrite}
        onReset={handleResetOverwrite}
        onInspectCascade={handleInspectInCascade}
      />

      <ConfirmDialog
        open={Boolean(pendingTabAction)}
        variant="warning"
        title="Discard unsaved role priority edits?"
        description="You have unsaved changes in Role Priority & Hierarchy. Switching tabs now will discard those edits."
        confirmLabel="Discard Changes"
        cancelLabel="Stay Here"
        onConfirm={() => {
          const next = pendingTabAction;
          setPendingTabAction(null);
          handleDirtyChange(false);
          next?.afterSwitch?.();
          if (next?.targetTab) applyTabSwitch(next.targetTab);
        }}
        onCancel={() => {
          const cancelled = pendingTabAction;
          setPendingTabAction(null);
          if (cancelled?.clearUserParamOnCancel && searchParams.has('user')) {
            const next = new URLSearchParams(searchParams);
            next.delete('user');
            setSearchParams(next, { replace: true });
          }
        }}
      />
    </PageGuideLayout>
  );
}
