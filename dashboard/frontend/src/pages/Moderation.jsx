import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  ArrowPathIcon,
  CheckCircleIcon,
  CheckIcon,
  ExclamationTriangleIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  ShieldExclamationIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../api';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import ConfirmDialog from '../components/ConfirmDialog';
import {
  IssueWarningModal,
  ResolveFlagModal,
  UnlockChannelModal,
} from '../components/moderation/ModerationModals';
import {
  BannedUsersTab,
  ChannelLocksTab,
  MemberLookupTab,
  ModerationLogsTab,
} from '../components/moderation/ModerationTabs';
import {
  AppealsQueueTab,
  TempBansTab,
  TemplatesTab,
} from '../components/moderation/ModerationExtendedTabs';
import FlagAbuseTab from '../components/moderation/FlagAbuseTab';
import CaseDetailModal from '../components/moderation/CaseDetailModal';

const PAGE_SIZE = 25;
const APPEALS_PAGE_SIZE = 50;
const VALID_TABS = new Set([
  'flags',
  'flag_controls',
  'appeals',
  'tempbans',
  'locks',
  'logs',
  'members',
  'bans',
  'templates',
]);

const OUTCOME_BADGE_META = {
  addressed: {
    label: 'Addressed',
    icon: CheckCircleIcon,
    badgeClass: 'bg-sage-bg text-sage-ink border-sage-border',
  },
  false_alarm: {
    label: 'False Alarm',
    icon: ExclamationTriangleIcon,
    badgeClass: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  },
  escalated: {
    label: 'Escalated',
    icon: ShieldExclamationIcon,
    badgeClass: 'bg-clay-bg text-clay-ink border-clay-border',
  },
};

function Moderation({ user }) {
  const toast = useToast();
  const { openDossier, refreshTick } = useDossier();
  const { textChannels, roles } = useGuildMetadata();
  const currentUserId = user?.user_id || user?.id;
  const [searchParams, setSearchParams] = useSearchParams();
  const urlTab = searchParams.get('tab');
  const tab = VALID_TABS.has(urlTab) ? urlTab : 'flags';
  const [activeRestrictionsCount, setActiveRestrictionsCount] = useState(0);
  const [flagControlsTick, setFlagControlsTick] = useState(0);
  const tabPrefix = useId();
  const primaryTabRefs = useRef([]);
  const subTabRefs = useRef([]);

  const setTab = useCallback(
    (nextTab) => {
      const normalized = VALID_TABS.has(nextTab) ? nextTab : 'flags';
      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          if (normalized === 'flags') {
            next.delete('tab');
          } else {
            next.set('tab', normalized);
          }
          return next;
        },
        { replace: true }
      );
    },
    [setSearchParams]
  );

  // Flags & Warnings state
  const [flagData, setFlagData] = useState(null);
  const [flagStatus, setFlagStatus] = useState('active');
  const [flagSeverity, setFlagSeverity] = useState('');
  const [flagScope, setFlagScope] = useState('');
  const [flagChannel, setFlagChannel] = useState('');
  const [flagSearch, setFlagSearch] = useState('');
  const [flagOffset, setFlagOffset] = useState(0);

  // Member lookup state
  const [memberSearch, setMemberSearch] = useState('');
  const [memberRole, setMemberRole] = useState('');
  const [memberList, setMemberList] = useState([]);

  // Mod logs state
  const [logData, setLogData] = useState(null);
  const [logAction, setLogAction] = useState('');
  const [logSearch, setLogSearch] = useState('');
  const [logFrom, setLogFrom] = useState('');
  const [logTo, setLogTo] = useState('');
  const [logDisciplinary, setLogDisciplinary] = useState(false);
  const [logOffset, setLogOffset] = useState(0);

  // Channel locks state
  const [locksData, setLocksData] = useState(null);

  // Bans state
  const [bansData, setBansData] = useState(null);
  const [banSearch, setBanSearch] = useState('');
  const [unbanTarget, setUnbanTarget] = useState(null);

  // Appeals, Temp Bans, Templates & Case Detail state
  const [appealsData, setAppealsData] = useState(null);
  const [appealStatusFilter, setAppealStatusFilter] = useState('pending');
  const [appealOffset, setAppealOffset] = useState(0);
  const [pendingAppealsTotal, setPendingAppealsTotal] = useState(0);
  const [tempBans, setTempBans] = useState([]);
  const [templates, setTemplates] = useState([]);
  const [inspectCaseId, setInspectCaseId] = useState(null);

  const [refreshing, setRefreshing] = useState(false);
  const [reopeningId, setReopeningId] = useState(null);
  const [issueOpen, setIssueOpen] = useState(false);
  const [resolveTarget, setResolveTarget] = useState(null);
  const [deleteTarget, setDeleteTarget] = useState(null);
  const [unlockTarget, setUnlockTarget] = useState(null);
  const [modalBusy, setModalBusy] = useState(false);

  const loadFlags = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({
      status: flagStatus,
      limit: String(PAGE_SIZE),
      offset: String(flagOffset),
    });
    if (flagSeverity) params.set('severity', flagSeverity);
    if (flagScope) params.set('scope', flagScope);
    if (flagChannel) params.set('channel_id', flagChannel);
    if (flagSearch.trim()) params.set('q', flagSearch.trim());
    const res = await apiFetch(`/api/flags?${params.toString()}`);
    if (isCancelled()) return;
    const total = res.total_count ?? 0;
    if (flagOffset > 0 && (total === 0 || flagOffset >= total)) {
      setFlagOffset(total === 0 ? 0 : Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE);
      return;
    }
    setFlagData(res);
  }, [flagStatus, flagSeverity, flagScope, flagChannel, flagSearch, flagOffset]);

  const loadMembers = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({ limit: '50' });
    if (memberSearch.trim()) params.set('q', memberSearch.trim());
    if (memberRole) params.set('role_id', memberRole);
    const res = await apiFetch(`/api/members?${params.toString()}`);
    if (!isCancelled()) setMemberList(res.members || []);
  }, [memberSearch, memberRole]);

  const loadLogs = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({
      limit: String(PAGE_SIZE),
      offset: String(logOffset),
    });
    if (logAction) params.set('action', logAction);
    if (logSearch.trim()) params.set('q', logSearch.trim());
    if (logFrom) params.set('from', logFrom);
    if (logTo) params.set('to', logTo);
    if (logDisciplinary) params.set('disciplinary_only', 'true');
    const res = await apiFetch(`/api/moderation/logs?${params.toString()}`);
    if (isCancelled()) return;
    const total = res.total_count ?? 0;
    if (logOffset > 0 && (total === 0 || logOffset >= total)) {
      setLogOffset(total === 0 ? 0 : Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE);
      return;
    }
    setLogData(res);
  }, [logAction, logSearch, logFrom, logTo, logDisciplinary, logOffset]);

  const loadLocks = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/locks');
    if (!isCancelled()) setLocksData(res);
  }, []);

  const loadBans = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams();
    if (banSearch.trim()) params.set('q', banSearch.trim());
    const qs = params.toString();
    const res = await apiFetch(`/api/moderation/bans${qs ? `?${qs}` : ''}`);
    if (!isCancelled()) setBansData(res);
  }, [banSearch]);

  const loadPendingAppealsCount = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/appeals?status=pending&limit=1&offset=0');
    if (!isCancelled()) setPendingAppealsTotal(res.total ?? 0);
  }, []);

  const loadAppeals = useCallback(async (isCancelled = () => false) => {
    const params = new URLSearchParams({
      limit: String(APPEALS_PAGE_SIZE),
      offset: String(appealOffset),
    });
    if (appealStatusFilter) params.set('status', appealStatusFilter);
    const res = await apiFetch(`/api/moderation/appeals?${params.toString()}`);
    if (isCancelled()) return;
    const total = res.total ?? 0;
    if (appealOffset > 0 && (total === 0 || appealOffset >= total)) {
      setAppealOffset(total === 0 ? 0 : Math.floor((total - 1) / APPEALS_PAGE_SIZE) * APPEALS_PAGE_SIZE);
      return;
    }
    setAppealsData(res);
    if (appealStatusFilter === 'pending') {
      setPendingAppealsTotal(total);
    }
  }, [appealStatusFilter, appealOffset]);

  const loadTempBans = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/temp-bans');
    if (!isCancelled()) setTempBans(res.temp_bans || []);
  }, []);

  const loadTemplates = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/moderation/templates');
    if (!isCancelled()) setTemplates(res.templates || []);
  }, []);

  const loadActiveRestrictionsCount = useCallback(async (isCancelled = () => false) => {
    const res = await apiFetch('/api/flags/abuse/restrictions?status=active&limit=1&offset=0');
    if (!isCancelled()) setActiveRestrictionsCount(res.active_count ?? 0);
  }, []);

  const safeRefresh = useCallback(
    (promises) =>
      Promise.all(promises).catch((err) => {
        toast.error(err?.message || 'Could not refresh moderation data.');
      }),
    [toast]
  );

  const handleCloseCase = useCallback(() => setInspectCaseId(null), []);

  const refreshActiveTab = useCallback(async () => {
    try {
      setRefreshing(true);
      await Promise.all([
        loadFlags(),
        loadLocks(),
        loadAppeals(),
        appealStatusFilter !== 'pending' ? loadPendingAppealsCount() : Promise.resolve(),
        loadTempBans(),
        loadActiveRestrictionsCount(),
        tab === 'logs' ? loadLogs() : Promise.resolve(),
        tab === 'members' ? loadMembers() : Promise.resolve(),
        tab === 'bans' ? loadBans() : Promise.resolve(),
        tab === 'templates' ? loadTemplates() : Promise.resolve(),
      ]);
      if (tab === 'flag_controls') {
        setFlagControlsTick((n) => n + 1);
      }
    } catch (err) {
      toast.error(err.message);
    } finally {
      setRefreshing(false);
    }
  }, [
    appealStatusFilter,
    loadActiveRestrictionsCount,
    loadAppeals,
    loadBans,
    loadFlags,
    loadLocks,
    loadLogs,
    loadMembers,
    loadPendingAppealsCount,
    loadTempBans,
    loadTemplates,
    tab,
    toast,
  ]);

  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadFlags(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, flagSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [loadFlags, flagSearch, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadLocks(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load channel locks: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [loadLocks, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'logs') return undefined;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadLogs(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, logSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, loadLogs, logSearch, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'members') return undefined;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadMembers(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, memberSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, loadMembers, memberSearch, refreshTick, toast]);

  useEffect(() => {
    if (tab !== 'bans') return undefined;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      loadBans(() => cancelled).catch((err) => {
        if (!cancelled) toast.error(err.message);
      });
    }, banSearch.trim() ? 200 : 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [tab, loadBans, banSearch, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadAppeals(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load appeals: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [loadAppeals, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadTempBans(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load temporary bans: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [loadTempBans, refreshTick, toast]);

  useEffect(() => {
    let cancelled = false;
    loadActiveRestrictionsCount(() => cancelled).catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [loadActiveRestrictionsCount, refreshTick]);

  useEffect(() => {
    if (tab !== 'templates') return undefined;
    let cancelled = false;
    loadTemplates(() => cancelled).catch((err) => {
      if (!cancelled) toast.error(`Couldn't load reason templates: ${err.message}`);
    });
    return () => {
      cancelled = true;
    };
  }, [tab, loadTemplates, refreshTick, toast]);

  const handleIssueWarning = async (payload) => {
    try {
      setModalBusy(true);
      const res = await apiFetch('/api/warnings', {
        method: 'POST',
        body: JSON.stringify({
          user_id: payload.user_id,
          severity: payload.severity,
          reason: payload.reason,
          dm_user: payload.dm_user,
        }),
      });
      toast.success(
        `Issued ${payload.severity === 'red' ? 'Red' : 'Yellow'} warning to ${payload.display_name} (${
          res.dm_sent ? 'DM sent' : 'no DM sent'
        }).`
      );
      setIssueOpen(false);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleResolveFlag = async (id, resolutionNote, outcome) => {
    try {
      setModalBusy(true);
      await apiFetch(`/api/flags/${id}/resolve`, {
        method: 'POST',
        body: JSON.stringify({
          resolution_note: resolutionNote,
          outcome: outcome || undefined,
        }),
      });
      toast.success(`Resolved #${id}.`);
      setResolveTarget(null);
      await Promise.all([
        loadFlags(),
        loadActiveRestrictionsCount(),
        tab === 'logs' ? loadLogs() : Promise.resolve(),
      ]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleReopenFlag = async (id) => {
    if (reopeningId !== null) return;
    try {
      setReopeningId(id);
      await apiFetch(`/api/flags/${id}/reopen`, { method: 'POST' });
      toast.info(`Reopened #${id}.`);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setReopeningId(null);
    }
  };

  const handleDeleteFlag = async () => {
    if (!deleteTarget) return;
    try {
      setModalBusy(true);
      await apiFetch(`/api/flags/${deleteTarget.id}`, { method: 'DELETE' });
      toast.success(`Deleted #${deleteTarget.id} and recorded it in the moderation log.`);
      setDeleteTarget(null);
      await Promise.all([loadFlags(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleUnlockChannel = async (channelId, body) => {
    try {
      setModalBusy(true);
      const res = await apiFetch(`/api/moderation/locks/${encodeURIComponent(channelId)}/unlock`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      toast.success(`Unlocked ${res.channel_name} and restored its original permissions.`);
      setUnlockTarget(null);
      await Promise.all([loadLocks(), tab === 'logs' ? loadLogs() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const handleUnbanUser = async () => {
    if (!unbanTarget) return;
    try {
      setModalBusy(true);
      await apiFetch(`/api/members/${encodeURIComponent(unbanTarget.user_id)}/ban`, {
        method: 'DELETE',
        body: JSON.stringify({}),
      });
      toast.success(`Unbanned ${unbanTarget.display_name}.`);
      setUnbanTarget(null);
      await Promise.all([
        loadBans(),
        loadTempBans(),
        tab === 'logs' ? loadLogs() : Promise.resolve(),
      ]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setModalBusy(false);
    }
  };

  const activeLocksCount = locksData?.locks?.length || 0;
  const pendingAppealsCount = pendingAppealsTotal;
  const openFlagsCount = flagData?.active_count ?? 0;

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'flags',
        label: 'Open Flags',
        value: formatNumber(openFlagsCount),
        tone: openFlagsCount > 0 ? 'warning' : 'success',
      },
      {
        id: 'flag_controls',
        label: 'Flag Restrictions',
        value: formatNumber(activeRestrictionsCount),
        tone: activeRestrictionsCount > 0 ? 'danger' : 'neutral',
      },
      {
        id: 'appeals',
        label: 'Appeals',
        value: formatNumber(pendingAppealsCount),
        tone: pendingAppealsCount > 0 ? 'danger' : 'neutral',
      },
      {
        id: 'tempbans',
        label: 'Temp Bans',
        value: formatNumber(tempBans.length),
        tone: tempBans.length > 0 ? 'warning' : 'neutral',
      },
      {
        id: 'locks',
        label: 'Locks',
        value: formatNumber(activeLocksCount),
        tone: activeLocksCount > 0 ? 'danger' : 'neutral',
      },
    ],
    [openFlagsCount, activeRestrictionsCount, pendingAppealsCount, tempBans.length, activeLocksCount]
  );

  const primaryTabGroups = useMemo(
    () => [
      {
        id: 'flags_group',
        label: 'Flags & Warnings',
        defaultTab: 'flags',
        count: openFlagsCount + activeRestrictionsCount,
        urgent: openFlagsCount > 0 || activeRestrictionsCount > 0,
        subTabs: [
          { id: 'flags', label: 'Queue & Warnings', count: openFlagsCount, urgent: openFlagsCount > 0 },
          {
            id: 'flag_controls',
            label: 'Flag Controls',
            count: activeRestrictionsCount,
            urgent: activeRestrictionsCount > 0,
          },
        ],
      },
      {
        id: 'appeals_group',
        label: 'Appeals',
        defaultTab: 'appeals',
        count: pendingAppealsCount,
        urgent: pendingAppealsCount > 0,
        subTabs: null,
      },
      {
        id: 'restrictions_group',
        label: 'Active Restrictions',
        defaultTab: 'tempbans',
        count: tempBans.length + activeLocksCount,
        urgent: activeLocksCount > 0,
        subTabs: [
          { id: 'tempbans', label: 'Temp Bans', count: tempBans.length, urgent: false },
          { id: 'locks', label: 'Channel Locks', count: activeLocksCount, urgent: activeLocksCount > 0 },
          { id: 'bans', label: 'Bans', count: null, urgent: false },
        ],
      },
      {
        id: 'logs_group',
        label: 'Moderation Log',
        defaultTab: 'logs',
        count: null,
        urgent: false,
        subTabs: null,
      },
      {
        id: 'tools_group',
        label: 'Lookup & Templates',
        defaultTab: 'members',
        count: null,
        urgent: false,
        subTabs: [
          { id: 'members', label: 'Member Lookup', count: null, urgent: false },
          { id: 'templates', label: 'Templates', count: null, urgent: false },
        ],
      },
    ],
    [openFlagsCount, activeRestrictionsCount, pendingAppealsCount, tempBans.length, activeLocksCount]
  );

  const primaryGroupIds = useMemo(
    () => primaryTabGroups.map((g) => g.id),
    [primaryTabGroups]
  );

  const activeGroup = useMemo(
    () =>
      primaryTabGroups.find((g) =>
        g.subTabs ? g.subTabs.some((st) => st.id === tab) : g.defaultTab === tab
      ) || primaryTabGroups[0],
    [primaryTabGroups, tab]
  );

  const activeSubTabIds = useMemo(
    () => (activeGroup?.subTabs ? activeGroup.subTabs.map((st) => st.id) : []),
    [activeGroup]
  );

  const handleSelectGroup = useCallback(
    (groupId) => {
      const target = primaryTabGroups.find((g) => g.id === groupId);
      if (!target) return;
      if (target.id === activeGroup.id) return;
      setTab(target.defaultTab);
    },
    [primaryTabGroups, activeGroup.id, setTab]
  );

  return (
    <PageGuideLayout
      pageKey="moderation"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Flags & Moderation"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => setIssueOpen(true)}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-ochre-fill text-on-accent"
              >
                <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
                Issue Warning
              </button>
              <button
                type="button"
                disabled={refreshing}
                onClick={refreshActiveTab}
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
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        {/* Asymmetric Dispatch Telemetry Strip */}
        <section
          aria-label="Moderation queue summary"
          className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card"
        >
          <div className="lg:col-span-4 p-5 sm:p-6 flex flex-col justify-between gap-2">
            <div>
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                Flags &amp; Moderation
              </h1>
              <p className="text-sm text-ink-secondary mt-1.5 max-w-md leading-relaxed">
                Triage active warnings, flag abuse controls, member appeals, temporary bans, channel locks, case history, and canned response templates.
              </p>
            </div>
          </div>

          <div className="lg:col-span-8 grid grid-cols-2 sm:grid-cols-5 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
            {[
              {
                id: 'flags',
                label: 'Open Flags',
                value: formatNumber(openFlagsCount),
                hint: openFlagsCount > 0 ? 'Needs review' : 'Queue clear',
                toneClass: openFlagsCount > 0 ? 'text-ochre-ink' : 'text-sage-ink',
              },
              {
                id: 'flag_controls',
                label: 'Flag Restrictions',
                value: formatNumber(activeRestrictionsCount),
                hint: activeRestrictionsCount > 0 ? 'Active pauses' : 'None active',
                toneClass: activeRestrictionsCount > 0 ? 'text-clay-ink' : 'text-sage-ink',
              },
              {
                id: 'appeals',
                label: 'Pending Appeals',
                value: formatNumber(pendingAppealsCount),
                hint: pendingAppealsCount > 0 ? 'Awaiting panel' : 'None pending',
                toneClass: pendingAppealsCount > 0 ? 'text-clay-ink' : 'text-ink-muted',
              },
              {
                id: 'tempbans',
                label: 'Temp Bans',
                value: formatNumber(tempBans.length),
                hint: 'Auto-expiring',
                toneClass: tempBans.length > 0 ? 'text-ochre-ink' : 'text-ink-muted',
              },
              {
                id: 'locks',
                label: 'Locked Channels',
                value: formatNumber(activeLocksCount),
                hint: activeLocksCount > 0 ? 'Permissions held' : 'All open',
                toneClass: activeLocksCount > 0 ? 'text-clay-ink' : 'text-sage-ink',
              },
            ].map((cell) => {
              const active = tab === cell.id;
              return (
                <button
                  key={cell.id}
                  type="button"
                  onClick={() => setTab(cell.id)}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                    active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    {cell.label}
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {cell.value}
                  </span>
                  <span className={`text-xs font-medium ${cell.toneClass}`}>{cell.hint}</span>
                </button>
              );
            })}
          </div>
        </section>

        {/* Architectural Hairline Tab Strip (5 primary groups with roving keyboard navigation) */}
        <div
          className="bg-card px-4 sm:px-5 flex items-center gap-1 overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Moderation sections"
        >
          {primaryTabGroups.map((group, idx) => {
            const active = activeGroup.id === group.id;
            return (
              <button
                key={group.id}
                id={`${tabPrefix}-group-${group.id}`}
                ref={(el) => {
                  primaryTabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={active}
                aria-controls={`${tabPrefix}-panel-${group.id}`}
                tabIndex={active ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(e, primaryGroupIds, idx, handleSelectGroup, primaryTabRefs)
                }
                onClick={() => handleSelectGroup(group.id)}
                className={`inline-flex items-center gap-2 px-3 py-3 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                  active
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <span>{group.label}</span>
                {group.count !== null && (
                  <span
                    className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                      group.urgent
                        ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                        : active
                          ? 'bg-accent-soft text-accent-ink'
                          : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {formatNumber(group.count)}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        <div
          id={`${tabPrefix}-panel-${activeGroup.id}`}
          role="tabpanel"
          aria-labelledby={`${tabPrefix}-group-${activeGroup.id}`}
          className="divide-y divide-line"
        >
          {activeGroup.subTabs && (
            <div
              className="bg-inset/35 px-4 sm:px-5 py-2.5 flex flex-wrap items-center gap-1.5"
              role="tablist"
              aria-label={`${activeGroup.label} views`}
            >
              {activeGroup.subTabs.map((st, subIdx) => {
                const subActive = tab === st.id;
                return (
                  <button
                    key={st.id}
                    id={`${tabPrefix}-subtab-${st.id}`}
                    ref={(el) => {
                      subTabRefs.current[subIdx] = el;
                    }}
                    type="button"
                    role="tab"
                    aria-selected={subActive}
                    aria-controls={`${tabPrefix}-subpanel-${st.id}`}
                    tabIndex={subActive ? 0 : -1}
                    onKeyDown={(e) =>
                      handleRovingKeyDown(e, activeSubTabIds, subIdx, setTab, subTabRefs)
                    }
                    onClick={() => setTab(st.id)}
                    className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
                      subActive
                        ? 'bg-card text-accent-ink border-accent-border'
                        : 'bg-transparent text-ink-secondary border-transparent hover:bg-hover hover:text-ink'
                    }`}
                  >
                    <span>{st.label}</span>
                    {st.count !== null && (
                      <span
                        className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                          st.urgent
                            ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                            : subActive
                              ? 'bg-accent-soft text-accent-ink'
                              : 'bg-inset text-ink-muted'
                        }`}
                      >
                        {formatNumber(st.count)}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          )}

          <div
            id={activeGroup.subTabs ? `${tabPrefix}-subpanel-${tab}` : undefined}
            role={activeGroup.subTabs ? 'tabpanel' : undefined}
            aria-labelledby={activeGroup.subTabs ? `${tabPrefix}-subtab-${tab}` : undefined}
          >

        {/* Tab 1: Flags & Warnings */}
        {tab === 'flags' && (
          <div className="divide-y divide-line">
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-2.5 bg-inset/40 px-4 sm:px-5 py-3.5">
              <select
                value={flagStatus}
                onChange={(e) => { setFlagStatus(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by status"
                className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
              >
                <option value="active">Open Only</option>
                <option value="resolved">Resolved Only</option>
                <option value="all">All Statuses</option>
              </select>
              <select
                value={flagSeverity}
                onChange={(e) => { setFlagSeverity(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by severity"
                className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
              >
                <option value="">All Severities</option>
                <option value="yellow">Yellow Only</option>
                <option value="red">Red Only</option>
              </select>
              <select
                value={flagScope}
                onChange={(e) => { setFlagScope(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by scope"
                className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
              >
                <option value="">Members &amp; Channels</option>
                <option value="user">Member Warnings Only</option>
                <option value="channel">Channel Flags Only</option>
              </select>
              <select
                value={flagChannel}
                onChange={(e) => { setFlagChannel(e.target.value); setFlagOffset(0); }}
                aria-label="Filter by channel"
                className="rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink"
              >
                <option value="">All Channels</option>
                {textChannels.map((ch) => (
                  <option key={ch.id} value={ch.id}>#{ch.name}</option>
                ))}
              </select>
              <div className="relative">
                <MagnifyingGlassIcon
                  className="h-4 w-4 text-ink-muted absolute left-2.5 top-2.5"
                  aria-hidden="true"
                />
                <input
                  type="text"
                  value={flagSearch}
                  onChange={(e) => { setFlagSearch(e.target.value); setFlagOffset(0); }}
                  aria-label="Search flag reasons"
                  placeholder="Search reasons..."
                  className="w-full pl-8 pr-3 py-2 rounded-lg bg-card border border-line text-xs text-ink placeholder:text-ink-muted"
                />
              </div>
            </div>

            <div className="bg-card">
              {!flagData ? (
                <p className="p-6 text-sm text-ink-muted">Loading flags...</p>
              ) : flagData.warnings.length === 0 ? (
                <p className="p-8 text-center text-sm text-ink-muted">
                  No flags or warnings match these filters.
                </p>
              ) : (
                <div className="divide-y divide-line">
                  {flagData.warnings.map((w) => {
                    const isSelfWarning =
                      Boolean(w.user_id) &&
                      Boolean(currentUserId) &&
                      String(currentUserId) !== '0' &&
                      String(currentUserId) === String(w.user_id);
                    const selfLockTitle =
                      'You cannot resolve, reopen, or delete your own warning. Ask another moderator or admin to review it.';
                    return (
                    <div
                      key={w.id}
                      className="px-4 sm:px-5 py-4 flex flex-wrap items-start justify-between gap-4 hover:bg-hover/60 transition-colors"
                    >
                      <div className="min-w-0 flex-1 space-y-1.5">
                        <div className="flex flex-wrap items-center gap-2 text-xs">
                          <span
                            className={`px-2 py-0.5 rounded-md font-mono font-bold text-[11px] border uppercase tracking-wide ${
                              w.warning_type === 'red'
                                ? 'bg-clay-bg text-clay-ink border-clay-border'
                                : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                            }`}
                          >
                            {w.warning_type === 'red' ? 'Red' : 'Yellow'} #{w.id}
                          </span>
                          {w.user_id ? (
                            <button
                              type="button"
                              onClick={() => openDossier(w.user_id, w.user_name)}
                              className="font-semibold text-accent-ink hover:underline"
                            >
                              {w.user_name || 'Member'}
                            </button>
                          ) : (
                            <span className="font-semibold text-ink">
                              {w.channel_name || 'Channel'}
                            </span>
                          )}
                          {w.user_id && w.channel_name && (
                            <span className="text-ink-muted">in {w.channel_name}</span>
                          )}
                          <span
                            className={`font-medium ${
                              w.is_active ? 'text-ochre-ink' : 'text-sage-ink'
                            }`}
                          >
                            · {w.is_active ? 'Open' : 'Resolved'}
                          </span>
                          {isSelfWarning && (
                            <span
                              title={selfLockTitle}
                              className="inline-flex items-center px-2 py-0.5 rounded-md border text-[11px] font-semibold bg-ochre-bg text-ochre-ink border-ochre-border"
                            >
                              Self-Locked
                            </span>
                          )}
                          {!w.is_active && w.resolution_outcome && OUTCOME_BADGE_META[w.resolution_outcome] && (() => {
                            const meta = OUTCOME_BADGE_META[w.resolution_outcome];
                            const OutcomeIcon = meta.icon;
                            return (
                              <span
                                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-md border text-[11px] font-semibold ${meta.badgeClass}`}
                              >
                                <OutcomeIcon className="h-3 w-3" aria-hidden="true" />
                                {meta.label}
                              </span>
                            );
                          })()}
                        </div>
                        <p className="text-sm text-ink break-words">{w.reason}</p>
                        <p className="text-xs text-ink-muted">
                          By {w.moderator_name} · <TimeDisplay value={w.created_at} />
                          {!w.is_active && w.resolved_by_name && (
                            <> · Resolved by {w.resolved_by_name}</>
                          )}
                          {w.resolution_note && (
                            <span className="text-sage-ink"> · Note: {w.resolution_note}</span>
                          )}
                        </p>
                      </div>
                      <div className="flex items-center gap-2 shrink-0">
                        {w.is_active ? (
                          <button
                            type="button"
                            disabled={isSelfWarning}
                            title={isSelfWarning ? selfLockTitle : `Resolve flag #${w.id}`}
                            onClick={() => !isSelfWarning && setResolveTarget(w)}
                            className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent disabled:opacity-45 disabled:cursor-not-allowed"
                          >
                            <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                            Resolve
                          </button>
                        ) : (
                          <button
                            type="button"
                            disabled={isSelfWarning || reopeningId !== null}
                            title={isSelfWarning ? selfLockTitle : `Reopen flag #${w.id}`}
                            onClick={() => !isSelfWarning && handleReopenFlag(w.id)}
                            className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-45 disabled:cursor-not-allowed"
                          >
                            {reopeningId === w.id ? 'Reopening...' : 'Reopen'}
                          </button>
                        )}
                        <button
                          type="button"
                          disabled={isSelfWarning}
                          title={isSelfWarning ? selfLockTitle : `Delete flag #${w.id}`}
                          onClick={() => !isSelfWarning && setDeleteTarget(w)}
                          className="p-1.5 rounded-lg text-ink-muted hover:text-clay-ink hover:bg-clay-bg transition-colors disabled:opacity-40 disabled:cursor-not-allowed"
                          aria-label={`Delete flag #${w.id}`}
                        >
                          <TrashIcon className="h-4 w-4" aria-hidden="true" />
                        </button>
                      </div>
                    </div>
                    );
                  })}
                </div>
              )}
            </div>

            {flagData && (flagOffset > 0 || flagData.total_count > PAGE_SIZE) && (
              <div className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
                <span className="font-mono tabular-nums">
                  {flagData.total_count === 0
                    ? 'No matching items'
                    : `Showing ${Math.min(flagOffset + 1, flagData.total_count)} to ${Math.min(
                        flagOffset + PAGE_SIZE,
                        flagData.total_count
                      )} of ${formatNumber(flagData.total_count)}`}
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={flagOffset === 0}
                    onClick={() => setFlagOffset((o) => Math.max(0, o - PAGE_SIZE))}
                    className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={flagOffset + PAGE_SIZE >= flagData.total_count}
                    onClick={() => setFlagOffset((o) => o + PAGE_SIZE)}
                    className="wlm-pressable px-3 py-1.5 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {tab === 'flag_controls' && (
          <FlagAbuseTab
            user={user}
            onOpenDossier={openDossier}
            onRestrictionsChanged={setActiveRestrictionsCount}
            refreshTick={refreshTick + flagControlsTick}
          />
        )}

        {tab === 'appeals' && (
          <AppealsQueueTab
            appealsData={appealsData}
            statusFilter={appealStatusFilter}
            onStatusFilterChange={(st) => {
              setAppealStatusFilter(st);
              setAppealOffset(0);
            }}
            offset={appealOffset}
            setOffset={setAppealOffset}
            pageSize={APPEALS_PAGE_SIZE}
            currentUserId={currentUserId}
            onOpenDossier={openDossier}
            onInspectCase={setInspectCaseId}
            onResolved={() =>
              safeRefresh([loadAppeals(), loadPendingAppealsCount(), loadLogs(), loadTempBans()])
            }
          />
        )}

        {tab === 'tempbans' && (
          <TempBansTab
            tempBans={tempBans}
            onOpenDossier={openDossier}
            onInspectCase={setInspectCaseId}
            onLifted={() =>
              safeRefresh([
                loadTempBans(),
                tab === 'bans' ? loadBans() : Promise.resolve(),
                loadLogs(),
              ])
            }
          />
        )}

        {tab === 'templates' && (
          <TemplatesTab templates={templates} onChanged={() => safeRefresh([loadTemplates()])} />
        )}

        {tab === 'members' && (
          <MemberLookupTab
            memberSearch={memberSearch}
            onMemberSearchChange={setMemberSearch}
            memberRole={memberRole}
            onMemberRoleChange={setMemberRole}
            roles={roles}
            members={memberList}
            onOpenDossier={openDossier}
          />
        )}

        {tab === 'logs' && (
          <ModerationLogsTab
            logData={logData}
            logAction={logAction}
            setLogAction={setLogAction}
            logSearch={logSearch}
            setLogSearch={setLogSearch}
            logFrom={logFrom}
            setLogFrom={setLogFrom}
            logTo={logTo}
            setLogTo={setLogTo}
            logDisciplinary={logDisciplinary}
            setLogDisciplinary={setLogDisciplinary}
            logOffset={logOffset}
            setLogOffset={setLogOffset}
            pageSize={PAGE_SIZE}
            onOpenDossier={openDossier}
            onInspectCase={setInspectCaseId}
          />
        )}

        {tab === 'locks' && (
          <ChannelLocksTab locks={locksData?.locks} onUnlock={setUnlockTarget} />
        )}

        {tab === 'bans' && (
          <BannedUsersTab
            bansData={bansData}
            banSearch={banSearch}
            onBanSearchChange={setBanSearch}
            onOpenDossier={openDossier}
            onUnban={setUnbanTarget}
          />
        )}
          </div>
        </div>
      </div>

      <IssueWarningModal
        open={issueOpen}
        busy={modalBusy}
        onSubmit={handleIssueWarning}
        onCancel={() => setIssueOpen(false)}
      />

      <ResolveFlagModal
        flag={resolveTarget}
        busy={modalBusy}
        onSubmit={handleResolveFlag}
        onCancel={() => setResolveTarget(null)}
      />

      <UnlockChannelModal
        lock={unlockTarget}
        busy={modalBusy}
        onSubmit={handleUnlockChannel}
        onCancel={() => setUnlockTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        variant="danger"
        title={`Delete flag #${deleteTarget?.id}?`}
        description="Permanently removes this flag or warning from active records and logs the deletion in your moderation log."
        confirmLabel="Delete Permanently"
        busy={modalBusy}
        onConfirm={handleDeleteFlag}
        onCancel={() => setDeleteTarget(null)}
      />

      <ConfirmDialog
        open={Boolean(unbanTarget)}
        variant="warning"
        title={`Unban ${unbanTarget?.display_name}?`}
        description="Removes their server ban so they can rejoin with a valid invite. This is recorded in your moderation log."
        confirmLabel="Unban User"
        busy={modalBusy}
        onConfirm={handleUnbanUser}
        onCancel={() => setUnbanTarget(null)}
      />
      <CaseDetailModal
        caseId={inspectCaseId}
        onClose={handleCloseCase}
        onUpdated={() =>
          safeRefresh([loadLogs(), loadAppeals(), loadPendingAppealsCount(), loadTempBans()])
        }
      />
    </PageGuideLayout>
  );
}

export default Moderation;
