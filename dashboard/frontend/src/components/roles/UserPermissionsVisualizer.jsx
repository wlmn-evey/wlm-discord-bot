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
      cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  if (level === 'admin') {
    return {
      text: 'Admin',
      cls: 'bg-accent-soft text-accent-ink border-accent-border',
    };
  }
  if (level === 'timed_out') {
    return {
      text: '⏳ Timed Out',
      cls: 'bg-clay-bg text-clay-ink border-clay-border',
    };
  }
  if (level === 'read_write') {
    return {
      text: isVoice ? '✓ Voice' : '✓ Chat',
      cls: 'bg-sage-bg text-sage-ink border-sage-border',
    };
  }
  if (level === 'read_only') {
    return {
      text: isVoice ? '🎧 Listen' : '👁 Read',
      cls: 'bg-ochre-bg text-ochre-ink border-ochre-border',
    };
  }
  return {
    text: '✕ Hidden',
    cls: 'bg-inset text-ink-muted border-line',
  };
}

function StageChip({ active, blocked, timedOut, overridden, adminBypass }) {
  if (adminBypass) {
    return (
      <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-accent-soft text-accent-ink border border-accent-border">
        Bypass
      </span>
    );
  }
  if (timedOut) {
    return (
      <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
        ⏳ Timeout
      </span>
    );
  }
  if (blocked) {
    return (
      <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border line-through">
        Blocked
      </span>
    );
  }
  if (overridden) {
    return (
      <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-clay-bg text-clay-ink border border-clay-border">
        ⚡ Allow Won
      </span>
    );
  }
  if (active) {
    return (
      <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-semibold bg-sage-bg text-sage-ink border border-sage-border">
        ✓ ON
      </span>
    );
  }
  return (
    <span className="px-1.5 py-0.5 rounded font-mono text-[10px] font-medium bg-inset text-ink-muted border border-line">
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
      {/* Member Search Ledger */}
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-4 sm:px-5 py-4 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="font-display text-base font-bold text-ink flex items-center gap-2">
                <UserCircleIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                User Permissions Debugger
              </h2>
              <p className="text-xs text-ink-secondary mt-0.5">
                Search any server member (or paste a Discord User ID) to inspect their exact roles,
                conflicting overwrites, per-member channel overrides, timeout status, and full
                6-stage cascade.
              </p>
            </div>
            <label className="inline-flex items-center gap-2 text-xs text-ink-secondary cursor-pointer select-none">
              <input
                type="checkbox"
                checked={includeBots}
                onChange={(e) => setIncludeBots(e.target.checked)}
                className="rounded border-line-strong bg-card accent-accent"
              />
              Include bots
            </label>
          </div>

          <div className="relative">
            <MagnifyingGlassIcon
              className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
              aria-hidden="true"
            />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              aria-label="Search server member by display name, username, or Discord user ID"
              placeholder="Search by display name, @username, or Discord user ID..."
              className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line-strong text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
        </div>

        {/* Matching Members Strip */}
        <div className="bg-inset/40 px-4 sm:px-5 py-3 space-y-2">
          <div className="flex items-center justify-between text-[11px] text-ink-muted">
            <span className="font-mono tabular-nums">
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
                className="font-mono text-accent-ink hover:underline font-semibold"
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
                    className={`wlm-pressable inline-flex items-center gap-2 px-2.5 py-1.5 rounded-lg border text-left transition-colors ${
                      selected
                        ? 'bg-accent-soft border-accent-border text-ink'
                        : 'bg-card border-line text-ink hover:bg-hover'
                    }`}
                  >
                    {m.avatar_url ? (
                      <img
                        src={m.avatar_url}
                        alt=""
                        className="w-5 h-5 rounded-full border border-line object-cover shrink-0"
                      />
                    ) : (
                      <UserCircleIcon
                        className="w-5 h-5 text-ink-muted shrink-0"
                        aria-hidden="true"
                      />
                    )}
                    <div className="min-w-0 leading-tight">
                      <div className="flex items-center gap-1.5">
                        {hex && (
                          <span
                            className="w-2 h-2 rounded-full shrink-0 border border-line-strong"
                            style={{ backgroundColor: hex }}
                          />
                        )}
                        <span className="text-xs font-semibold text-ink truncate max-w-[140px]">
                          {m.display_name}
                        </span>
                      </div>
                      <div className="font-mono tabular-nums text-[10px] text-ink-muted truncate max-w-[140px]">
                        @{m.username} · {m.role_ids.length}{' '}
                        {m.role_ids.length === 1 ? 'role' : 'roles'}
                      </div>
                    </div>
                    {m.is_timed_out && (
                      <span
                        title="Currently timed out"
                        className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border"
                      >
                        ⏳
                      </span>
                    )}
                    {m.is_owner && (
                      <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                        Owner
                      </span>
                    )}
                    {m.is_bot && (
                      <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-sky-bg text-sky-ink border border-sky-border font-semibold">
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
        <div className="wlm-ledger rounded-xl p-10 text-center space-y-2">
          <UserCircleIcon className="h-10 w-10 text-ink-muted mx-auto" aria-hidden="true" />
          <p className="font-display text-sm font-bold text-ink">Pick a member above to debug</p>
          <p className="text-xs text-ink-secondary max-w-md mx-auto">
            See every role they hold, check for Allow-vs-Deny clashes, spot hidden per-member
            channel overwrites or active timeouts, and test what-if role changes safely.
          </p>
        </div>
      ) : loadingMember ? (
        <div className="wlm-ledger rounded-xl p-10 text-center text-sm text-ink-muted">
          Loading live permissions profile for user{' '}
          <span className="font-mono tabular-nums text-ink">{selectedUserId}</span>...
        </div>
      ) : memberError ? (
        <div className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex items-center justify-between gap-3">
          <span>{memberError}</span>
          <button
            type="button"
            onClick={() => loadMemberPermissions(selectedUserId)}
            className="wlm-pressable px-3 py-1.5 rounded-lg bg-clay-fill hover:opacity-90 text-on-accent text-xs font-semibold shrink-0"
          >
            Retry
          </button>
        </div>
      ) : profile ? (
        <div className="space-y-5">
          {/* User Identity + Telemetry Strip + Role Stack ("What-If") Ledger */}
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <div className="bg-card px-4 sm:px-5 py-4 flex flex-wrap items-start justify-between gap-4">
              <div className="flex items-center gap-3 min-w-0">
                {profile.avatar_url ? (
                  <img
                    src={profile.avatar_url}
                    alt=""
                    className="w-12 h-12 rounded-full border border-line object-cover shrink-0"
                  />
                ) : (
                  <UserCircleIcon
                    className="w-12 h-12 text-ink-muted shrink-0"
                    aria-hidden="true"
                  />
                )}
                <div className="min-w-0 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    {winnerHex && (
                      <span
                        className="w-3 h-3 rounded-full shrink-0 border border-line-strong"
                        style={{ backgroundColor: winnerHex }}
                        title={`Display color: ${winnerHex}`}
                      />
                    )}
                    <h3 className="font-display text-base font-bold text-ink truncate">
                      {profile.display_name}
                    </h3>
                    <span className="text-xs text-ink-muted font-mono">@{profile.username}</span>
                    {profile.is_guild_owner && (
                      <span className="font-mono text-[10px] px-2 py-0.5 rounded-full bg-ochre-bg border border-ochre-border text-ochre-ink font-semibold">
                        Server Owner
                      </span>
                    )}
                    {!profile.is_guild_owner && profile.is_administrator && (
                      <span className="font-mono text-[10px] px-2 py-0.5 rounded-full bg-accent-soft border border-accent-border text-accent-ink font-semibold">
                        Administrator
                      </span>
                    )}
                    {profile.is_timed_out && (
                      <span className="inline-flex items-center gap-1 font-mono text-[10px] px-2 py-0.5 rounded-full bg-clay-bg border border-clay-border text-clay-ink font-semibold">
                        <ClockIcon className="h-3 w-3" aria-hidden="true" />
                        Timed Out
                      </span>
                    )}
                    {!profile.bot_can_manage_member && !profile.is_bot && (
                      <span className="font-mono text-[10px] px-2 py-0.5 rounded-full bg-ochre-bg border border-ochre-border text-ochre-ink font-semibold">
                        Above Bot Ceiling
                      </span>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-[11px] text-ink-muted">
                    <span className="font-mono tabular-nums">ID: {profile.id}</span>
                    <span>·</span>
                    <span className="font-mono tabular-nums">
                      {liveRoleIds.length} live {liveRoleIds.length === 1 ? 'role' : 'roles'}
                    </span>
                    {winnerHex && (
                      <>
                        <span>·</span>
                        <span className="font-mono tabular-nums">Color {winnerHex}</span>
                      </>
                    )}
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
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas border border-line-strong text-ink hover:bg-hover"
                  >
                    <IdentificationIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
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
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card border border-accent-border text-accent-ink hover:bg-accent-soft"
                >
                  <ArrowsRightLeftIcon className="h-4 w-4" aria-hidden="true" />
                  Open in Role Mix Simulator
                </button>
                <button
                  type="button"
                  onClick={() => loadMemberPermissions(profile.id)}
                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas border border-line-strong text-ink-secondary hover:bg-hover hover:text-ink"
                  title="Reload live member roles and overwrites"
                >
                  <ArrowPathIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Reload
                </button>
              </div>
            </div>

            {/* Hairline User Access Telemetry Strip */}
            <div className="grid grid-cols-2 sm:grid-cols-6 divide-y sm:divide-y-0 divide-x divide-line bg-inset/30">
              <div className="px-3.5 py-3 text-center">
                <div className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  Can View
                </div>
                <div className="font-mono text-lg font-bold text-ink tabular-nums mt-0.5">
                  {liveCounts.viewable}
                </div>
              </div>
              <div className="px-3.5 py-3 text-center">
                <div className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  Chat / Voice
                </div>
                <div className="font-mono text-lg font-bold text-sage-ink tabular-nums mt-0.5">
                  {liveCounts.writable}
                </div>
              </div>
              <div className="px-3.5 py-3 text-center">
                <div className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  Read-Only
                </div>
                <div className="font-mono text-lg font-bold text-ochre-ink tabular-nums mt-0.5">
                  {liveCounts.readOnly}
                </div>
              </div>
              <div className="px-3.5 py-3 text-center">
                <div className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  Hidden
                </div>
                <div className="font-mono text-lg font-bold text-ink-muted tabular-nums mt-0.5">
                  {liveCounts.hidden}
                </div>
              </div>
              <div className="px-3.5 py-3 text-center">
                <div className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  User Overwrites
                </div>
                <div
                  className={`font-mono text-lg font-bold tabular-nums mt-0.5 ${
                    liveCounts.memberOw > 0 ? 'text-ochre-ink' : 'text-ink-muted'
                  }`}
                >
                  {liveCounts.memberOw}
                </div>
              </div>
              <div className="px-3.5 py-3 text-center">
                <div className="font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                  Role Clashes
                </div>
                <div
                  className={`font-mono text-lg font-bold tabular-nums mt-0.5 ${
                    liveCounts.clashes > 0 ? 'text-clay-ink' : 'text-sage-ink'
                  }`}
                >
                  {liveCounts.clashes}
                </div>
              </div>
            </div>

            {/* Interactive Role Stack ("What-If Debugger") */}
            <div className="bg-card px-4 sm:px-5 py-4 space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="text-xs font-semibold text-ink">
                  Member&apos;s Role Stack{' '}
                  <span className="font-normal text-ink-muted">
                    (click any role to test &ldquo;what if removed?&rdquo;, read-only preview)
                  </span>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {profile.is_timed_out && (
                    <label className="inline-flex items-center gap-1.5 text-xs text-ochre-ink font-medium cursor-pointer">
                      <input
                        type="checkbox"
                        checked={simulateIgnoreTimeout}
                        onChange={(e) => setSimulateIgnoreTimeout(e.target.checked)}
                        className="rounded border-line-strong bg-card accent-accent"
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
                      className="wlm-pressable px-2.5 py-1 rounded-lg text-xs font-semibold bg-accent-soft border border-accent-border text-accent-ink hover:bg-accent-soft-hover"
                    >
                      Reset to Live Roles
                    </button>
                  )}
                </div>
              </div>

              {isSimulating && (
                <div className="rounded-lg bg-accent-soft border border-accent-border px-3 py-2 text-xs text-accent-ink">
                  <strong>What-If Preview Active:</strong> Channel access and cascade below reflect
                  your temporary role toggles. Nothing has been changed in Discord.
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                {displayRoleStack.length === 0 ? (
                  <span className="text-xs text-ink-muted italic">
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
                        className={`wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs border transition-colors ${
                          isActive
                            ? isLive
                              ? 'bg-canvas border-line-strong text-ink hover:border-accent-border'
                              : 'bg-accent-soft border-accent-border text-accent-ink font-semibold'
                            : 'bg-inset/70 border-line text-ink-muted line-through hover:text-ink'
                        }`}
                      >
                        <span
                          className="w-2.5 h-2.5 rounded-full shrink-0 border border-line-strong"
                          style={{ backgroundColor: hex || 'var(--ink-muted)' }}
                        />
                        <span>@{role.name}</span>
                        <span className="text-[10px] font-mono tabular-nums text-ink-muted">
                          #{role.position}
                        </span>
                        {!isLive && isActive && (
                          <span className="font-mono text-[9px] px-1 rounded bg-accent text-on-accent font-semibold">
                            +test
                          </span>
                        )}
                        {isColorWin && (
                          <span
                            title="Wins username color"
                            className="text-[9px] px-1 rounded bg-sage-bg text-sage-ink border border-sage-border"
                          >
                            🎨
                          </span>
                        )}
                        {isShadowed && (
                          <span
                            title="Username display color is overridden by a higher colored role; channel permissions are unaffected"
                            className="font-mono text-[9px] px-1 rounded bg-ochre-bg text-ochre-ink border border-ochre-border"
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
                      className="rounded-lg bg-card border border-line-strong text-xs text-ink px-2 py-1 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent max-w-[165px]"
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
                        className="wlm-pressable p-1 rounded-lg bg-accent hover:bg-accent-hover text-on-accent"
                        title="Add role to what-if preview"
                        aria-label="Add role to what-if preview"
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
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <div className="bg-inset/55 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-2">
              <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted flex items-center gap-1.5">
                <ShieldExclamationIcon
                  className="h-4 w-4 text-accent-ink"
                  aria-hidden="true"
                />
                User Permission Findings{' '}
                <span className="font-mono tabular-nums text-ink">
                  ({memberData.issues?.length || 0})
                </span>
              </h3>
              {isSimulating && (
                <span className="text-[11px] text-ink-muted">
                  Showing live server findings (reload after Discord edits)
                </span>
              )}
            </div>

            {!memberData.issues || memberData.issues.length === 0 ? (
              <div className="bg-sage-bg/45 px-4 sm:px-5 py-3.5 text-xs text-sage-ink flex items-center gap-2">
                <CheckCircleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                <span>
                  No conflicting roles, direct member overrides, or timeout blocks detected for{' '}
                  <strong>{profile.display_name}</strong>.
                </span>
              </div>
            ) : (
              <div className="divide-y divide-line max-h-72 overflow-y-auto">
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
                      className={`px-4 sm:px-5 py-3.5 space-y-2 ${
                        isErr
                          ? 'bg-clay-bg/25'
                          : isWarn
                            ? 'bg-ochre-bg/25'
                            : 'bg-card'
                      }`}
                    >
                      <div className="flex items-start gap-2">
                        <Icon
                          className={`h-4 w-4 shrink-0 mt-0.5 ${
                            isErr
                              ? 'text-clay-ink'
                              : isWarn
                                ? 'text-ochre-ink'
                                : 'text-sky-ink'
                          }`}
                          aria-hidden="true"
                        />
                        <div className="min-w-0 flex-1 space-y-0.5">
                          <p className="text-xs font-bold text-ink">{issue.title}</p>
                          <p className="text-xs text-ink-secondary">{issue.summary}</p>
                        </div>
                      </div>
                      {issue.fixes?.length > 0 && (
                        <div className="flex flex-wrap items-center gap-2 pl-6">
                          {issue.fixes
                            .filter(
                              (fix) => fix.action_kind !== 'open_dossier' || canOpenDossier
                            )
                            .map((fix, idx) => (
                              <button
                                key={idx}
                                type="button"
                                onClick={() => handleIssueAction(issue, fix)}
                                title={fix.detail}
                                className={`wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-semibold transition-colors ${
                                  fix.action_kind === 'open_overwrite'
                                    ? 'bg-accent hover:bg-accent-hover text-on-accent'
                                    : 'bg-card border border-line-strong text-ink hover:bg-hover'
                                }`}
                              >
                                {fix.action_kind === 'open_overwrite' && (
                                  <WrenchScrewdriverIcon
                                    className="h-3.5 w-3.5"
                                    aria-hidden="true"
                                  />
                                )}
                                {fix.action_kind === 'open_priorities' && (
                                  <BarsArrowUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
            <div className="xl:col-span-5 wlm-ledger rounded-xl overflow-hidden flex flex-col divide-y divide-line">
              <div className="p-3 bg-inset/50 space-y-2.5">
                <div className="relative">
                  <MagnifyingGlassIcon
                    className="h-4 w-4 text-ink-muted absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
                    aria-hidden="true"
                  />
                  <input
                    type="text"
                    value={channelSearch}
                    onChange={(e) => setChannelSearch(e.target.value)}
                    aria-label="Filter member channels"
                    placeholder="Filter channels..."
                    className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-card border border-line-strong text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                  />
                </div>
                <div className="flex flex-wrap gap-1">
                  {ACCESS_FILTERS.map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      onClick={() => setAccessFilter(opt.id)}
                      className={`wlm-pressable px-2 py-1 rounded-md text-[11px] font-semibold border transition-colors ${
                        accessFilter === opt.id
                          ? 'bg-accent-soft text-accent-ink border-accent-border'
                          : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
                      }`}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="divide-y divide-line bg-card max-h-[600px] overflow-y-auto">
                {filteredChannelRows.length === 0 ? (
                  <div className="p-6 text-center text-xs text-ink-muted">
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
                        className={`w-full text-left px-3.5 py-2.5 flex items-center justify-between gap-2 transition-colors ${
                          isSelected ? 'bg-accent-soft/75' : 'hover:bg-hover/60'
                        }`}
                      >
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5">
                            {isSelected && (
                              <span
                                className="w-1.5 h-1.5 rounded-full bg-accent shrink-0"
                                aria-hidden="true"
                              />
                            )}
                            <span className="text-ink-muted text-xs shrink-0">
                              {channelKindIcon(dto.kind)}
                            </span>
                            <span
                              className={`text-xs truncate ${
                                isSelected
                                  ? 'font-bold text-accent-ink'
                                  : 'font-medium text-ink'
                              }`}
                            >
                              {dto.name}
                            </span>
                          </div>
                          {dto.parent_name && (
                            <div className="text-[10px] text-ink-muted truncate pl-4">
                              {dto.parent_name}
                            </div>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5 shrink-0">
                          {dto.has_member_overwrite && (
                            <span
                              title="Direct per-member overwrite on this channel"
                              className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold"
                            >
                              User OW
                            </span>
                          )}
                          {hasClash && (
                            <span
                              title="Conflicting role Allow overrode role Deny"
                              className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-clay-bg text-clay-ink border border-clay-border font-semibold"
                            >
                              ⚡ Clash
                            </span>
                          )}
                          <span
                            className={`font-mono text-[10px] px-2 py-0.5 rounded border font-semibold ${pill.cls}`}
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
                  <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                    <div className="bg-card px-4 py-3.5 flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-display text-sm font-bold text-ink">
                            {channelKindIcon(activeChannelDto.kind)} {activeChannelDto.name}
                          </span>
                          {activeChannelDto.parent_name && (
                            <span className="text-xs text-ink-muted">
                              in 📁 {activeChannelDto.parent_name}
                            </span>
                          )}
                          {activeChannelDto.synced_with_parent === false && (
                            <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-semibold">
                              Custom (unsynced)
                            </span>
                          )}
                        </div>
                        <p className="text-[11px] text-ink-muted mt-0.5">
                          Exact 6-stage Discord evaluation for{' '}
                          <strong className="text-ink">{profile.display_name}</strong> in this
                          channel
                        </p>
                      </div>
                      <span
                        className={`font-mono text-xs px-2.5 py-1 rounded-lg border font-semibold ${
                          levelPill(activeCascade.summary.level, activeChannelDto.kind).cls
                        }`}
                      >
                        {levelPill(activeCascade.summary.level, activeChannelDto.kind).text}
                      </span>
                    </div>

                    <div className="bg-inset/40 px-4 py-3 flex flex-wrap items-center gap-1.5">
                      <span className="text-xs text-ink-muted mr-1">Verify goal:</span>
                      {DESIRED_GOALS.map((g) => (
                        <button
                          key={g.id}
                          type="button"
                          onClick={() => setDesiredGoal(g.id)}
                          className={`wlm-pressable px-2 py-1 rounded-md text-xs font-semibold border transition-colors ${
                            desiredGoal === g.id
                              ? 'bg-accent-soft text-accent-ink border-accent-border'
                              : 'bg-card text-ink-secondary border-line hover:bg-hover hover:text-ink'
                          }`}
                        >
                          {g.label}
                        </button>
                      ))}
                    </div>

                    {goalResult && (
                      <div
                        className={`px-4 py-3 space-y-2 text-xs ${
                          goalResult.matches
                            ? 'bg-sage-bg text-sage-ink'
                            : 'bg-clay-bg text-clay-ink'
                        }`}
                      >
                        <div className="flex items-start gap-2">
                          {goalResult.matches ? (
                            <CheckCircleIcon
                              className="h-4 w-4 text-sage-ink shrink-0 mt-0.5"
                              aria-hidden="true"
                            />
                          ) : (
                            <XCircleIcon
                              className="h-4 w-4 text-clay-ink shrink-0 mt-0.5"
                              aria-hidden="true"
                            />
                          )}
                          <div>
                            <p className="font-bold">{goalResult.headline}</p>
                            <p className="text-ink-secondary mt-0.5">{goalResult.diagnosis}</p>
                          </div>
                        </div>
                        {goalResult.fixes.length > 0 && (
                          <div className="flex flex-wrap gap-2 pl-6">
                            {goalResult.fixes
                              .filter(
                                (fix) => fix.action_kind !== 'open_dossier' || canOpenDossier
                              )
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
                                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-[11px] font-semibold bg-card border border-clay-border text-ink hover:bg-hover disabled:opacity-65 disabled:cursor-default"
                                >
                                  <WrenchScrewdriverIcon
                                    className="h-3 w-3 text-ochre-ink"
                                    aria-hidden="true"
                                  />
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
                    <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                      <div className="px-4 py-3 bg-inset/55 flex flex-wrap items-center justify-between gap-2">
                        <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                          6-Stage Trace for:{' '}
                          <strong className="text-accent-ink">{focusedTrace.label}</strong>
                        </span>
                        <span className="text-[11px] text-ink-secondary">
                          Decided by: <strong className="text-ink">{focusedTrace.decidingFactor}</strong>
                        </span>
                      </div>

                      {[
                        {
                          num: '1',
                          title: 'Base Server Permissions (Union)',
                          detail: activeCascade.adminBypass
                            ? activeCascade.isGuildOwner
                              ? 'Server Owner bypass (skips Stages 2 to 6)'
                              : `Administrator on @${activeCascade.adminRoles[0]?.name} (skips Stages 2 to 6)`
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
                          highlight: activeCascade.adminBypass ? 'bg-accent-soft/40' : '',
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
                          title: "User's Roles: Combined Denies",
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
                          title: "User's Roles: Combined Allows (Beats Stage 3)",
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
                          highlight: focusedTrace.overriddenDeny ? 'bg-clay-bg/35' : '',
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
                              ? 'bg-ochre-bg/35'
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
                          highlight: 'bg-accent-soft/25',
                        },
                      ].map((stage, idx, arr) => (
                        <React.Fragment key={stage.num}>
                          <div
                            className={`flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-xs ${
                              stage.highlight || 'bg-card'
                            }`}
                          >
                            <div className="flex items-start gap-2.5 min-w-0 flex-1">
                              <span className="w-5 h-5 rounded-full bg-inset border border-line-strong font-mono text-[10px] font-bold text-ink tabular-nums flex items-center justify-center shrink-0 mt-0.5">
                                {stage.num}
                              </span>
                              <div className="min-w-0">
                                <div className="font-semibold text-ink">{stage.title}</div>
                                <div className="text-[11px] text-ink-secondary">{stage.detail}</div>
                              </div>
                            </div>
                            <div className="shrink-0">{stage.badge}</div>
                          </div>
                          {idx < arr.length - 1 && (
                            <div className="bg-inset/30 py-0.5 flex justify-center">
                              <ArrowDownIcon
                                className="h-3 w-3 text-ink-muted"
                                aria-hidden="true"
                              />
                            </div>
                          )}
                        </React.Fragment>
                      ))}
                    </div>
                  )}

                  {/* Per-Permission Trace Table (click any row to spotlight in the 6 stages above) */}
                  <div className="wlm-ledger rounded-xl overflow-hidden">
                    <div className="px-4 py-2.5 bg-inset/55 border-b border-line flex items-center justify-between">
                      <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                        All Permissions in #{activeChannelDto.name}
                      </span>
                      <span className="text-[11px] text-ink-muted">Click any row to trace</span>
                    </div>
                    <div className="overflow-x-auto bg-card">
                      <table className="w-full text-left border-collapse text-xs">
                        <thead>
                          <tr className="bg-canvas/80 border-b border-line font-mono text-[10px] uppercase tracking-[0.08em] text-ink-muted">
                            <th className="px-3 py-2">Permission</th>
                            <th className="px-2 py-2 text-center">1.Base</th>
                            <th className="px-2 py-2 text-center">2.@ev</th>
                            <th className="px-2 py-2 text-center">3.Deny</th>
                            <th className="px-2 py-2 text-center">4.Allow</th>
                            <th className="px-2 py-2 text-center">5.User</th>
                            <th className="px-2 py-2 text-center">Final</th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-line">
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
                                className={`cursor-pointer transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-accent ${
                                  isFocused
                                    ? 'bg-accent-soft/65'
                                    : t.overriddenDeny
                                      ? 'bg-clay-bg/35 hover:bg-clay-bg/50'
                                      : 'hover:bg-hover/55'
                                }`}
                              >
                                <td className="px-3 py-2 font-medium text-ink">
                                  {t.label}
                                  {t.overriddenDeny && (
                                    <span
                                      className="ml-1 text-clay-ink font-bold"
                                      title="Allow overrode Deny"
                                    >
                                      ⚡
                                    </span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center font-mono">
                                  <span
                                    className={t.baseOn ? 'text-sage-ink font-bold' : 'text-ink-muted'}
                                  >
                                    {t.baseOn ? '✓' : '·'}
                                  </span>
                                </td>
                                <td className="px-2 py-2 text-center font-mono">
                                  {t.evAllow ? (
                                    <span className="text-sage-ink font-bold">+✓</span>
                                  ) : t.evDeny ? (
                                    <span className="text-clay-ink font-bold">-✕</span>
                                  ) : (
                                    <span className="text-ink-muted">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center font-mono">
                                  {t.denyRoles.length > 0 ? (
                                    <span className="text-clay-ink font-bold">-✕</span>
                                  ) : (
                                    <span className="text-ink-muted">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center font-mono">
                                  {t.allowRoles.length > 0 ? (
                                    <span
                                      className={
                                        t.overriddenDeny
                                          ? 'text-ochre-ink font-bold'
                                          : 'text-sage-ink font-bold'
                                      }
                                    >
                                      +✓
                                    </span>
                                  ) : (
                                    <span className="text-ink-muted">/</span>
                                  )}
                                </td>
                                <td className="px-2 py-2 text-center font-mono">
                                  {t.memPermAllow ? (
                                    <span className="text-sage-ink font-bold">+✓</span>
                                  ) : t.memPermDeny ? (
                                    <span className="text-clay-ink font-bold">-✕</span>
                                  ) : (
                                    <span className="text-ink-muted">/</span>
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
                <div className="wlm-ledger rounded-xl p-8 text-center text-xs text-ink-muted">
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
