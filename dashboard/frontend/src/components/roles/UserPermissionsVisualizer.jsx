import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowDownIcon,
  ArrowPathIcon,
  ArrowsRightLeftIcon,
  BarsArrowUpIcon,
  CheckCircleIcon,
  ClockIcon,
  ExclamationCircleIcon,
  ExclamationTriangleIcon,
  IdentificationIcon,
  InformationCircleIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  ShieldExclamationIcon,
  UserCircleIcon,
  WrenchScrewdriverIcon,
  XCircleIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { channelKindIcon, compareRolesDesc, roleColorHex } from './permissionDefs';
import { evaluateChannelCascade, evaluateDesiredOutcome } from './permissionCascade';

const ACCESS_FILTERS = [
  { id: 'all', label: 'All Channels' },
  { id: 'issues', label: 'Clashes & User Overwrites' },
  { id: 'none', label: 'Hidden' },
  { id: 'read_only', label: 'Read-Only / Timed Out' },
  { id: 'read_write', label: 'Chat / Voice' },
];

const DESIRED_GOALS = [
  { id: 'none', label: 'Inspect only' },
  { id: 'hidden', label: 'Should be Hidden' },
  { id: 'read_only', label: 'Should be Read-Only' },
  { id: 'read_write', label: 'Should Chat / Speak' },
];

function levelPill(level, kind) {
  const isVoice = kind === 'voice' || kind === 'stage';
  if (level === 'owner') {
    return {
      text: 'Owner',
      cls: 'bg-purple-500/25 text-purple-100 border-purple-400/50',
    };
  }
  if (level === 'admin') {
    return {
      text: 'Admin',
      cls: 'bg-purple-500/20 text-purple-200 border-purple-500/40',
    };
  }
  if (level === 'timed_out') {
    return {
      text: '⏳ Timed Out',
      cls: 'bg-red-500/20 text-red-200 border-red-500/45',
    };
  }
  if (level === 'read_write') {
    return {
      text: isVoice ? '✓ Voice' : '✓ Chat',
      cls: 'bg-emerald-500/15 text-emerald-200 border-emerald-500/35',
    };
  }
  if (level === 'read_only') {
    return {
      text: isVoice ? '🎧 Listen' : '👁 Read',
      cls: 'bg-amber-500/15 text-amber-200 border-amber-500/35',
    };
  }
  return {
    text: '✕ Hidden',
    cls: 'bg-gray-900 text-gray-500 border-gray-800',
  };
}

function StageChip({ active, blocked, timedOut, overridden, adminBypass }) {
  if (adminBypass) {
    return (
      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-purple-500/20 text-purple-200 border border-purple-500/40">
        Bypass
      </span>
    );
  }
  if (timedOut) {
    return (
      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-red-500/20 text-red-200 border border-red-500/40">
        ⏳ Timeout
      </span>
    );
  }
  if (blocked) {
    return (
      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-amber-500/20 text-amber-200 border border-amber-500/40 line-through">
        Blocked
      </span>
    );
  }
  if (overridden) {
    return (
      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-red-500/20 text-red-200 border border-red-500/40">
        ⚡ Allow Won
      </span>
    );
  }
  if (active) {
    return (
      <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-emerald-500/15 text-emerald-200 border border-emerald-500/35">
        ✓ ON
      </span>
    );
  }
  return (
    <span className="px-1.5 py-0.5 rounded text-[10px] font-medium bg-gray-900 text-gray-500 border border-gray-800">
      ✕ OFF
    </span>
  );
}

export default function UserPermissionsVisualizer({
  roles = [],
  channels = [],
  botTopPosition,
  botTopRoleId = null,
  botCanManageRoles,
  actorCanEdit = false,
  canOpenDossier = false,
  initialUserId = null,
  onOpenDossier,
  onApplyFixAction,
  onInspectInCascade,
  onOpenPriorities,
}) {
  const [searchQuery, setSearchQuery] = useState('');
  const [includeBots, setIncludeBots] = useState(false);
  const [searchResults, setSearchResults] = useState([]);
  const [searching, setSearching] = useState(false);
  const [selectedUserId, setSelectedUserId] = useState(initialUserId || null);

  const [memberData, setMemberData] = useState(null);
  const [loadingMember, setLoadingMember] = useState(false);
  const [memberError, setMemberError] = useState(null);

  // What-if role simulation state (null = live roles)
  const [simulatedRoleIds, setSimulatedRoleIds] = useState(null);
  const [simulateIgnoreTimeout, setSimulateIgnoreTimeout] = useState(false);
  const [addRoleId, setAddRoleId] = useState('');

  // Channel list + detail selection
  const [channelSearch, setChannelSearch] = useState('');
  const [accessFilter, setAccessFilter] = useState('all');
  const [selectedChannelId, setSelectedChannelId] = useState(null);
  const [desiredGoal, setDesiredGoal] = useState('none');
  const [focusedPermKey, setFocusedPermKey] = useState('VIEW_CHANNEL');

  const roleById = useMemo(() => new Map(roles.map((r) => [r.id, r])), [roles]);
  const matrixChannelById = useMemo(() => new Map(channels.map((c) => [c.id, c])), [channels]);

  useEffect(() => {
    if (initialUserId) {
      setSelectedUserId(initialUserId);
    }
  }, [initialUserId]);

  // Debounced member search
  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(async () => {
      try {
        setSearching(true);
        const params = new URLSearchParams();
        if (searchQuery.trim()) params.set('q', searchQuery.trim());
        params.set('limit', '18');
        if (includeBots) params.set('include_bots', 'true');
        const res = await apiFetch(`/api/roles/members?${params.toString()}`);
        if (!cancelled) {
          setSearchResults(res.members || []);
        }
      } catch {
        if (!cancelled) setSearchResults([]);
      } finally {
        if (!cancelled) setSearching(false);
      }
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [searchQuery, includeBots]);

  const loadSeqRef = useRef(0);

  const loadMemberPermissions = useCallback(async (userId) => {
    if (!userId) return;
    const seq = ++loadSeqRef.current;
    try {
      setLoadingMember(true);
      setMemberError(null);
      const res = await apiFetch(`/api/roles/members/${encodeURIComponent(userId)}/permissions`);
      if (seq !== loadSeqRef.current) return;
      setMemberData(res);
      setSimulatedRoleIds(null);
      setSimulateIgnoreTimeout(false);
      setAddRoleId('');
      setDesiredGoal('none');
      // Auto-select first channel with an issue/overwrite, otherwise first channel
      const firstInteresting =
        (res.channels || []).find((c) => c.issue_count > 0 || c.has_member_overwrite) ||
        (res.channels || [])[0] ||
        null;
      setSelectedChannelId(firstInteresting?.id || null);
    } catch (e) {
      if (seq !== loadSeqRef.current) return;
      setMemberError(e.message || 'Could not load permissions for this user.');
      setMemberData(null);
    } finally {
      if (seq === loadSeqRef.current) {
        setLoadingMember(false);
      }
    }
  }, []);

  useEffect(() => {
    if (selectedUserId) {
      loadMemberPermissions(selectedUserId);
    }
  }, [selectedUserId, loadMemberPermissions]);

  const profile = memberData?.member || null;
  const liveRoleIds = useMemo(() => profile?.role_ids || [], [profile]);
  const activeRoleIds = simulatedRoleIds ?? liveRoleIds;
  const activeTimedOut = Boolean(profile?.is_timed_out && !simulateIgnoreTimeout);

  const isSimulating = useMemo(() => {
    if (!profile) return false;
    if (simulateIgnoreTimeout && profile.is_timed_out) return true;
    if (simulatedRoleIds == null) return false;
    if (simulatedRoleIds.length !== liveRoleIds.length) return true;
    const liveSet = new Set(liveRoleIds);
    return simulatedRoleIds.some((id) => !liveSet.has(id));
  }, [profile, simulatedRoleIds, liveRoleIds, simulateIgnoreTimeout]);

  // Compute live or what-if cascades for every channel
  const evaluatedChannels = useMemo(() => {
    if (!profile || !memberData?.channels) return [];
    return memberData.channels.map((chDto) => {
      const matrixCh = matrixChannelById.get(chDto.id);
      if (!matrixCh) {
        return { dto: chDto, cascade: null };
      }
      const cascade = evaluateChannelCascade({
        channel: matrixCh,
        roles,
        selectedRoleIds: activeRoleIds,
        memberOverwrite: chDto.has_member_overwrite
          ? { allow: chDto.member_overwrite_allow, deny: chDto.member_overwrite_deny }
          : null,
        isGuildOwner: profile.is_guild_owner,
        isTimedOut: activeTimedOut,
        botTopPosition,
        botTopRoleId,
        botCanManageRoles,
      });
      return { dto: chDto, cascade };
    });
  }, [
    profile,
    memberData,
    matrixChannelById,
    roles,
    activeRoleIds,
    activeTimedOut,
    botTopPosition,
    botTopRoleId,
    botCanManageRoles,
  ]);

  // Summary counts reflecting live or what-if state
  const liveCounts = useMemo(() => {
    let viewable = 0;
    let writable = 0;
    let readOnly = 0;
    let hidden = 0;
    let memberOw = 0;
    let clashes = 0;
    for (const { dto, cascade } of evaluatedChannels) {
      const lvl = cascade?.summary.level || dto.level;
      const canView = cascade ? cascade.summary.canView : dto.can_view;
      if (canView) {
        viewable += 1;
        if (['owner', 'admin', 'read_write'].includes(lvl)) writable += 1;
        else readOnly += 1;
      } else {
        hidden += 1;
      }
      if (dto.has_member_overwrite) memberOw += 1;
      if ((cascade?.stages.roleAllows.overriddenCount || 0) > 0) clashes += 1;
    }
    return { viewable, writable, readOnly, hidden, memberOw, clashes };
  }, [evaluatedChannels]);

  // Filter channel list
  const filteredChannelRows = useMemo(() => {
    const q = channelSearch.trim().toLowerCase();
    return evaluatedChannels.filter(({ dto, cascade }) => {
      if (
        q &&
        !dto.name.toLowerCase().includes(q) &&
        !(dto.parent_name || '').toLowerCase().includes(q)
      ) {
        return false;
      }
      const lvl = cascade?.summary.level || dto.level;
      const hasClash = (cascade?.stages.roleAllows.overriddenCount || 0) > 0;
      if (accessFilter === 'issues') {
        return dto.has_member_overwrite || hasClash || dto.issue_count > 0;
      }
      if (accessFilter === 'none') return lvl === 'none';
      if (accessFilter === 'read_only') return lvl === 'read_only' || lvl === 'timed_out';
      if (accessFilter === 'read_write') return ['owner', 'admin', 'read_write'].includes(lvl);
      return true;
    });
  }, [evaluatedChannels, channelSearch, accessFilter]);

  const selectedEntry = useMemo(() => {
    if (!evaluatedChannels.length) return null;
    return (
      evaluatedChannels.find((e) => e.dto.id === selectedChannelId) ||
      filteredChannelRows[0] ||
      evaluatedChannels[0]
    );
  }, [evaluatedChannels, filteredChannelRows, selectedChannelId]);

  const activeCascade = selectedEntry?.cascade || null;
  const activeChannelDto = selectedEntry?.dto || null;

  const focusedTrace = useMemo(() => {
    if (!activeCascade) return null;
    return (
      activeCascade.perPermTrace.find((t) => t.key === focusedPermKey) ||
      activeCascade.perPermTrace[0] ||
      null
    );
  }, [activeCascade, focusedPermKey]);

  const goalResult = useMemo(
    () => evaluateDesiredOutcome(activeCascade, desiredGoal),
    [activeCascade, desiredGoal]
  );

  // Ordered role stack for the user (reflecting what-if toggles, with exact Discord tie-breaking)
  const displayRoleStack = useMemo(() => {
    const unionIds = Array.from(new Set([...liveRoleIds, ...activeRoleIds]));
    return unionIds
      .map((id) => roleById.get(id))
      .filter(Boolean)
      .sort(compareRolesDesc);
  }, [liveRoleIds, activeRoleIds, roleById]);

  const activeColoredRoles = useMemo(
    () =>
      activeRoleIds
        .map((id) => roleById.get(id))
        .filter((r) => r && Number(r.color) !== 0)
        .sort(compareRolesDesc),
    [activeRoleIds, roleById]
  );
  const colorWinner = activeColoredRoles[0] || null;
  const shadowedColorIds = new Set(activeColoredRoles.slice(1).map((r) => r.id));

  const availableToAddRoles = useMemo(() => {
    const activeSet = new Set(activeRoleIds);
    return roles.filter((r) => !r.is_everyone && !activeSet.has(r.id));
  }, [roles, activeRoleIds]);

  const toggleSimulatedRole = (roleId) => {
    const current = simulatedRoleIds ?? liveRoleIds;
    if (current.includes(roleId)) {
      setSimulatedRoleIds(current.filter((id) => id !== roleId));
    } else {
      setSimulatedRoleIds([...current, roleId]);
    }
  };

  const handleAddWhatIfRole = () => {
    if (!addRoleId) return;
    const current = simulatedRoleIds ?? liveRoleIds;
    if (!current.includes(addRoleId)) {
      setSimulatedRoleIds([...current, addRoleId]);
    }
    setAddRoleId('');
  };

  const handleIssueAction = (issue, fix) => {
    if (fix.action_kind === 'inspect_user_channel' && (fix.channel_id || issue.channel_id)) {
      setSelectedChannelId(fix.channel_id || issue.channel_id);
      return;
    }
    if (fix.action_kind === 'open_dossier' && profile && canOpenDossier) {
      onOpenDossier?.(profile.id, profile.display_name);
      return;
    }
    if (fix.action_kind === 'open_priorities') {
      onOpenPriorities?.();
      return;
    }
    if (fix.action_kind === 'open_overwrite') {
      onApplyFixAction?.(fix);
    }
  };

  const winnerHex = colorWinner ? roleColorHex(colorWinner.color) : null;

  return (
    <div className="space-y-5">
      {/* Member Search Bar */}
      <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="text-sm font-semibold text-white flex items-center gap-2">
              <UserCircleIcon className="h-4 w-4 text-indigo-400" />
              User Permissions Debugger
            </h2>
            <p className="text-xs text-gray-400 mt-0.5">
              Search any server member (or paste a Discord User ID) to inspect their exact roles,
              conflicting overwrites, per-member channel overrides, timeout status, and full 6-stage
              cascade.
            </p>
          </div>
          <label className="inline-flex items-center gap-2 text-xs text-gray-300 cursor-pointer select-none">
            <input
              type="checkbox"
              checked={includeBots}
              onChange={(e) => setIncludeBots(e.target.checked)}
              className="rounded border-gray-600 bg-gray-900 text-indigo-500 focus:ring-indigo-500"
            />
            Include bots
          </label>
        </div>

        <div className="relative">
          <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" />
          <input
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="Search by display name, @username, or Discord user ID..."
            className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-900 border border-gray-700 text-sm text-white placeholder-gray-500 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent"
          />
        </div>

        {/* Matching Members Strip */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between text-[11px] text-gray-400">
            <span>
              {searching
                ? 'Searching members...'
                : searchResults.length > 0
                ? `Select a member to inspect (${searchResults.length} shown)`
                : 'No matching cached members found'}
            </span>
            {searchQuery.trim() && /^\d{17,20}$/.test(searchQuery.trim()) && (
              <button
                type="button"
                onClick={() => setSelectedUserId(searchQuery.trim())}
                className="text-indigo-300 hover:text-white font-semibold underline"
              >
                Inspect ID {searchQuery.trim()} directly
              </button>
            )}
          </div>
          {searchResults.length > 0 && (
            <div className="flex flex-wrap gap-2 max-h-36 overflow-y-auto pr-1">
              {searchResults.map((m) => {
                const selected = selectedUserId === m.id;
                const hex = roleColorHex(m.top_role_color);
                return (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => setSelectedUserId(m.id)}
                    className={`inline-flex items-center gap-2 px-2.5 py-1.5 rounded-lg border text-left transition ${
                      selected
                        ? 'bg-indigo-600/30 border-indigo-400 text-white'
                        : 'bg-gray-900/90 border-gray-700/80 text-gray-200 hover:border-gray-500'
                    }`}
                  >
                    {m.avatar_url ? (
                      <img
                        src={m.avatar_url}
                        alt=""
                        className="w-5 h-5 rounded-full object-cover shrink-0"
                      />
                    ) : (
                      <UserCircleIcon className="w-5 h-5 text-gray-400 shrink-0" />
                    )}
                    <div className="min-w-0 leading-tight">
                      <div
                        className="text-xs font-semibold truncate max-w-[140px]"
                        style={{ color: hex || '#f3f4f6' }}
                      >
                        {m.display_name}
                      </div>
                      <div className="text-[10px] text-gray-400 truncate max-w-[140px]">
                        @{m.username} · {m.role_ids.length}{' '}
                        {m.role_ids.length === 1 ? 'role' : 'roles'}
                      </div>
                    </div>
                    {m.is_timed_out && (
                      <span
                        title="Currently timed out"
                        className="text-[10px] px-1.5 py-0.5 rounded bg-red-500/20 text-red-200 border border-red-500/40"
                      >
                        ⏳
                      </span>
                    )}
                    {m.is_owner && (
                      <span className="text-[10px] px-1.5 py-0.5 rounded bg-purple-500/20 text-purple-200 border border-purple-500/40">
                        Owner
                      </span>
                    )}
                    {m.is_bot && (
                      <span className="text-[10px] px-1.5 py-0.5 rounded bg-indigo-500/20 text-indigo-200 border border-indigo-500/40">
                        Bot
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Empty / Loading / Error States */}
      {!selectedUserId ? (
        <div className="bg-gray-800/60 border border-gray-700/80 rounded-xl p-10 text-center space-y-2">
          <UserCircleIcon className="h-10 w-10 text-gray-500 mx-auto" />
          <p className="text-sm font-semibold text-gray-200">Pick a member above to debug</p>
          <p className="text-xs text-gray-400 max-w-md mx-auto">
            See every role they hold, check for Allow-vs-Deny clashes, spot hidden per-member
            channel overwrites or active timeouts, and test what-if role changes safely.
          </p>
        </div>
      ) : loadingMember ? (
        <div className="bg-gray-800/70 border border-gray-700 rounded-xl p-10 text-center text-sm text-gray-400">
          Loading live permissions profile for user {selectedUserId}...
        </div>
      ) : memberError ? (
        <div className="bg-red-950/45 border border-red-700/60 rounded-xl p-5 text-sm text-red-200 flex items-center justify-between gap-3">
          <span>{memberError}</span>
          <button
            type="button"
            onClick={() => loadMemberPermissions(selectedUserId)}
            className="px-3 py-1.5 rounded-lg bg-red-600 hover:bg-red-500 text-white text-xs font-semibold shrink-0"
          >
            Retry
          </button>
        </div>
      ) : profile ? (
        <div className="space-y-5">
          {/* User Identity + Role Stack ("What-If") Card */}
          <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4 space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div className="flex items-center gap-3 min-w-0">
                {profile.avatar_url ? (
                  <img
                    src={profile.avatar_url}
                    alt=""
                    className="w-12 h-12 rounded-full border border-gray-600 object-cover shrink-0"
                  />
                ) : (
                  <UserCircleIcon className="w-12 h-12 text-gray-400 shrink-0" />
                )}
                <div className="min-w-0 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3
                      className="text-base font-bold truncate"
                      style={{ color: winnerHex || '#ffffff' }}
                    >
                      {profile.display_name}
                    </h3>
                    <span className="text-xs text-gray-400 font-mono">@{profile.username}</span>
                    {profile.is_guild_owner && (
                      <span className="text-[10px] px-2 py-0.5 rounded-full bg-purple-500/25 border border-purple-400/50 text-purple-100 font-semibold">
                        Server Owner
                      </span>
                    )}
                    {!profile.is_guild_owner && profile.is_administrator && (
                      <span className="text-[10px] px-2 py-0.5 rounded-full bg-purple-500/20 border border-purple-500/40 text-purple-200 font-semibold">
                        Administrator
                      </span>
                    )}
                    {profile.is_timed_out && (
                      <span className="inline-flex items-center gap-1 text-[10px] px-2 py-0.5 rounded-full bg-red-500/20 border border-red-500/45 text-red-200 font-semibold">
                        <ClockIcon className="h-3 w-3" />
                        Timed Out
                      </span>
                    )}
                    {!profile.bot_can_manage_member && !profile.is_bot && (
                      <span className="text-[10px] px-2 py-0.5 rounded-full bg-amber-500/15 border border-amber-500/40 text-amber-200 font-semibold">
                        Above Bot Ceiling
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-[11px] text-gray-400">
                    <span className="font-mono">ID: {profile.id}</span>
                    <span>·</span>
                    <span>
                      {liveRoleIds.length} live {liveRoleIds.length === 1 ? 'role' : 'roles'}
                    </span>
                    {profile.permission_tags?.length > 0 && (
                      <>
                        <span>·</span>
                        <span>Key base perms: {profile.permission_tags.slice(0, 4).join(', ')}</span>
                      </>
                    )}
                  </div>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                {canOpenDossier && !profile.is_bot && (
                  <button
                    type="button"
                    onClick={() => onOpenDossier?.(profile.id, profile.display_name)}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-900 border border-gray-700 text-gray-200 hover:bg-gray-700 hover:text-white"
                  >
                    <IdentificationIcon className="h-4 w-4 text-indigo-400" />
                    Staff Dossier
                  </button>
                )}
                <button
                  type="button"
                  onClick={() =>
                    onInspectInCascade?.({
                      channelId: activeChannelDto?.id,
                      roleIds: activeRoleIds,
                    })
                  }
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-900 border border-indigo-500/45 text-indigo-200 hover:bg-indigo-600/25 hover:text-white"
                >
                  <ArrowsRightLeftIcon className="h-4 w-4" />
                  Open in Role Mix Simulator
                </button>
                <button
                  type="button"
                  onClick={() => loadMemberPermissions(profile.id)}
                  className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-900 border border-gray-700 text-gray-300 hover:text-white"
                  title="Reload live member roles and overwrites"
                >
                  <ArrowPathIcon className="h-3.5 w-3.5" />
                  Reload
                </button>
              </div>
            </div>

            {/* Compact User Access KPI Row */}
            <div className="grid grid-cols-3 sm:grid-cols-6 gap-2 text-center">
              <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-2">
                <div className="text-[10px] text-gray-400">Can View</div>
                <div className="text-base font-bold text-white">{liveCounts.viewable}</div>
              </div>
              <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-2">
                <div className="text-[10px] text-gray-400">Chat / Voice</div>
                <div className="text-base font-bold text-emerald-300">{liveCounts.writable}</div>
              </div>
              <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-2">
                <div className="text-[10px] text-gray-400">Read-Only</div>
                <div className="text-base font-bold text-amber-300">{liveCounts.readOnly}</div>
              </div>
              <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-2">
                <div className="text-[10px] text-gray-400">Hidden</div>
                <div className="text-base font-bold text-gray-400">{liveCounts.hidden}</div>
              </div>
              <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-2">
                <div className="text-[10px] text-gray-400">User Overwrites</div>
                <div
                  className={`text-base font-bold ${
                    liveCounts.memberOw > 0 ? 'text-amber-300' : 'text-gray-400'
                  }`}
                >
                  {liveCounts.memberOw}
                </div>
              </div>
              <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-2">
                <div className="text-[10px] text-gray-400">Role Clashes</div>
                <div
                  className={`text-base font-bold ${
                    liveCounts.clashes > 0 ? 'text-red-300' : 'text-emerald-300'
                  }`}
                >
                  {liveCounts.clashes}
                </div>
              </div>
            </div>

            {/* Interactive Role Stack ("What-If Debugger") */}
            <div className="pt-3 border-t border-gray-700/70 space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="text-xs font-semibold text-gray-200">
                  Member&apos;s Role Stack{' '}
                  <span className="font-normal text-gray-400">
                    (click any role to test &ldquo;what if removed?&rdquo; — read-only preview)
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {profile.is_timed_out && (
                    <label className="inline-flex items-center gap-1.5 text-xs text-amber-200 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={simulateIgnoreTimeout}
                        onChange={(e) => setSimulateIgnoreTimeout(e.target.checked)}
                        className="rounded border-gray-600 bg-gray-900 text-indigo-500"
                      />
                      Preview without timeout
                    </label>
                  )}
                  {isSimulating && (
                    <button
                      type="button"
                      onClick={() => {
                        setSimulatedRoleIds(null);
                        setSimulateIgnoreTimeout(false);
                      }}
                      className="px-2.5 py-1 rounded-lg text-xs font-semibold bg-indigo-600/30 border border-indigo-400/60 text-indigo-100 hover:bg-indigo-600/45"
                    >
                      Reset to Live Roles
                    </button>
                  )}
                </div>
              </div>

              {isSimulating && (
                <div className="rounded-lg bg-indigo-950/50 border border-indigo-500/45 px-3 py-2 text-xs text-indigo-200">
                  <strong>What-If Preview Active:</strong> Channel access and cascade below reflect
                  your temporary role toggles. Nothing has been changed in Discord.
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                {displayRoleStack.length === 0 ? (
                  <span className="text-xs text-gray-500 italic">
                    No assigned roles (only @everyone applies)
                  </span>
                ) : (
                  displayRoleStack.map((role) => {
                    const isActive = activeRoleIds.includes(role.id);
                    const isLive = liveRoleIds.includes(role.id);
                    const hex = roleColorHex(role.color);
                    const isColorWin = isActive && colorWinner?.id === role.id;
                    const isShadowed = isActive && shadowedColorIds.has(role.id);
                    return (
                      <button
                        key={role.id}
                        type="button"
                        onClick={() => toggleSimulatedRole(role.id)}
                        title={
                          isActive
                            ? `Position #${role.position} · Click to preview removing @${role.name}`
                            : `Removed in preview · Click to restore @${role.name}`
                        }
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs border transition ${
                          isActive
                            ? isLive
                              ? 'bg-gray-900 border-gray-600 text-white hover:border-indigo-400'
                              : 'bg-indigo-600/25 border-indigo-400/70 text-indigo-100'
                            : 'bg-gray-950/60 border-gray-800 text-gray-500 line-through hover:text-gray-300'
                        }`}
                      >
                        <span
                          className="w-2.5 h-2.5 rounded-full shrink-0 border border-white/20"
                          style={{ backgroundColor: hex || '#6b7280' }}
                        />
                        <span>@{role.name}</span>
                        <span className="text-[10px] font-mono text-gray-400">#{role.position}</span>
                        {!isLive && isActive && (
                          <span className="text-[9px] px-1 rounded bg-indigo-500/30 text-indigo-200">
                            +test
                          </span>
                        )}
                        {isColorWin && (
                          <span
                            title="Wins username color"
                            className="text-[9px] px-1 rounded bg-emerald-500/20 text-emerald-200"
                          >
                            🎨
                          </span>
                        )}
                        {isShadowed && (
                          <span
                            title="Username display color is overridden by a higher colored role — channel permissions are unaffected"
                            className="text-[9px] px-1 rounded bg-amber-500/20 text-amber-200"
                          >
                            color shadowed
                          </span>
                        )}
                      </button>
                    );
                  })
                )}

                {/* Add Role to What-If */}
                {availableToAddRoles.length > 0 && (
                  <div className="inline-flex items-center gap-1 ml-1">
                    <select
                      aria-label="Test adding a role"
                      value={addRoleId}
                      onChange={(e) => setAddRoleId(e.target.value)}
                      className="rounded-lg bg-gray-900 border border-gray-700 text-xs text-gray-200 px-2 py-1 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent max-w-[165px]"
                    >
                      <option value="">+ Test adding role...</option>
                      {availableToAddRoles.map((r) => (
                        <option key={r.id} value={r.id}>
                          @{r.name} (#{r.position})
                        </option>
                      ))}
                    </select>
                    {addRoleId && (
                      <button
                        type="button"
                        onClick={handleAddWhatIfRole}
                        className="p-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white"
                        title="Add role to what-if preview"
                      >
                        <PlusIcon className="h-3.5 w-3.5" />
                      </button>
                    )}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* User-Specific Findings & Conflict Diagnostics */}
          <div className="bg-gray-800/70 border border-gray-700 rounded-xl p-4 space-y-3">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-300 flex items-center gap-1.5">
                <ShieldExclamationIcon className="h-4 w-4 text-indigo-400" />
                User Permission Findings ({memberData.issues?.length || 0})
              </h3>
              {isSimulating && (
                <span className="text-[11px] text-gray-400">
                  Showing live server findings (reload after Discord edits)
                </span>
              )}
            </div>

            {!memberData.issues || memberData.issues.length === 0 ? (
              <div className="rounded-lg bg-emerald-950/30 border border-emerald-600/40 px-4 py-3 text-xs text-emerald-200 flex items-center gap-2">
                <CheckCircleIcon className="h-4 w-4 text-emerald-400 shrink-0" />
                <span>
                  No conflicting roles, direct member overrides, or timeout blocks detected for{' '}
                  <strong>{profile.display_name}</strong>.
                </span>
              </div>
            ) : (
              <div className="space-y-2.5 max-h-72 overflow-y-auto pr-1">
                {memberData.issues.map((issue) => {
                  const isErr = issue.severity === 'error';
                  const isWarn = issue.severity === 'warning';
                  const Icon = isErr
                    ? ExclamationCircleIcon
                    : isWarn
                    ? ExclamationTriangleIcon
                    : InformationCircleIcon;
                  return (
                    <div
                      key={issue.id}
                      className={`rounded-lg border p-3 space-y-2 ${
                        isErr
                          ? 'bg-red-950/30 border-red-500/45'
                          : isWarn
                          ? 'bg-amber-950/25 border-amber-500/40'
                          : 'bg-gray-900/90 border-gray-700'
                      }`}
                    >
                      <div className="flex items-start gap-2">
                        <Icon
                          className={`h-4 w-4 shrink-0 mt-0.5 ${
                            isErr
                              ? 'text-red-400'
                              : isWarn
                              ? 'text-amber-400'
                              : 'text-sky-400'
                          }`}
                        />
                        <div className="min-w-0 flex-1 space-y-0.5">
                          <p className="text-xs font-semibold text-white">{issue.title}</p>
                          <p className="text-xs text-gray-300">{issue.summary}</p>
                        </div>
                      </div>
                      {issue.fixes?.length > 0 && (
                        <div className="flex flex-wrap items-center gap-2 pl-6">
                          {issue.fixes
                            .filter((fix) => fix.action_kind !== 'open_dossier' || canOpenDossier)
                            .map((fix, idx) => (
                            <button
                              key={idx}
                              type="button"
                              onClick={() => handleIssueAction(issue, fix)}
                              title={fix.detail}
                              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-semibold transition ${
                                fix.action_kind === 'open_overwrite'
                                  ? 'bg-indigo-600 hover:bg-indigo-500 text-white'
                                  : 'bg-gray-800 border border-gray-600 text-gray-200 hover:bg-gray-700 hover:text-white'
                              }`}
                            >
                              {fix.action_kind === 'open_overwrite' && (
                                <WrenchScrewdriverIcon className="h-3.5 w-3.5" />
                              )}
                              {fix.action_kind === 'open_priorities' && (
                                <BarsArrowUpIcon className="h-3.5 w-3.5" />
                              )}
                              {fix.action_kind === 'open_overwrite' && !actorCanEdit
                                ? `Inspect (${fix.label})`
                                : fix.label}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>

          {/* Split View: Per-Channel Access Map + 6-Stage Selected Channel Cascade */}
          <div className="grid grid-cols-1 xl:grid-cols-12 gap-5 items-start">
            {/* Left 5 cols: Channel Access List */}
            <div className="xl:col-span-5 bg-gray-900 border border-gray-700 rounded-xl overflow-hidden flex flex-col">
              <div className="p-3 bg-gray-800/90 border-b border-gray-700 space-y-2.5">
                <div className="relative">
                  <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                  <input
                    type="text"
                    value={channelSearch}
                    onChange={(e) => setChannelSearch(e.target.value)}
                    placeholder="Filter channels..."
                    className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-gray-900 border border-gray-700 text-xs text-white placeholder-gray-500 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>
                <div className="flex flex-wrap gap-1">
                  {ACCESS_FILTERS.map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      onClick={() => setAccessFilter(opt.id)}
                      className={`px-2 py-1 rounded-md text-[11px] font-medium border transition ${
                        accessFilter === opt.id
                          ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                          : 'bg-gray-900 text-gray-400 border-gray-700 hover:text-white'
                      }`}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="divide-y divide-gray-800/80 max-h-[600px] overflow-y-auto">
                {filteredChannelRows.length === 0 ? (
                  <div className="p-6 text-center text-xs text-gray-500">
                    No channels match this filter.
                  </div>
                ) : (
                  filteredChannelRows.map(({ dto, cascade }) => {
                    const lvl = cascade?.summary.level || dto.level;
                    const pill = levelPill(lvl, dto.kind);
                    const isSelected = activeChannelDto?.id === dto.id;
                    const hasClash = (cascade?.stages.roleAllows.overriddenCount || 0) > 0;
                    return (
                      <button
                        key={dto.id}
                        type="button"
                        onClick={() => setSelectedChannelId(dto.id)}
                        className={`w-full text-left px-3.5 py-2.5 flex items-center justify-between gap-2 transition ${
                          isSelected
                            ? 'bg-indigo-600/20 border-l-2 border-l-indigo-400'
                            : 'hover:bg-gray-800/60'
                        }`}
                      >
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            <span className="text-gray-400 text-xs shrink-0">
                              {channelKindIcon(dto.kind)}
                            </span>
                            <span className="text-xs font-medium text-gray-100 truncate">
                              {dto.name}
                            </span>
                          </div>
                          {dto.parent_name && (
                            <div className="text-[10px] text-gray-500 truncate pl-4">
                              {dto.parent_name}
                            </div>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5 shrink-0">
                          {dto.has_member_overwrite && (
                            <span
                              title="Direct per-member overwrite on this channel"
                              className="text-[10px] px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-200 border border-amber-500/40 font-semibold"
                            >
                              User OW
                            </span>
                          )}
                          {hasClash && (
                            <span
                              title="Conflicting role Allow overrode role Deny"
                              className="text-[10px] px-1.5 py-0.5 rounded bg-red-500/20 text-red-200 border border-red-500/40 font-semibold"
                            >
                              ⚡ Clash
                            </span>
                          )}
                          <span
                            className={`text-[10px] px-2 py-0.5 rounded border font-semibold ${pill.cls}`}
                          >
                            {pill.text}
                          </span>
                        </div>
                      </button>
                    );
                  })
                )}
              </div>
            </div>

            {/* Right 7 cols: 6-Stage User Cascade Breakdown for Selected Channel */}
            <div className="xl:col-span-7 space-y-4">
              {activeCascade && activeChannelDto ? (
                <>
                  {/* Selected Channel Header + Desired Outcome Verifier */}
                  <div className="bg-gray-900 border border-gray-700 rounded-xl p-4 space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <div className="flex items-center gap-2">
                          <span className="text-sm font-bold text-white">
                            {channelKindIcon(activeChannelDto.kind)} {activeChannelDto.name}
                          </span>
                          {activeChannelDto.parent_name && (
                            <span className="text-xs text-gray-400">
                              in 📁 {activeChannelDto.parent_name}
                            </span>
                          )}
                          {activeChannelDto.synced_with_parent === false && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-300 border border-amber-500/35">
                              Custom (unsynced)
                            </span>
                          )}
                        </div>
                        <p className="text-[11px] text-gray-400 mt-0.5">
                          Exact 6-stage Discord evaluation for{' '}
                          <strong>{profile.display_name}</strong> in this channel
                        </p>
                      </div>
                      <span
                        className={`text-xs px-2.5 py-1 rounded-lg border font-semibold ${
                          levelPill(activeCascade.summary.level, activeChannelDto.kind).cls
                        }`}
                      >
                        {levelPill(activeCascade.summary.level, activeChannelDto.kind).text}
                      </span>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5 pt-2 border-t border-gray-800">
                      <span className="text-xs text-gray-400 mr-1">Verify goal:</span>
                      {DESIRED_GOALS.map((g) => (
                        <button
                          key={g.id}
                          type="button"
                          onClick={() => setDesiredGoal(g.id)}
                          className={`px-2 py-1 rounded-md text-xs font-medium border transition ${
                            desiredGoal === g.id
                              ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/60'
                              : 'bg-gray-950 text-gray-400 border-gray-700 hover:text-white'
                          }`}
                        >
                          {g.label}
                        </button>
                      ))}
                    </div>

                    {goalResult && (
                      <div
                        className={`rounded-lg border p-3 space-y-2 text-xs ${
                          goalResult.matches
                            ? 'bg-emerald-950/35 border-emerald-600/50 text-emerald-100'
                            : 'bg-red-950/40 border-red-600/60 text-red-100'
                        }`}
                      >
                        <div className="flex items-start gap-2">
                          {goalResult.matches ? (
                            <CheckCircleIcon className="h-4 w-4 text-emerald-400 shrink-0 mt-0.5" />
                          ) : (
                            <XCircleIcon className="h-4 w-4 text-red-400 shrink-0 mt-0.5" />
                          )}
                          <div>
                            <p className="font-semibold">{goalResult.headline}</p>
                            <p className="opacity-90 mt-0.5">{goalResult.diagnosis}</p>
                          </div>
                        </div>
                        {goalResult.fixes.length > 0 && (
                          <div className="flex flex-wrap gap-2 pl-6">
                            {goalResult.fixes
                              .filter((fix) => fix.action_kind !== 'open_dossier' || canOpenDossier)
                              .map((fix, idx) => (
                                <button
                                  key={idx}
                                  type="button"
                                  disabled={fix.action_kind === 'discord_manual'}
                                  onClick={() =>
                                    fix.action_kind === 'open_dossier'
                                      ? onOpenDossier?.(profile.id, profile.display_name)
                                      : onApplyFixAction?.(fix)
                                  }
                                  title={fix.detail}
                                  className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-[11px] font-semibold bg-gray-900 border border-red-400/50 text-white hover:bg-gray-800 disabled:opacity-65 disabled:cursor-default"
                                >
                                  <WrenchScrewdriverIcon className="h-3 w-3 text-amber-300" />
                                  {fix.label}
                                </button>
                              ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>

                  {/* 6-Stage Compact Visual Flow for Focused Permission */}
                  {focusedTrace && (
                    <div className="bg-gray-900 border border-gray-700 rounded-xl p-4 space-y-2">
                      <div className="flex flex-wrap items-center justify-between gap-2 pb-1">
                        <span className="text-xs font-semibold uppercase tracking-wider text-gray-400">
                          6-Stage Trace for: <strong className="text-indigo-200">{focusedTrace.label}</strong>
                        </span>
                        <span className="text-[11px] text-gray-300">
                          Decided by: <strong className="text-white">{focusedTrace.decidingFactor}</strong>
                        </span>
                      </div>

                      {[
                        {
                          num: '1',
                          title: 'Base Server Permissions (Union)',
                          detail: activeCascade.adminBypass
                            ? activeCascade.isGuildOwner
                              ? 'Server Owner bypass — skips Stages 2–6'
                              : `Administrator on @${activeCascade.adminRoles[0]?.name} — skips Stages 2–6`
                            : focusedTrace.baseSources.length > 0
                            ? `Granted by ${focusedTrace.baseSources
                                .map((r) => (r.is_everyone ? '@everyone' : `@${r.name}`))
                                .join(', ')}`
                            : 'Not granted by @everyone or any held role',
                          badge: (
                            <StageChip
                              active={focusedTrace.baseOn}
                              adminBypass={activeCascade.adminBypass}
                            />
                          ),
                          highlight: activeCascade.adminBypass ? 'border-purple-500/50 bg-purple-950/20' : '',
                        },
                        {
                          num: '2',
                          title: '@everyone Channel Overwrite',
                          detail: focusedTrace.evAllow
                            ? 'Explicit Allow on @everyone'
                            : focusedTrace.evDeny
                            ? 'Explicit Deny on @everyone'
                            : 'Inherit (no change)',
                          badge: (
                            <StageChip
                              active={focusedTrace.afterEvOn}
                              adminBypass={activeCascade.adminBypass}
                            />
                          ),
                        },
                        {
                          num: '3',
                          title: "User's Roles — Combined Denies",
                          detail:
                            focusedTrace.denyRoles.length > 0
                              ? `Explicitly DENIED by ${focusedTrace.denyRoles
                                  .map((r) => `@${r.name}`)
                                  .join(', ')}`
                              : 'No held role denies this permission here',
                          badge: (
                            <StageChip
                              active={focusedTrace.afterDenyOn}
                              adminBypass={activeCascade.adminBypass}
                            />
                          ),
                        },
                        {
                          num: '4',
                          title: "User's Roles — Combined Allows (Beats Stage 3)",
                          detail:
                            focusedTrace.allowRoles.length > 0
                              ? focusedTrace.overriddenDeny
                                ? `Explicit Allow on ${focusedTrace.allowRoles
                                    .map((r) => `@${r.name}`)
                                    .join(', ')} OVERRODE Deny from ${focusedTrace.denyRoles
                                    .map((r) => `@${r.name}`)
                                    .join(', ')}!`
                                : `Explicitly ALLOWED by ${focusedTrace.allowRoles
                                    .map((r) => `@${r.name}`)
                                    .join(', ')}`
                              : 'No held role allows this permission here',
                          badge: (
                            <StageChip
                              active={focusedTrace.afterAllowOn}
                              overridden={focusedTrace.overriddenDeny}
                              adminBypass={activeCascade.adminBypass}
                            />
                          ),
                          highlight: focusedTrace.overriddenDeny
                            ? 'border-red-500/60 bg-red-950/25'
                            : '',
                        },
                        {
                          num: '5',
                          title: 'Direct Per-Member Overwrite (Beats All Roles)',
                          detail: focusedTrace.memPermAllow
                            ? `Direct user overwrite ALLOWS ${focusedTrace.label} for ${profile.display_name}`
                            : focusedTrace.memPermDeny
                            ? `Direct user overwrite DENIES ${focusedTrace.label} for ${profile.display_name}`
                            : activeCascade.stages.memberOverwrite.hasOverwrite
                            ? 'User has a direct overwrite here, but this permission is Inherit'
                            : 'No direct per-member overwrite on this channel',
                          badge: (
                            <StageChip
                              active={focusedTrace.afterMemberOn}
                              adminBypass={activeCascade.adminBypass}
                            />
                          ),
                          highlight:
                            focusedTrace.memPermAllow || focusedTrace.memPermDeny
                              ? 'border-amber-500/55 bg-amber-950/20'
                              : '',
                        },
                        {
                          num: '6',
                          title: 'Active Timeout & Implicit Prerequisites (Final)',
                          detail: focusedTrace.blockedByTimeout
                            ? 'Stripped because this user has an active Discord Timeout'
                            : focusedTrace.prereqBlock
                            ? focusedTrace.prereqBlock.reason
                            : focusedTrace.finalGranted
                            ? 'Granted and active'
                            : 'Not active',
                          badge: (
                            <StageChip
                              active={focusedTrace.finalGranted}
                              timedOut={focusedTrace.blockedByTimeout}
                              blocked={Boolean(focusedTrace.prereqBlock)}
                              adminBypass={activeCascade.adminBypass}
                            />
                          ),
                          highlight: 'border-indigo-500/50 bg-indigo-950/15',
                        },
                      ].map((stage, idx, arr) => (
                        <React.Fragment key={stage.num}>
                          <div
                            className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-2 text-xs ${
                              stage.highlight || 'border-gray-800 bg-gray-950/60'
                            }`}
                          >
                            <div className="flex items-start gap-2.5 min-w-0 flex-1">
                              <span className="w-5 h-5 rounded-full bg-gray-800 border border-gray-600 text-[10px] font-bold text-gray-200 flex items-center justify-center shrink-0 mt-0.5">
                                {stage.num}
                              </span>
                              <div className="min-w-0">
                                <div className="font-semibold text-gray-100">{stage.title}</div>
                                <div className="text-[11px] text-gray-400">{stage.detail}</div>
                              </div>
                            </div>
                            <div className="shrink-0">{stage.badge}</div>
                          </div>
                          {idx < arr.length - 1 && (
                            <div className="flex justify-center">
                              <ArrowDownIcon className="h-3 w-3 text-gray-600" />
                            </div>
                          )}
                        </React.Fragment>
                      ))}
                    </div>
                  )}

                  {/* Per-Permission Trace Table (click any row to spotlight in the 6 stages above) */}
                  <div className="bg-gray-900 border border-gray-700 rounded-xl overflow-hidden">
                    <div className="px-4 py-2.5 bg-gray-800/90 border-b border-gray-700 flex items-center justify-between">
                      <span className="text-xs font-semibold uppercase tracking-wider text-gray-300">
                        All Permissions in #{activeChannelDto.name}
                      </span>
                      <span className="text-[11px] text-gray-400">Click any row to trace</span>
                    </div>
                    <div className="overflow-x-auto">
                      <table className="w-full text-left border-collapse text-xs">
                        <thead>
                          <tr className="bg-gray-800/60 border-b border-gray-800 text-[10px] uppercase tracking-wider text-gray-400">
                            <th className="px-3 py-2">Permission</th>
                            <th className="px-2 py-2 text-center">1.Base</th>
                            <th className="px-2 py-2 text-center">2.@ev</th>
                            <th className="px-2 py-2 text-center">3.Deny</th>
                            <th className="px-2 py-2 text-center">4.Allow</th>
                            <th className="px-2 py-2 text-center">5.User</th>
                            <th className="px-2 py-2 text-center">Final</th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-gray-800/80">
                          {activeCascade.perPermTrace.map((t) => {
                            const isFocused = focusedTrace?.key === t.key;
                            return (
                              <tr
                                key={t.key}
                                tabIndex={0}
                                onClick={() => setFocusedPermKey(t.key)}
                                onKeyDown={(e) => {
                                  if (e.key === 'Enter' || e.key === ' ') {
                                    e.preventDefault();
                                    setFocusedPermKey(t.key);
                                  }
                                }}
                                className={`cursor-pointer transition focus:outline-none focus:ring-2 focus:ring-inset focus:ring-indigo-400 ${
                                  isFocused
                                    ? 'bg-indigo-600/20'
                                    : t.overriddenDeny
                                    ? 'bg-red-950/20 hover:bg-red-950/35'
                                    : 'hover:bg-gray-800/50'
                                }`}
                              >
                                <td className="px-3 py-2 font-medium text-gray-100">
                                  {t.label}
                                  {t.overriddenDeny && (
                                    <span className="ml-1 text-red-300 font-bold" title="Allow overrode Deny">
                                      ⚡
                                    </span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center">
                                  <span className={t.baseOn ? 'text-emerald-400' : 'text-gray-600'}>
                                    {t.baseOn ? '✓' : '·'}
                                  </span>
                                </td>
                                <td className="px-2 py-2 text-center">
                                  {t.evAllow ? (
                                    <span className="text-emerald-400 font-bold">+✓</span>
                                  ) : t.evDeny ? (
                                    <span className="text-red-400 font-bold">-✕</span>
                                  ) : (
                                    <span className="text-gray-600">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center">
                                  {t.denyRoles.length > 0 ? (
                                    <span className="text-red-400 font-bold">-✕</span>
                                  ) : (
                                    <span className="text-gray-600">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center">
                                  {t.allowRoles.length > 0 ? (
                                    <span
                                      className={
                                        t.overriddenDeny
                                          ? 'text-amber-300 font-bold'
                                          : 'text-emerald-400 font-bold'
                                      }
                                    >
                                      +✓
                                    </span>
                                  ) : (
                                    <span className="text-gray-600">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center">
                                  {t.memPermAllow ? (
                                    <span className="text-emerald-300 font-bold">+✓</span>
                                  ) : t.memPermDeny ? (
                                    <span className="text-red-300 font-bold">-✕</span>
                                  ) : (
                                    <span className="text-gray-600">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center">
                                  <StageChip
                                    active={t.finalGranted}
                                    timedOut={t.blockedByTimeout}
                                    blocked={Boolean(t.prereqBlock)}
                                    adminBypass={activeCascade.adminBypass}
                                  />
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  </div>
                </>
              ) : (
                <div className="bg-gray-900 border border-gray-700 rounded-xl p-8 text-center text-xs text-gray-400">
                  Select a channel on the left to inspect its 6-stage permission cascade.
                </div>
              )}
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
