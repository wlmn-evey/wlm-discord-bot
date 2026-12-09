import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowsRightLeftIcon,
  ExclamationTriangleIcon,
  PlusIcon,
  ShieldExclamationIcon,
  Squares2X2Icon,
  TableCellsIcon,
  UserCircleIcon,
} from '@heroicons/react/24/outline';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import { STEP_UP_HEADER_NAME } from '../components/StepUpConfirmModal';
import ChannelAccessMatrix from '../components/roles/ChannelAccessMatrix';
import ChannelOverwriteModal from '../components/roles/ChannelOverwriteModal';
import PermissionConflictChecker from '../components/roles/PermissionConflictChecker';
import RoleCloneModal from '../components/roles/RoleCloneModal';
import RoleEditorDrawer from '../components/roles/RoleEditorDrawer';
import RoleStudioTab from '../components/roles/RoleStudioTab';
import RulesCascadeVisualizer from '../components/roles/RulesCascadeVisualizer';
import UserPermissionsVisualizer from '../components/roles/UserPermissionsVisualizer';
import {
  TEXT_OVERWRITE_PERMS,
  VOICE_OVERWRITE_PERMS,
  parseBitfield,
} from '../components/roles/permissionDefs';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';

const PERM_LABEL_TO_KEY = new Map(
  [...TEXT_OVERWRITE_PERMS, ...VOICE_OVERWRITE_PERMS].map((p) => [p.label.toLowerCase(), p.key])
);
const TEXT_OVERWRITE_MASK = TEXT_OVERWRITE_PERMS.reduce((acc, p) => acc | p.bit, 0n);
const VOICE_OVERWRITE_MASK = VOICE_OVERWRITE_PERMS.reduce((acc, p) => acc | p.bit, 0n);

const VALID_TABS = new Set(['studio', 'matrix', 'conflicts', 'cascade', 'user']);

function resolveInitialTab(urlTab, urlUserId, urlChannelId) {
  if (urlTab === 'priorities') return 'studio';
  if (urlTab && VALID_TABS.has(urlTab)) return urlTab;
  if (urlUserId) return 'user';
  if (urlChannelId) return 'matrix';
  return 'studio';
}

export default function RolesPermissions({ user, onDirtyChange }) {
  const toast = useToast();
  const { refreshMetadata } = useGuildMetadata();
  const { openDossier } = useDossier();
  const [searchParams, setSearchParams] = useSearchParams();
  const urlTab = searchParams.get('tab');
  const urlUserId = searchParams.get('user');
  const urlChannelId = searchParams.get('channel');

  const canOpenDossier = Boolean(
    user?.capabilities && (user.capabilities.is_admin || user.capabilities.is_moderator)
  );

  const [data, setData] = useState(null);
  const dataRef = useRef(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [activeTab, setActiveTab] = useState(() =>
    resolveInitialTab(urlTab, urlUserId, urlChannelId)
  );
  const [studioMode, setStudioMode] = useState(() =>
    urlTab === 'priorities' ? 'reorder' : 'inventory'
  );
  const [studioFilterRequest, setStudioFilterRequest] = useState(null);
  const [rolesDirty, setRolesDirty] = useState(false);
  const [pendingTabAction, setPendingTabAction] = useState(null);
  const [focusedRoleId, setFocusedRoleId] = useState(null);
  const [focusedChannelId, setFocusedChannelId] = useState(urlChannelId || null);
  const [selectedCell, setSelectedCell] = useState(null);
  const [debugUserId, setDebugUserId] = useState(urlUserId || null);
  const [cascadeSeed, setCascadeSeed] = useState({
    channelId: null,
    roleIds: null,
    permKey: null,
  });
  const [editorState, setEditorState] = useState({
    open: false,
    mode: 'create',
    role: null,
  });
  const [cloneRoleTarget, setCloneRoleTarget] = useState(null);
  const [pendingHiddenReset, setPendingHiddenReset] = useState(null);
  const [resettingHidden, setResettingHidden] = useState(false);
  const [activeLocks, setActiveLocks] = useState([]);
  const userVisualizerContainerRef = useRef(null);
  const mountedRef = useRef(true);
  const onDirtyChangeRef = useRef(onDirtyChange);
  onDirtyChangeRef.current = onDirtyChange;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      onDirtyChangeRef.current?.(false);
    };
  }, []);

  const handleDirtyChange = useCallback(
    (dirty) => {
      setRolesDirty(Boolean(dirty));
      onDirtyChange?.(Boolean(dirty));
    },
    [onDirtyChange]
  );

  const applyTabSwitch = useCallback(
    (tab, { keepUrlParams = false } = {}) => {
      setActiveTab(tab);
      if (tab !== 'matrix') {
        setFocusedChannelId(null);
      }
      if (keepUrlParams) return;
      const next = new URLSearchParams(searchParams);
      let mutated = false;
      if (tab !== 'user' && next.has('user')) {
        next.delete('user');
        mutated = true;
      }
      if (tab !== 'matrix' && next.has('channel')) {
        next.delete('channel');
        mutated = true;
      }
      if (next.has('tab') && next.get('tab') !== tab) {
        next.delete('tab');
        mutated = true;
      }
      if (mutated) {
        setSearchParams(next, { replace: true });
      }
    },
    [searchParams, setSearchParams]
  );

  const isReorderDirty = activeTab === 'studio' && studioMode === 'reorder' && rolesDirty;

  const guardTabAction = useCallback(
    (targetTab, afterSwitch, meta = null) => {
      const targetMode = meta?.targetStudioMode || null;
      const leavesReorder =
        isReorderDirty &&
        (targetTab !== 'studio' || (targetMode && targetMode !== 'reorder'));
      if (leavesReorder) {
        setPendingTabAction({ targetTab, afterSwitch, ...meta });
        return;
      }
      afterSwitch?.();
      applyTabSwitch(targetTab, { keepUrlParams: Boolean(meta?.keepUrlParams) });
    },
    [isReorderDirty, applyTabSwitch]
  );

  const guardTabActionRef = useRef(guardTabAction);
  useEffect(() => {
    guardTabActionRef.current = guardTabAction;
  }, [guardTabAction]);

  useEffect(() => {
    if (urlUserId) {
      guardTabActionRef.current('user', () => setDebugUserId(urlUserId), {
        clearUserParamOnCancel: true,
        clearTabParamOnCancel: Boolean(urlTab),
        keepUrlParams: true,
      });
      return;
    }
    if (urlChannelId) {
      const targetTab = urlTab && VALID_TABS.has(urlTab) ? urlTab : 'matrix';
      guardTabActionRef.current(
        targetTab,
        () => {
          setFocusedChannelId(urlChannelId);
        },
        {
          clearChannelParamOnCancel: true,
          clearTabParamOnCancel: Boolean(urlTab),
          keepUrlParams: true,
        }
      );
      return;
    }
    if (urlTab === 'priorities') {
      guardTabActionRef.current('studio', () => setStudioMode('reorder'), {
        targetStudioMode: 'reorder',
        clearTabParamOnCancel: true,
        keepUrlParams: true,
      });
      return;
    }
    if (urlTab && VALID_TABS.has(urlTab)) {
      guardTabActionRef.current(urlTab, undefined, {
        clearTabParamOnCancel: true,
        keepUrlParams: true,
      });
    }
  }, [urlTab, urlUserId, urlChannelId]);

  const matrixGuard = useAbortableRequest();
  const locksGuard = useAbortableRequest();
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const roleTabIds = useMemo(
    () => ['studio', 'matrix', 'conflicts', 'cascade', 'user'],
    []
  );

  const loadLocks = useCallback(async () => {
    if (!canOpenDossier) {
      setActiveLocks([]);
      return;
    }
    const { signal, isCurrent } = locksGuard.begin();
    try {
      const res = await apiFetch('/api/moderation/locks', { signal });
      if (!isCurrent()) return;
      setActiveLocks(Array.isArray(res?.locks) ? res.locks : []);
    } catch (e) {
      if (isAbortError(e) || !isCurrent()) return;
      // Non-blocking: matrix remains usable if locks endpoint is unavailable.
    }
  }, [canOpenDossier, locksGuard]);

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
    loadLocks();
  }, [loadMatrix, loadLocks]);

  const activeLocksByChannelId = useMemo(
    () => new Map((activeLocks || []).map((lock) => [String(lock.channel_id), lock])),
    [activeLocks]
  );

  const roles = useMemo(() => data?.roles || [], [data]);
  const channels = useMemo(() => data?.channels || [], [data]);
  const conflicts = useMemo(() => data?.conflicts || [], [data]);
  const roleCombos = useMemo(() => data?.role_combos || [], [data]);

  const stats = useMemo(() => {
    const contentChannels = channels.filter((c) => c.kind !== 'category');
    const categories = channels.filter((c) => c.kind === 'category');
    const staffRoles = roles.filter((r) => r.role_kind === 'staff').length;
    const customRoles = roles.filter((r) => !r.managed && !r.is_everyone).length;
    const botLinkedRoles = roles.filter((r) => (r.bot_usages?.length || 0) > 0).length;
    const highPrivRoles = roles.filter((r) => (r.dangerous_perms?.length || 0) > 0).length;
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
      customRoles,
      botLinkedRoles,
      highPrivRoles,
      contentChannels: contentChannels.length,
      categories: categories.length,
      customOverwrites,
      conflictErrors,
      conflictWarnings,
      conflictInfo,
      actionableConflicts: conflictErrors + conflictWarnings,
    };
  }, [roles, channels, conflicts]);

  const triggerUserVisualizerReload = useCallback(() => {
    if (!mountedRef.current) return;
    const reloadBtn = userVisualizerContainerRef.current?.querySelector(
      'button[title="Reload live member roles and overwrites"]'
    );
    if (reloadBtn) {
      reloadBtn.click();
    }
  }, []);

  const refreshAfterMutation = useCallback(async () => {
    await Promise.all([loadMatrix({ silent: true }), loadLocks(), refreshMetadata()]);
    triggerUserVisualizerReload();
  }, [loadMatrix, loadLocks, refreshMetadata, triggerUserVisualizerReload]);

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
      await refreshAfterMutation();
    } catch (e) {
      toast.error(e.message || 'Could not update role priorities.');
      throw e;
    }
  };

  const handleSubmitRoleEditor = async ({ mode, role, payload, stepUpToken }) => {
    const stepUpHeaders = stepUpToken ? { [STEP_UP_HEADER_NAME]: stepUpToken } : {};
    try {
      if (mode === 'edit' && role) {
        const res = await apiFetch(`/api/roles/${role.id}`, {
          method: 'PATCH',
          headers: stepUpHeaders,
          body: JSON.stringify(payload),
        });
        toast.success(`Updated @${res.role?.name || role.name} in Discord.`);
      } else {
        const res = await apiFetch('/api/roles', {
          method: 'POST',
          headers: stepUpHeaders,
          body: JSON.stringify(payload),
        });
        if (res.position_warning) {
          toast.warning(res.position_warning);
        } else {
          toast.success(`Created role @${res.role?.name || payload.name} in Discord.`);
        }
      }
      await refreshAfterMutation();
    } catch (e) {
      toast.error(e.message || 'Could not save role changes.');
      throw e;
    }
  };

  const handleCloneRole = async (sourceRoleId, payload, { stepUpToken } = {}) => {
    try {
      const res = await apiFetch(`/api/roles/${sourceRoleId}/clone`, {
        method: 'POST',
        headers: stepUpToken ? { [STEP_UP_HEADER_NAME]: stepUpToken } : {},
        body: JSON.stringify(payload),
      });
      if (res.position_warning || (res.overwrite_failures && res.overwrite_failures.length > 0)) {
        toast.warning(`Cloned @${res.role?.name || payload.name} with partial warnings.`);
      } else {
        toast.success(`Cloned role as @${res.role?.name || payload.name}.`);
      }
      await refreshAfterMutation();
      return res;
    } catch (e) {
      toast.error(e.message || 'Could not clone role.');
      throw e;
    }
  };

  const handleDeleteRole = async (role, { acknowledgeBotUsage = false, stepUpToken } = {}) => {
    try {
      const qs = new URLSearchParams({
        confirm: 'true',
        acknowledge_bot_usage: acknowledgeBotUsage ? 'true' : 'false',
      });
      const res = await apiFetch(`/api/roles/${role.id}?${qs.toString()}`, {
        method: 'DELETE',
        headers: stepUpToken ? { [STEP_UP_HEADER_NAME]: stepUpToken } : {},
      });
      toast.success(`Deleted role @${res.name || role.name} from Discord.`);
      if (focusedRoleId === role.id) {
        setFocusedRoleId(null);
      }
      await refreshAfterMutation();
      return res;
    } catch (e) {
      if (!(e?.status === 409 && e?.code === 'role_in_bot_use')) {
        toast.error(e.message || 'Could not delete role.');
      }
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
      await loadMatrix({ silent: true });
      triggerUserVisualizerReload();
    } catch (e) {
      toast.error(e.message || 'Could not update channel permissions.');
      throw e;
    }
  };

  const executeFullOverwriteDelete = async (channelId, roleId) => {
    await apiFetch(`/api/roles/channels/${channelId}/overwrites/${roleId}`, {
      method: 'DELETE',
    });
    toast.success('Reset channel overwrite back to Inherit.');
    await loadMatrix({ silent: true });
    triggerUserVisualizerReload();
  };

  const handleResetOverwrite = async (channelId, roleId) => {
    // [STUDIO-17] Check if this overwrite carries extra Discord permission bits outside the
    // modal's visible set (e.g., voice permissions on a category or advanced channel bits)
    // before issuing a full DELETE so hidden bits are never wiped silently.
    const channel =
      selectedCell?.channel?.id === channelId
        ? selectedCell.channel
        : channels.find((c) => c.id === channelId);
    const role =
      selectedCell?.role?.id === roleId ? selectedCell.role : roles.find((r) => r.id === roleId);
    const access =
      selectedCell?.channel?.id === channelId && selectedCell?.role?.id === roleId
        ? selectedCell.access
        : channel?.access?.[roleId];

    if (channel && access) {
      const isVoiceLike = channel.kind === 'voice' || channel.kind === 'stage';
      const visibleMask = isVoiceLike ? VOICE_OVERWRITE_MASK : TEXT_OVERWRITE_MASK;
      const hiddenAllow = parseBitfield(access.overwrite_allow) & ~visibleMask;
      const hiddenDeny = parseBitfield(access.overwrite_deny) & ~visibleMask;
      if (hiddenAllow !== 0n || hiddenDeny !== 0n) {
        setPendingHiddenReset({
          channelId,
          roleId,
          channelName: channel.name || channelId,
          roleName: role?.is_everyone ? '@everyone' : `@${role?.name || roleId}`,
          hiddenAllow: hiddenAllow.toString(),
          hiddenDeny: hiddenDeny.toString(),
        });
        return;
      }
    }

    try {
      await executeFullOverwriteDelete(channelId, roleId);
    } catch (e) {
      toast.error(e.message || 'Could not reset channel overwrite.');
      throw e;
    }
  };

  const handlePreserveHiddenBitsReset = async () => {
    if (!pendingHiddenReset || resettingHidden) return;
    const { channelId, roleId, hiddenAllow, hiddenDeny } = pendingHiddenReset;
    try {
      setResettingHidden(true);
      await apiFetch(`/api/roles/channels/${channelId}/overwrites/${roleId}`, {
        method: 'PUT',
        body: JSON.stringify({ allow: hiddenAllow, deny: hiddenDeny }),
      });
      toast.success('Reset visible permissions to Inherit while preserving hidden overwrite bits.');
      setPendingHiddenReset(null);
      await loadMatrix({ silent: true });
      triggerUserVisualizerReload();
    } catch (e) {
      toast.error(e.message || 'Could not update channel permissions.');
    } finally {
      setResettingHidden(false);
    }
  };

  const handleConfirmClearAllOverwriteBits = async () => {
    if (!pendingHiddenReset || resettingHidden) return;
    const { channelId, roleId } = pendingHiddenReset;
    try {
      setResettingHidden(true);
      await executeFullOverwriteDelete(channelId, roleId);
      setPendingHiddenReset(null);
    } catch (e) {
      toast.error(e.message || 'Could not reset channel overwrite.');
    } finally {
      setResettingHidden(false);
    }
  };

  const handleSwitchTab = (tab) => {
    guardTabAction(tab);
  };

  const handleChangeStudioMode = (nextMode) => {
    guardTabAction(
      'studio',
      () => {
        setStudioMode(nextMode);
      },
      { targetStudioMode: nextMode }
    );
  };

  const handleOpenPriorities = () => {
    guardTabAction(
      'studio',
      () => {
        setStudioMode('reorder');
      },
      { targetStudioMode: 'reorder' }
    );
  };

  const handleOpenStudioWithFilter = (filterId) => {
    guardTabAction(
      'studio',
      () => {
        setStudioMode('inventory');
        setStudioFilterRequest((prev) => ({ id: filterId, seq: (prev?.seq || 0) + 1 }));
      },
      { targetStudioMode: 'inventory' }
    );
  };

  const handleInspectRoleInMatrix = (roleId) => {
    guardTabAction('matrix', () => setFocusedRoleId(roleId));
  };

  const handleToggleRoleHeader = (roleId) => {
    setFocusedRoleId((prev) => (prev === roleId ? null : roleId));
  };

  const handleClearFocusedChannel = () => {
    setFocusedChannelId(null);
    if (searchParams.has('channel')) {
      const next = new URLSearchParams(searchParams);
      next.delete('channel');
      setSearchParams(next, { replace: true });
    }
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
      handleOpenPriorities();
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
  const roleLimitMax = data?.role_limit_max || 250;
  const atRoleLimit = roles.length >= roleLimitMax;
  const canCreateRole = Boolean(
    data?.bot_connected && data?.actor_can_manage_roles && data?.bot_can_manage_roles
  );
  // [STUDIO-06] Rely on explicit backend `actor_is_unrestricted` rather than inferring from
  // `actor_top_position == null` (which can happen for roleless non-owners).
  const actorUnrestricted = Boolean(data?.actor_is_unrestricted ?? data?.actor_is_guild_owner);
  const effectiveActorTopPosition = actorUnrestricted ? null : (data?.actor_top_position ?? 0);
  // [STUDIO-17] Gate overwrite editing on live Manage Roles capability + role hierarchy.
  const canEditSelectedOverwrite = Boolean(
    data?.actor_can_manage_roles &&
      (selectedCell?.role ? selectedCell.role.editable_by_actor !== false : true)
  );

  const ribbonMetrics = useMemo(() => {
    if (!data?.bot_connected) return [];
    const items = [
      {
        id: 'roles',
        label: 'Roles',
        value: formatNumber(stats.totalRoles),
        tone: 'neutral',
      },
      {
        id: 'bot_linked',
        label: 'Bot-Linked',
        value: formatNumber(stats.botLinkedRoles),
        tone: 'accent',
      },
      {
        id: 'high_priv',
        label: 'High-Priv',
        value: formatNumber(stats.highPrivRoles),
        tone: stats.highPrivRoles > 0 ? 'warning' : 'neutral',
      },
      {
        id: 'conflicts',
        label: 'Conflicts',
        value:
          stats.actionableConflicts === 0 ? 'Clear' : formatNumber(stats.actionableConflicts),
        tone:
          stats.conflictErrors > 0
            ? 'danger'
            : stats.conflictWarnings > 0
              ? 'warning'
              : 'success',
      },
    ];
    if (rolesDirty) {
      items.push({
        id: 'dirty',
        label: 'Priorities',
        value: 'Unsaved',
        tone: 'warning',
      });
    }
    return items;
  }, [data?.bot_connected, stats, rolesDirty]);

  return (
    <PageGuideLayout
      pageKey="roles-permissions"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Roles & Permissions"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {canCreateRole && (
                <button
                  type="button"
                  disabled={atRoleLimit}
                  title={
                    atRoleLimit
                      ? `Discord server role limit reached (${roleLimitMax} roles).`
                      : 'Create a new Discord role'
                  }
                  onClick={() => setEditorState({ open: true, mode: 'create', role: null })}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50 disabled:cursor-not-allowed"
                >
                  <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  New Role
                </button>
              )}
              <button
                type="button"
                onClick={() => {
                  loadMatrix({ silent: true });
                  loadLocks();
                }}
                disabled={loading || refreshing}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      {loading ? (
        <div className="wlm-ledger rounded-xl p-10 text-center text-sm text-ink-muted">
          Loading live Discord roles and channel permissions...
        </div>
      ) : error ? (
        <div className="rounded-xl bg-clay-bg border border-clay-border p-6 text-sm text-clay-ink space-y-3">
          <p className="font-semibold">Couldn&apos;t load the permissions chart</p>
          <p className="opacity-90">{error}</p>
          <button
            type="button"
            onClick={() => loadMatrix()}
            className="wlm-pressable px-3.5 py-2 rounded-lg bg-clay-fill hover:opacity-90 text-on-accent text-xs font-semibold"
          >
            Try Again
          </button>
        </div>
      ) : !data?.bot_connected ? (
        <div className="rounded-xl bg-ochre-bg border border-ochre-border p-8 text-center space-y-2">
          <ExclamationTriangleIcon className="h-8 w-8 text-ochre-ink mx-auto" aria-hidden="true" />
          <p className="font-display text-base font-bold text-ochre-ink">
            Bot is offline or still syncing
          </p>
          <p className="text-xs text-ochre-ink/85 max-w-md mx-auto">
            Live roles and channel permission overwrites will appear as soon as the bot reconnects
            to Discord.
          </p>
        </div>
      ) : (
        <div className="space-y-5">
          {/* Departure Board Telemetry Ledger */}
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <section
              aria-label="Roles and permissions overview"
              className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card"
            >
              <div className="xl:col-span-4 p-5 sm:p-6 flex flex-col justify-between gap-2">
                <div>
                  <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                    Roles &amp; Permissions
                  </h1>
                  <p className="text-sm text-ink-secondary mt-1.5 leading-relaxed">
                    Create, edit, clone, reorder, and audit Discord roles, channel access matrices,
                    and member permission cascades from one studio.
                  </p>
                </div>
              </div>

              <div className="xl:col-span-8 grid grid-cols-2 sm:grid-cols-5 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                <button
                  type="button"
                  onClick={() => handleOpenStudioWithFilter('all')}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1 ${
                    activeTab === 'studio' ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Server Roles
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {formatNumber(stats.totalRoles)}
                  </span>
                  <span className="text-[11px] text-ink-muted">
                    {stats.customRoles} custom · {roleLimitMax} max
                  </span>
                </button>

                <button
                  type="button"
                  onClick={() => handleOpenStudioWithFilter('bot_used')}
                  className="text-left px-4 py-4 hover:bg-hover/70 transition-colors flex flex-col justify-between gap-1"
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Bot-Linked
                  </span>
                  <span className="font-mono text-2xl font-bold text-accent-ink tabular-nums">
                    {formatNumber(stats.botLinkedRoles)}
                  </span>
                  <span className="text-[11px] text-ink-muted">Used across bot modules</span>
                </button>

                <button
                  type="button"
                  onClick={() => handleOpenStudioWithFilter('high_priv')}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1 ${
                    stats.highPrivRoles > 0 ? 'bg-clay-bg/35 hover:bg-clay-bg/60' : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    High-Privilege
                  </span>
                  <span
                    className={`font-mono text-2xl font-bold tabular-nums ${
                      stats.highPrivRoles > 0 ? 'text-clay-ink' : 'text-ink'
                    }`}
                  >
                    {formatNumber(stats.highPrivRoles)}
                  </span>
                  <span className="text-[11px] text-ink-muted">Admin or danger flags</span>
                </button>

                <button
                  type="button"
                  onClick={() => handleSwitchTab('conflicts')}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1 ${
                    activeTab === 'conflicts'
                      ? 'bg-accent-soft/75'
                      : stats.conflictErrors > 0
                        ? 'bg-clay-bg/55 hover:bg-clay-bg/80'
                        : stats.conflictWarnings > 0
                          ? 'bg-ochre-bg/55 hover:bg-ochre-bg/80'
                          : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Conflict Check
                  </span>
                  <span
                    className={`font-mono text-2xl font-bold tabular-nums ${
                      stats.conflictErrors > 0
                        ? 'text-clay-ink'
                        : stats.conflictWarnings > 0
                          ? 'text-ochre-ink'
                          : 'text-sage-ink'
                    }`}
                  >
                    {stats.actionableConflicts === 0
                      ? 'Clear'
                      : formatNumber(stats.actionableConflicts)}
                  </span>
                  <span className="text-[11px] text-ink-secondary">
                    {stats.conflictErrors} {stats.conflictErrors === 1 ? 'error' : 'errors'} ·{' '}
                    {stats.conflictWarnings} {stats.conflictWarnings === 1 ? 'warn' : 'warns'}
                    {stats.conflictInfo > 0 ? ` · ${stats.conflictInfo} info` : ''}
                  </span>
                </button>

                <div className="px-4 py-4 col-span-2 sm:col-span-1 flex flex-col justify-between gap-1">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Bot Ceiling
                  </span>
                  <div className="text-sm font-bold text-ink truncate">
                    {botTopRole ? (
                      <>
                        @{botTopRole.name}{' '}
                        <span className="text-xs font-mono font-normal text-ink-muted">
                          (#{data.bot_top_position})
                        </span>
                      </>
                    ) : (
                      'Unknown'
                    )}
                  </div>
                  <div className="text-[11px] font-medium">
                    {data.bot_is_admin ? (
                      <span className="text-accent-ink">Administrator (pos applies)</span>
                    ) : data.bot_can_manage_roles ? (
                      <span className="text-sage-ink">Manage Roles enabled</span>
                    ) : (
                      <span className="text-ochre-ink">Missing Manage Roles</span>
                    )}
                  </div>
                </div>
              </div>
            </section>

            {data.hidden_channel_count > 0 && (
              <div className="bg-ochre-bg px-5 py-3 text-xs text-ochre-ink flex items-center gap-2">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                <span>
                  <strong>{data.hidden_channel_count}</strong> private{' '}
                  {data.hidden_channel_count === 1 ? 'channel is' : 'channels are'} currently hidden
                  from the bot and cannot be inspected here until the bot is granted{' '}
                  <strong>View Channel</strong>.
                </span>
              </div>
            )}
          </div>

          {/* Architectural Hairline Tab Switcher (5 tabs total) */}
          <div
            className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
            role="tablist"
            aria-label="Roles and permissions views"
          >
            <button
              id={`${tabPrefix}-tab-studio`}
              ref={(el) => {
                tabRefs.current[0] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'studio'}
              aria-controls={`${tabPrefix}-panel-studio`}
              tabIndex={activeTab === 'studio' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 0, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('studio')}
              className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                activeTab === 'studio'
                  ? 'border-accent text-accent-ink'
                  : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
              }`}
            >
              <Squares2X2Icon className="h-4 w-4" aria-hidden="true" />
              Role Studio
              {data.bot_ceiling_compressed ? (
                <span className="font-mono px-1.5 py-0.5 rounded text-[11px] bg-clay-bg text-clay-ink border border-clay-border font-bold">
                  FIX
                </span>
              ) : data.has_tied_positions ? (
                <span className="font-mono px-1.5 py-0.5 rounded text-[11px] bg-ochre-bg text-ochre-ink border border-ochre-border font-bold">
                  TIES
                </span>
              ) : (
                data.recommended_splatted_position != null && (
                  <span className="font-mono px-1.5 py-0.5 rounded text-[11px] bg-clay-bg text-clay-ink border border-clay-border font-bold">
                    TIP
                  </span>
                )
              )}
            </button>

            <button
              id={`${tabPrefix}-tab-matrix`}
              ref={(el) => {
                tabRefs.current[1] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'matrix'}
              aria-controls={`${tabPrefix}-panel-matrix`}
              tabIndex={activeTab === 'matrix' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 1, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('matrix')}
              className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                activeTab === 'matrix'
                  ? 'border-accent text-accent-ink'
                  : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
              }`}
            >
              <TableCellsIcon className="h-4 w-4" aria-hidden="true" />
              Channel Access Matrix
            </button>

            <button
              id={`${tabPrefix}-tab-conflicts`}
              ref={(el) => {
                tabRefs.current[2] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'conflicts'}
              aria-controls={`${tabPrefix}-panel-conflicts`}
              tabIndex={activeTab === 'conflicts' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 2, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('conflicts')}
              className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                activeTab === 'conflicts'
                  ? 'border-accent text-accent-ink'
                  : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
              }`}
            >
              <ShieldExclamationIcon className="h-4 w-4" aria-hidden="true" />
              Conflict Check
              {stats.actionableConflicts > 0 ? (
                <span
                  className={`font-mono px-1.5 py-0.5 rounded text-[11px] font-bold border tabular-nums ${
                    stats.conflictErrors > 0
                      ? 'bg-clay-bg text-clay-ink border-clay-border'
                      : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                  }`}
                >
                  {formatNumber(stats.actionableConflicts)}
                </span>
              ) : (
                <span className="font-mono px-1.5 py-0.5 rounded text-[11px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
                  OK
                </span>
              )}
            </button>

            <button
              id={`${tabPrefix}-tab-cascade`}
              ref={(el) => {
                tabRefs.current[3] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'cascade'}
              aria-controls={`${tabPrefix}-panel-cascade`}
              tabIndex={activeTab === 'cascade' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 3, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('cascade')}
              className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                activeTab === 'cascade'
                  ? 'border-accent text-accent-ink'
                  : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
              }`}
            >
              <ArrowsRightLeftIcon className="h-4 w-4" aria-hidden="true" />
              Rules Cascade Visualizer
            </button>

            <button
              id={`${tabPrefix}-tab-user`}
              ref={(el) => {
                tabRefs.current[4] = el;
              }}
              type="button"
              role="tab"
              aria-selected={activeTab === 'user'}
              aria-controls={`${tabPrefix}-panel-user`}
              tabIndex={activeTab === 'user' ? 0 : -1}
              onKeyDown={(e) =>
                handleRovingKeyDown(e, roleTabIds, 4, handleSwitchTab, tabRefs)
              }
              onClick={() => handleSwitchTab('user')}
              className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                activeTab === 'user'
                  ? 'border-accent text-accent-ink'
                  : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
              }`}
            >
              <UserCircleIcon className="h-4 w-4" aria-hidden="true" />
              User Debugger
            </button>
          </div>

          <div
            id={`${tabPrefix}-panel-${activeTab}`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-${activeTab}`}
          >
            {activeTab === 'studio' && (
              <RoleStudioTab
                roles={roles}
                totalContentChannels={stats.contentChannels}
                botTopRoleId={data.bot_top_role_id}
                botTopPosition={data.bot_top_position}
                actorTopPosition={effectiveActorTopPosition}
                botCanManageRoles={Boolean(data.bot_can_manage_roles)}
                actorCanEdit={Boolean(data.actor_can_edit)}
                actorCanManageRoles={Boolean(data.actor_can_manage_roles)}
                splattedRoleId={data.splatted_role_id}
                recommendedSplattedPosition={data.recommended_splatted_position}
                hasTiedPositions={Boolean(data.has_tied_positions)}
                botCeilingCompressed={Boolean(data.bot_ceiling_compressed)}
                availableManageableSlots={data.available_manageable_slots ?? 0}
                manageableRoleCount={data.manageable_role_count ?? 0}
                recommendedRoleOrder={data.recommended_role_order || []}
                studioMode={studioMode}
                initialFilter={studioFilterRequest}
                onChangeStudioMode={handleChangeStudioMode}
                onEditRole={(role) => setEditorState({ open: true, mode: 'edit', role })}
                onCloneRole={(role) => setCloneRoleTarget(role)}
                onDeleteRole={handleDeleteRole}
                onInspectRoleInMatrix={handleInspectRoleInMatrix}
                onSavePositions={handleSavePositions}
                onDirtyChange={handleDirtyChange}
              />
            )}

            {activeTab === 'matrix' && (
              <ChannelAccessMatrix
                roles={roles}
                channels={channels}
                conflicts={conflicts}
                focusedRoleId={focusedRoleId}
                onClearFocusedRole={() => setFocusedRoleId(null)}
                focusedChannelId={focusedChannelId}
                onClearFocusedChannel={handleClearFocusedChannel}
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
                onOpenPriorities={handleOpenPriorities}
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
                onOpenPriorities={handleOpenPriorities}
              />
            )}

            {activeTab === 'user' && (
              <div ref={userVisualizerContainerRef}>
                <UserPermissionsVisualizer
                  roles={roles}
                  channels={channels}
                  botTopPosition={data.bot_top_position}
                  botTopRoleId={data.bot_top_role_id}
                  botCanManageRoles={data.bot_can_manage_roles}
                  actorCanEdit={Boolean(data.actor_can_manage_roles)}
                  canOpenDossier={canOpenDossier}
                  initialUserId={debugUserId}
                  onOpenDossier={(uid, name) => openDossier(uid, name)}
                  onApplyFixAction={handleApplyFixAction}
                  onInspectInCascade={handleInspectInCascade}
                  onOpenPriorities={handleOpenPriorities}
                />
              </div>
            )}
          </div>
        </div>
      )}

      <RoleEditorDrawer
        open={editorState.open}
        mode={editorState.mode}
        role={editorState.role}
        roles={roles}
        grantablePermissions={data?.grantable_permissions || '0'}
        botTopPosition={data?.bot_top_position ?? null}
        actorTopPosition={effectiveActorTopPosition}
        actorUnrestricted={actorUnrestricted}
        onClose={() => setEditorState((prev) => ({ ...prev, open: false }))}
        onSubmit={handleSubmitRoleEditor}
      />

      <RoleCloneModal
        open={Boolean(cloneRoleTarget)}
        sourceRole={cloneRoleTarget}
        roles={roles}
        botTopPosition={data?.bot_top_position ?? null}
        actorTopPosition={effectiveActorTopPosition}
        actorUnrestricted={actorUnrestricted}
        onClose={() => setCloneRoleTarget(null)}
        onClone={handleCloneRole}
      />

      <ChannelOverwriteModal
        open={Boolean(selectedCell)}
        channel={selectedCell?.channel}
        role={selectedCell?.role}
        roles={roles}
        access={selectedCell?.access}
        suggestedFix={selectedCell?.suggestedFix || null}
        lockStatus={
          selectedCell?.channel
            ? activeLocksByChannelId.get(String(selectedCell.channel.id)) ||
              selectedCell.channel.lock_status ||
              null
            : null
        }
        canEdit={canEditSelectedOverwrite}
        onClose={() => setSelectedCell(null)}
        onSave={handleSaveOverwrite}
        onReset={handleResetOverwrite}
        onInspectCascade={handleInspectInCascade}
      />

      <ConfirmDialog
        open={Boolean(pendingHiddenReset)}
        variant="warning"
        title={`Hidden permission bits on ${pendingHiddenReset?.roleName || ''} in #${pendingHiddenReset?.channelName || ''}`}
        description="This channel overwrite contains additional Discord permission bits that are not shown in the modal (such as advanced channel or voice permissions). Choose whether to reset only the visible permissions while preserving those hidden bits, or clear the entire overwrite."
        confirmLabel="Preserve Hidden Bits"
        cancelLabel="Cancel"
        busy={resettingHidden}
        onConfirm={handlePreserveHiddenBitsReset}
        onCancel={() => !resettingHidden && setPendingHiddenReset(null)}
      >
        <div className="pt-1 flex justify-end">
          <button
            type="button"
            disabled={resettingHidden}
            onClick={handleConfirmClearAllOverwriteBits}
            className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg border border-clay-border text-clay-ink hover:bg-clay-fill hover:text-on-accent disabled:opacity-50"
          >
            Clear All Bits (Full Reset)
          </button>
        </div>
      </ConfirmDialog>

      <ConfirmDialog
        open={Boolean(pendingTabAction)}
        variant="warning"
        title="Discard unsaved role priority edits?"
        description="You have unsaved changes in Reorder & Priority. Switching views now will discard those edits."
        confirmLabel="Discard Changes"
        cancelLabel="Stay Here"
        onConfirm={() => {
          const next = pendingTabAction;
          setPendingTabAction(null);
          handleDirtyChange(false);
          next?.afterSwitch?.();
          if (next?.targetTab) {
            applyTabSwitch(next.targetTab, { keepUrlParams: Boolean(next.keepUrlParams) });
          }
        }}
        onCancel={() => {
          const cancelled = pendingTabAction;
          setPendingTabAction(null);
          const next = new URLSearchParams(searchParams);
          let mutated = false;
          if (cancelled?.clearUserParamOnCancel && next.has('user')) {
            next.delete('user');
            mutated = true;
          }
          if (cancelled?.clearChannelParamOnCancel && next.has('channel')) {
            next.delete('channel');
            mutated = true;
          }
          if (cancelled?.clearTabParamOnCancel && next.has('tab')) {
            next.delete('tab');
            mutated = true;
          }
          if (mutated) {
            setSearchParams(next, { replace: true });
          }
        }}
      />
    </PageGuideLayout>
  );
}
