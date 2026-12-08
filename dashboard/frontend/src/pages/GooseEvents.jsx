import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  BoltIcon,
  ClockIcon,
  Cog6ToothIcon,
  FireIcon,
  MagnifyingGlassIcon,
  SparklesIcon,
  StopCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useDossier } from '../context/DossierContext';
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import ModalPortal from '../components/ModalPortal';
import TimeDisplay from '../components/TimeDisplay';
import { useModalEscape } from '../components/modalStack';

const HISTORY_PAGE_SIZE = 15;
const DETAIL_PAGE_SIZE = 20;

const CHAOS_BADGE_STYLES = {
  normal: 'bg-sky-bg text-sky-ink border-sky-border',
  energized: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  rampage: 'bg-clay-bg text-clay-ink border-clay-border',
  legendary: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border',
};

const ACTION_BADGES = {
  splat: { emoji: '🍅', label: 'Splat', cls: 'bg-clay-bg text-clay-ink border-clay-border' },
  gift: { emoji: '🎁', label: 'Gift', cls: 'bg-sage-bg text-sage-ink border-sage-border' },
  blessing: { emoji: '✨', label: 'Blessing', cls: 'bg-sunbeam-bg text-sunbeam-ink border-ochre-border' },
  honk: { emoji: '🎺', label: 'Honk', cls: 'bg-sky-bg text-sky-ink border-sky-border' },
  feed: { emoji: '🥣', label: 'Feed', cls: 'bg-sage-bg text-sage-ink border-sage-border' },
  activity_recharge: { emoji: '⚡', label: 'Activity Recharge', cls: 'bg-ochre-bg text-ochre-ink border-ochre-border' },
  new_member_bonus: { emoji: '👋', label: 'New Member Bonus', cls: 'bg-accent-soft text-accent-ink border-accent-border' },
};

function formatCountdown(totalSecs) {
  const s = Math.max(0, Number(totalSecs) || 0);
  if (s === 0) return 'Expiring now';
  const hrs = Math.floor(s / 3600);
  const mins = Math.floor((s % 3600) / 60);
  if (hrs > 0) return `${hrs}h ${mins}m left`;
  if (mins > 0) return `${mins}m left`;
  return `${s}s left`;
}

function summarizeActionDetail(action) {
  const d = action.detail || {};
  switch (action.action_type) {
    case 'feed':
      return `+${d.actual_added_minutes ?? d.extension_minutes ?? 0}m · feeding #${d.total_feedings ?? '?'}${d.escalated ? ` (escalated to ${d.chaos_level}!)` : ''}`;
    case 'gift':
      return d.ammo_name ? `Dropped ${d.ammo_name} ×${d.quantity ?? 1}` : 'Dropped special ammo';
    case 'blessing':
      return d.summary ? String(d.summary).replace(/\*\*/g, '') : `+${d.xp_awarded ?? 15} XP`;
    case 'splat':
      return d.splatted_role_applied ? 'Applied 30m 🍅 Splatted role' : 'Splatted';
    case 'activity_recharge':
      return `${d.unique_chatters ?? 5} active chatters · +${d.added_minutes ?? 10}m`;
    case 'new_member_bonus':
      return `+${d.added_minutes ?? 30}m welcome boost`;
    default:
      return 'Thunderous honk';
  }
}

function ChaosBadge({ level, emoji, label }) {
  const cls = CHAOS_BADGE_STYLES[level] || CHAOS_BADGE_STYLES.normal;
  return (
    <span className={`inline-flex items-center gap-1 px-2.5 py-0.5 rounded-md font-mono text-[11px] font-semibold uppercase tracking-wide border ${cls}`}>
      <span aria-hidden="true">{emoji || '🪿'}</span>
      {label || level}
    </span>
  );
}

function ActionBadge({ type }) {
  const meta = ACTION_BADGES[type] || {
    emoji: '🪿',
    label: type,
    cls: 'bg-inset text-ink-secondary border-line',
  };
  return (
    <span className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-medium border ${meta.cls}`}>
      <span aria-hidden="true">{meta.emoji}</span>
      {meta.label}
    </span>
  );
}

function GooseEvents({ user }) {
  const toast = useToast();
  const { textChannels, getChannel } = useGuildMetadata();
  const { openDossier } = useDossier();
  const caps = user?.capabilities;
  const isAdmin = Boolean(caps && caps.is_admin);
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));

  const [tab, setTab] = useState('live');
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);

  // Live + settings state
  const [active, setActive] = useState(null);
  const [recentActions, setRecentActions] = useState([]);
  const [settings, setSettings] = useState(null);

  // History state
  const [history, setHistory] = useState([]);
  const [historyTotal, setHistoryTotal] = useState(0);
  const [historyOffset, setHistoryOffset] = useState(0);

  // Action drilldown modal state
  const [detailRampageId, setDetailRampageId] = useState(null);
  const [detailData, setDetailData] = useState(null);
  const [detailOffset, setDetailOffset] = useState(0);
  const [detailLoading, setDetailLoading] = useState(false);

  // Admin force-spawn / force-end dialogs
  const [spawnDialogOpen, setSpawnDialogOpen] = useState(false);
  const [spawnChannelOverride, setSpawnChannelOverride] = useState('');
  const [endDialogOpen, setEndDialogOpen] = useState(false);
  const [endPostGazette, setEndPostGazette] = useState(true);
  const [actionBusy, setActionBusy] = useState(false);

  // Settings form state
  const [form, setForm] = useState(null);
  const [savingSettings, setSavingSettings] = useState(false);

  // Member arsenal lookup state
  const [memberQuery, setMemberQuery] = useState('');
  const [memberHits, setMemberHits] = useState([]);
  const [memberSearching, setMemberSearching] = useState(false);
  const [arsenalData, setArsenalData] = useState(null);
  const [arsenalLoading, setArsenalLoading] = useState(false);
  const fieldId = useId();
  const tabRefs = useRef([]);
  const activeGuard = useAbortableRequest();
  const historyGuard = useAbortableRequest();
  const detailGuard = useAbortableRequest();
  const searchGuard = useAbortableRequest();
  const arsenalGuard = useAbortableRequest();

  const detailModalRef = useRef(null);

  useFocusTrap(detailModalRef, detailRampageId != null);
  useModalEscape(detailRampageId != null, () => setDetailRampageId(null), false);

  const syncSettingsForm = useCallback((cfg) => {
    if (!cfg) return;
    setForm({
      enabled: Boolean(cfg.enabled),
      channel_id: cfg.channel_id || '',
      spawn_chance_pct: String(Number(((cfg.spawn_chance ?? 0.025) * 100).toFixed(2))),
      base_duration_minutes: String(cfg.base_duration_minutes ?? 120),
      max_duration_minutes: String(cfg.max_duration_minutes ?? 360),
      feed_cooldown_seconds: String(cfg.feed_cooldown_seconds ?? 300),
      action_interval_min_minutes: String(cfg.action_interval_min_minutes ?? 5),
      action_interval_max_minutes: String(cfg.action_interval_max_minutes ?? 15),
      ammo_expiry_hours: String(cfg.ammo_expiry_hours ?? 72),
      footprints_enabled: Boolean(cfg.footprints_enabled),
      new_member_bonus_enabled: Boolean(cfg.new_member_bonus_enabled),
    });
  }, []);

  const loadActive = useCallback(
    async (isRefresh = false, syncForm = false) => {
      const { signal, isCurrent } = activeGuard.begin();
      try {
        if (!isRefresh) setLoading(true);
        setError(null);
        const activeRes = await apiFetch('/api/goose/active', { signal });
        if (!isCurrent()) return;
        setActive(activeRes.active || null);
        setRecentActions(activeRes.recent_actions || []);
        setSettings(activeRes.settings || null);
        if (syncForm && activeRes.settings) {
          syncSettingsForm(activeRes.settings);
        }
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (isRefresh) toast.error(err.message);
        else setError(err.message);
      } finally {
        if (isCurrent() && !isRefresh) setLoading(false);
      }
    },
    [syncSettingsForm, toast, activeGuard]
  );

  const loadHistory = useCallback(
    async (isRefresh = false) => {
      const { signal, isCurrent } = historyGuard.begin();
      try {
        const historyRes = await apiFetch(
          `/api/goose/history?limit=${HISTORY_PAGE_SIZE}&offset=${historyOffset}`,
          { signal }
        );
        if (!isCurrent()) return;
        const total = historyRes.total || 0;
        if (historyOffset > 0 && historyOffset >= total) {
          const clamped =
            total > 0 ? Math.floor((total - 1) / HISTORY_PAGE_SIZE) * HISTORY_PAGE_SIZE : 0;
          setHistoryOffset(clamped);
          return;
        }
        setHistory(historyRes.rampages || []);
        setHistoryTotal(total);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (isRefresh) toast.error(err.message);
        else setError((prev) => prev || err.message);
      }
    },
    [historyOffset, toast, historyGuard]
  );

  const loadOverviewAndHistory = useCallback(
    async (isRefresh = false, syncForm = false) => {
      if (isRefresh) setRefreshing(true);
      try {
        await Promise.all([loadActive(isRefresh, syncForm), loadHistory(isRefresh)]);
      } finally {
        if (isRefresh) setRefreshing(false);
      }
    },
    [loadActive, loadHistory]
  );

  // Initial load of active state + settings form hydration (runs once, never overwritten by history pagination)
  useEffect(() => {
    loadActive(false, true);
  }, [loadActive]);

  // History loads independently when historyOffset changes
  useEffect(() => {
    loadHistory(false);
  }, [loadHistory]);

  // Live 15s auto-poll while a goose is actively rampaging on the Live tab.
  useEffect(() => {
    if (!active || tab !== 'live') return undefined;
    let inFlight = false;
    const timer = window.setInterval(async () => {
      if (document.hidden || inFlight) return;
      inFlight = true;
      try {
        await loadOverviewAndHistory(true, false);
      } finally {
        inFlight = false;
      }
    }, 15_000);
    return () => window.clearInterval(timer);
  }, [active, tab, loadOverviewAndHistory]);

  const loadRampageDetail = useCallback(
    async (rampageId, offset = 0) => {
      const { signal, isCurrent } = detailGuard.begin();
      try {
        setDetailLoading(true);
        const res = await apiFetch(
          `/api/goose/history/${rampageId}?limit=${DETAIL_PAGE_SIZE}&offset=${offset}`,
          { signal }
        );
        if (!isCurrent()) return;
        setDetailData(res);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        toast.error(`Couldn't load rampage log: ${err.message}`);
      } finally {
        if (isCurrent()) setDetailLoading(false);
      }
    },
    [toast, detailGuard]
  );

  const openRampageDetail = (rampageId) => {
    setDetailRampageId(rampageId);
    setDetailOffset(0);
    setDetailData(null);
  };

  useEffect(() => {
    if (detailRampageId != null) {
      loadRampageDetail(detailRampageId, detailOffset);
    } else {
      detailGuard.abort();
    }
  }, [detailRampageId, detailOffset, loadRampageDetail, detailGuard]);

  const handleForceSpawn = async () => {
    try {
      setActionBusy(true);
      const body = {};
      if (spawnChannelOverride) body.channel_id = spawnChannelOverride;
      const res = await apiFetch('/api/goose/force-spawn', {
        method: 'POST',
        body: JSON.stringify(body),
      });
      toast.success(`🪿 Summoned ${res.rampage.goose_name}!`);
      setSpawnDialogOpen(false);
      setSpawnChannelOverride('');
      await loadOverviewAndHistory(true, false);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setActionBusy(false);
    }
  };

  const handleForceEnd = async () => {
    try {
      setActionBusy(true);
      const res = await apiFetch('/api/goose/force-end', {
        method: 'POST',
        body: JSON.stringify({ post_gazette: endPostGazette }),
      });
      toast.success(
        `Ended rampage for ${res.gazette.rampage.goose_name}${endPostGazette ? ' and posted The Goose Gazette' : ''}.`
      );
      setEndDialogOpen(false);
      await loadOverviewAndHistory(true, false);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setActionBusy(false);
    }
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    if (!form) return;
    try {
      setSavingSettings(true);
      const rawSpawnChance = String(form.spawn_chance_pct ?? '');
      if (rawSpawnChance.trim() === '') {
        toast.error('Spawn chance is required (enter a value between 0% and 100%).');
        return;
      }
      const pct = Number(rawSpawnChance);
      if (!Number.isFinite(pct) || pct < 0 || pct > 100) {
        toast.error('Spawn chance must be between 0% and 100%.');
        return;
      }
      const saved = await apiFetch('/api/goose/settings', {
        method: 'PUT',
        body: JSON.stringify({
          enabled: form.enabled,
          channel_id: form.channel_id || null,
          spawn_chance: pct / 100,
          base_duration_minutes: Number(form.base_duration_minutes),
          max_duration_minutes: Number(form.max_duration_minutes),
          feed_cooldown_seconds: Number(form.feed_cooldown_seconds),
          action_interval_min_minutes: Number(form.action_interval_min_minutes),
          action_interval_max_minutes: Number(form.action_interval_max_minutes),
          ammo_expiry_hours: Number(form.ammo_expiry_hours),
          footprints_enabled: form.footprints_enabled,
          new_member_bonus_enabled: form.new_member_bonus_enabled,
        }),
      });
      setSettings(saved);
      syncSettingsForm(saved);
      toast.success('Goose Chaos Event settings saved.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSavingSettings(false);
    }
  };

  const handleMemberSearch = async (e) => {
    e.preventDefault();
    const q = memberQuery.trim();
    if (!q) return;
    if (/^\d{15,22}$/.test(q)) {
      await loadMemberArsenal(q);
      return;
    }
    const { signal, isCurrent } = searchGuard.begin();
    try {
      setMemberSearching(true);
      const res = await apiFetch(
        `/api/members/directory?q=${encodeURIComponent(q)}&limit=10`,
        { signal }
      );
      if (!isCurrent()) return;
      const hits = res.members || [];
      setMemberHits(hits);
      if (hits.length === 1) {
        await loadMemberArsenal(hits[0].id);
      }
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message);
    } finally {
      if (isCurrent()) setMemberSearching(false);
    }
  };

  const loadMemberArsenal = async (userId) => {
    const { signal, isCurrent } = arsenalGuard.begin();
    try {
      setArsenalLoading(true);
      const res = await apiFetch(`/api/goose/arsenal/${encodeURIComponent(userId)}`, { signal });
      if (!isCurrent()) return;
      setArsenalData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message);
    } finally {
      if (isCurrent()) setArsenalLoading(false);
    }
  };

  const configuredChannel = settings?.channel_id ? getChannel(settings.channel_id) : null;

  const progressPct = active
    ? active.next_chaos_threshold
      ? Math.min(100, Math.round((active.total_feedings / active.next_chaos_threshold) * 100))
      : 100
    : 0;

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'status',
        label: 'Status',
        value: active ? active.chaos_label || 'LIVE' : settings?.enabled === false ? 'Paused' : 'Standby',
        tone: active ? 'warning' : settings?.enabled === false ? 'neutral' : 'success',
      },
      {
        id: 'live-metric',
        label: active ? 'Live Feeds' : 'Spawn Odds',
        value: active
          ? formatNumber(active.total_feedings)
          : settings
            ? `${(settings.spawn_chance * 100).toFixed(1)}%`
            : '-',
        tone: active ? 'success' : 'accent',
      },
      {
        id: 'history',
        label: 'Rampages',
        value: formatNumber(historyTotal),
        tone: 'neutral',
      },
      {
        id: 'channel',
        label: 'Channel',
        value: configuredChannel ? `#${configuredChannel.name}` : 'Triggering',
        tone: configuredChannel ? 'accent' : 'warning',
      },
    ],
    [active, settings, historyTotal, configuredChannel]
  );

  const gooseTabs = useMemo(
    () => [
      {
        id: 'live',
        label: 'Live Control & History',
        icon: FireIcon,
        badge: active ? 'LIVE' : formatNumber(historyTotal),
        urgent: Boolean(active),
      },
      {
        id: 'arsenal',
        label: 'Member Arsenal & Stats',
        icon: MagnifyingGlassIcon,
        badge: null,
        urgent: false,
      },
      {
        id: 'settings',
        label: 'Settings',
        icon: Cog6ToothIcon,
        badge: settings && !settings.enabled ? 'PAUSED' : null,
        urgent: Boolean(settings && !settings.enabled),
      },
    ],
    [active, historyTotal, settings]
  );

  return (
    <PageGuideLayout
      pageKey="goose"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Goose Chaos Events"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {isAdmin && !active && (
                <button
                  type="button"
                  disabled={settings && !settings.enabled}
                  title={
                    settings && !settings.enabled
                      ? 'Enable Goose Chaos Events in Settings before force-spawning'
                      : undefined
                  }
                  onClick={() => {
                    setSpawnChannelOverride(settings?.channel_id || '');
                    setSpawnDialogOpen(true);
                  }}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50 disabled:cursor-not-allowed"
                >
                  <SparklesIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Force Spawn
                </button>
              )}
              {isAdmin && active && (
                <button
                  type="button"
                  onClick={() => {
                    setEndPostGazette(true);
                    setEndDialogOpen(true);
                  }}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  <StopCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Force End
                </button>
              )}
              <button
                type="button"
                disabled={refreshing}
                onClick={() => loadOverviewAndHistory(true, false)}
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
      <div className="space-y-5">
        {/* Asymmetric Synthesis Dispatch Header */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section
            aria-label="Goose Chaos Events summary"
            className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card"
          >
            <div className="lg:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
              <div>
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                  Goose Chaos Events
                </h1>
                <p className="text-sm text-ink-secondary mt-1 max-w-md leading-relaxed">
                  Monitor live wild goose rampages, summon or end events, inspect member 72h special ammo, and tune chaos rules.
                </p>
              </div>
            </div>

            <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              {[
                {
                  id: 'status',
                  label: 'Event Status',
                  value: active
                    ? formatCountdown(active.remaining_seconds)
                    : settings?.enabled === false
                      ? 'Paused'
                      : 'Standby',
                  hint: active ? active.goose_name : 'Live control',
                  toneClass: active
                    ? 'text-ochre-ink'
                    : settings?.enabled === false
                      ? 'text-ink-muted'
                      : 'text-sage-ink',
                  active: tab === 'live',
                  onClick: () => setTab('live'),
                },
                {
                  id: 'history',
                  label: 'Rampages',
                  value: formatNumber(historyTotal),
                  hint: 'Recorded logs',
                  toneClass: 'text-ink-muted',
                  active: false,
                  onClick: () => setTab('live'),
                },
                {
                  id: 'arsenal',
                  label: 'Ammo Expiry',
                  value: settings ? `${settings.ammo_expiry_hours ?? 72}h` : '72h',
                  hint: 'Inspect arsenals',
                  toneClass: 'text-accent-ink',
                  active: tab === 'arsenal',
                  onClick: () => setTab('arsenal'),
                },
                {
                  id: 'settings',
                  label: 'Spawn Odds',
                  value: settings ? `${(settings.spawn_chance * 100).toFixed(1)}%` : '-',
                  hint: configuredChannel ? `#${configuredChannel.name}` : 'No channel set',
                  toneClass: configuredChannel ? 'text-sage-ink' : 'text-ochre-ink',
                  active: tab === 'settings',
                  onClick: () => setTab('settings'),
                },
              ].map((cell) => (
                <button
                  key={cell.id}
                  type="button"
                  onClick={cell.onClick}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                    cell.active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    {cell.label}
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums truncate">
                    {cell.value}
                  </span>
                  <span className={`text-xs font-medium truncate ${cell.toneClass}`}>
                    {cell.hint}
                  </span>
                </button>
              ))}
            </div>
          </section>
        </div>

        {/* Architectural Hairline Tab Strip */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Goose events sections"
        >
          {gooseTabs.map((t, idx) => {
            const Icon = t.icon;
            const isCurrent = tab === t.id;
            return (
              <button
                key={t.id}
                id={`${fieldId}-tab-${t.id}`}
                ref={(el) => {
                  tabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={isCurrent}
                aria-controls={`${fieldId}-panel-${t.id}`}
                tabIndex={isCurrent ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(e, gooseTabs, idx, (next) => setTab(next.id), tabRefs)
                }
                onClick={() => setTab(t.id)}
                className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                  isCurrent
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <Icon className="h-4 w-4 shrink-0" aria-hidden="true" />
                <span>{t.label}</span>
                {t.badge !== null && (
                  <span
                    className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                      t.urgent
                        ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                        : isCurrent
                          ? 'bg-accent-soft text-accent-ink'
                          : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {t.badge}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {loading && !settings ? (
          <div className="text-sm text-ink-muted py-8">Loading Goose Chaos Events...</div>
        ) : error && !settings ? (
          <div
            role="alert"
            className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
          >
            <span>Couldn&apos;t load Goose data: {error}</span>
            <button
              type="button"
              onClick={() => loadOverviewAndHistory(false, true)}
              className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
            >
              Try Again
            </button>
          </div>
        ) : null}

        {/* TAB 1: LIVE CONTROL & HISTORY */}
        {tab === 'live' && settings && (
          <div
            id={`${fieldId}-panel-live`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-live`}
            className="space-y-6"
          >
            {!settings.enabled && (
              <div className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-sm text-ochre-ink flex flex-wrap items-center justify-between gap-2">
                <span>
                  Goose Chaos Events are currently <strong>paused</strong>. Natural spawns and{' '}
                  <code className="font-mono">/goose</code> actions are disabled until{' '}
                  {isAdmin ? 're-enabled in Settings.' : 'an admin re-enables them in Settings.'}
                </span>
                {isAdmin && (
                  <button
                    type="button"
                    onClick={() => setTab('settings')}
                    className="text-xs font-semibold underline text-ochre-ink hover:opacity-80"
                  >
                    Open Settings
                  </button>
                )}
              </div>
            )}

            {/* Active Rampage Ledger OR All-Clear Strip */}
            {active ? (
              <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                <div className="px-5 py-4 bg-band-apricot flex flex-wrap items-center justify-between gap-3">
                  <div className="flex items-center gap-3 min-w-0">
                    <span className="text-2xl shrink-0" aria-hidden="true">🪿</span>
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="font-display text-lg font-extrabold text-band-apricot-ink">
                          {active.goose_name}
                        </h2>
                        <ChaosBadge
                          level={active.chaos_level}
                          emoji={active.chaos_emoji}
                          label={active.chaos_label}
                        />
                      </div>
                      <p className="text-xs text-band-apricot-muted mt-0.5">
                        Rampage <span className="font-mono">#{active.id}</span> · Unleashed by{' '}
                        <span className="font-semibold text-band-apricot-ink">{active.harvester_name}</span> (
                        {active.spawn_source.replace(/_/g, ' ')})
                      </p>
                    </div>
                  </div>
                  <div className="inline-flex items-center gap-2 font-mono text-xs font-semibold tabular-nums text-band-apricot-ink bg-band-apricot-surface px-3 py-1.5 rounded-lg border border-band-apricot-line">
                    <ClockIcon className="h-4 w-4 text-band-apricot-accent" aria-hidden="true" />
                    <span>{formatCountdown(active.remaining_seconds)}</span>
                  </div>
                </div>

                {/* Chaos Progress Strip */}
                <div className="bg-card px-5 py-4">
                  <div className="flex items-center justify-between text-xs mb-1.5">
                    <span className="text-ink-secondary font-medium">
                      {active.next_chaos_level
                        ? `Feedings Progress toward ${active.next_chaos_level}`
                        : 'Maximum Legendary Chaos Reached!'}
                    </span>
                    <span className="font-mono text-ink-secondary tabular-nums">
                      {active.next_chaos_threshold
                        ? `${active.total_feedings} / ${active.next_chaos_threshold} feeds`
                        : `${active.total_feedings} feeds (MAX)`}
                    </span>
                  </div>
                  <div className="w-full h-2.5 bg-inset rounded-full overflow-hidden border border-line">
                    <div
                      className="h-full bg-band-apricot-fill transition-all duration-300"
                      style={{ width: `${progressPct}%` }}
                    />
                  </div>
                </div>

                {/* Live KPI Hairline Cells */}
                <div className="grid grid-cols-2 md:grid-cols-4 divide-y md:divide-y-0 divide-x divide-line bg-inset/25">
                  <div className="px-4 py-3.5">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Feedings
                    </p>
                    <p className="font-mono text-xl font-bold text-sage-ink mt-1 tabular-nums">
                      {formatNumber(active.total_feedings)}
                    </p>
                  </div>
                  <div className="px-4 py-3.5">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Chaos Actions
                    </p>
                    <p className="font-mono text-xl font-bold text-ochre-ink mt-1 tabular-nums">
                      {formatNumber(active.total_actions)}
                    </p>
                  </div>
                  <div className="px-4 py-3.5">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Started
                    </p>
                    <p className="text-sm font-medium text-ink mt-1.5">
                      <TimeDisplay value={active.started_at} />
                    </p>
                  </div>
                  <div className="px-4 py-3.5">
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Expires
                    </p>
                    <p className="text-sm font-medium text-ink mt-1.5">
                      <TimeDisplay value={active.expires_at} mode="local" />
                    </p>
                  </div>
                </div>

                {/* Recent Actions Feed */}
                <div className="bg-card divide-y divide-line">
                  <div className="px-5 py-3 bg-inset/40 flex items-center justify-between gap-2">
                    <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Recent Activity (Live Feed)
                    </h3>
                    <button
                      type="button"
                      onClick={() => openRampageDetail(active.id)}
                      className="text-xs font-semibold text-accent-ink hover:underline"
                    >
                      View full action log →
                    </button>
                  </div>
                  {recentActions.length === 0 ? (
                    <p className="px-5 py-4 text-xs text-ink-muted">
                      Waiting for the goose&apos;s first move or first feeding...
                    </p>
                  ) : (
                    <div className="divide-y divide-line">
                      {recentActions.map((a) => (
                        <div
                          key={a.id}
                          className="px-5 py-3 flex flex-wrap items-center justify-between gap-2 text-xs hover:bg-hover/50 transition-colors"
                        >
                          <div className="flex flex-wrap items-center gap-2">
                            <ActionBadge type={a.action_type} />
                            {a.actor_name && (
                              <span className="text-ink font-semibold">{a.actor_name}</span>
                            )}
                            {a.target_name && (
                              <span className="text-ink-secondary">
                                → <span className="font-semibold text-ink">{a.target_name}</span>
                              </span>
                            )}
                            <span className="text-ink-muted">{summarizeActionDetail(a)}</span>
                          </div>
                          <TimeDisplay value={a.created_at} className="text-ink-muted font-mono" />
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </section>
            ) : (
              <section className="wlm-ledger rounded-xl bg-card p-5 sm:p-6 flex flex-wrap items-center justify-between gap-4">
                <div className="flex items-start gap-3">
                  <span className="text-2xl shrink-0" aria-hidden="true">🪿</span>
                  <div>
                    <h2 className="font-display text-base font-bold text-ink">
                      All Clear: No Goose Active
                    </h2>
                    <p className="text-sm text-ink-secondary mt-1 leading-relaxed">
                      Spontaneous spawns roll at{' '}
                      <strong className="font-mono text-ink tabular-nums">
                        {(settings.spawn_chance * 100).toFixed(1)}%
                      </strong>{' '}
                      on <code className="font-mono text-accent-ink">/tomato</code>,{' '}
                      <code className="font-mono text-accent-ink">/basil</code>, and{' '}
                      <code className="font-mono text-accent-ink">/caprese</code> plays.
                      {configuredChannel ? (
                        <>
                          {' '}
                          Broadcasts &amp; Gazettes post in{' '}
                          <strong className="font-mono text-accent-ink">#{configuredChannel.name}</strong>.
                        </>
                      ) : (
                        <span className="text-ochre-ink font-medium">
                          {' '}
                          No dedicated Goose channel set yet (natural spawns will use the triggering channel).
                        </span>
                      )}
                    </p>
                  </div>
                </div>
                {isAdmin && !configuredChannel && (
                  <button
                    type="button"
                    onClick={() => setTab('settings')}
                    className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border"
                  >
                    Pick Goose Channel
                  </button>
                )}
              </section>
            )}

            {/* Rampage History Table */}
            <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-card px-5 py-4 flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h3 className="font-display text-base font-bold text-ink">Rampage History</h3>
                  <p className="text-xs text-ink-muted">
                    {formatNumber(historyTotal)} recorded rampage{historyTotal === 1 ? '' : 's'} · Click any row to inspect the full action log
                  </p>
                </div>
                {(historyOffset > 0 || historyTotal > HISTORY_PAGE_SIZE) && (
                  <div className="flex items-center gap-2 text-xs">
                    <button
                      type="button"
                      disabled={historyOffset === 0}
                      onClick={() => setHistoryOffset((o) => Math.max(0, o - HISTORY_PAGE_SIZE))}
                      className="wlm-pressable px-2.5 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                    >
                      Previous
                    </button>
                    <span className="font-mono text-ink-muted tabular-nums">
                      {Math.min(historyOffset + 1, historyTotal)}-
                      {Math.min(historyOffset + HISTORY_PAGE_SIZE, historyTotal)} of{' '}
                      {formatNumber(historyTotal)}
                    </span>
                    <button
                      type="button"
                      disabled={historyOffset + HISTORY_PAGE_SIZE >= historyTotal}
                      onClick={() => setHistoryOffset((o) => o + HISTORY_PAGE_SIZE)}
                      className="wlm-pressable px-2.5 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                    >
                      Next
                    </button>
                  </div>
                )}
              </div>

              <div className="bg-card">
                {history.length === 0 ? (
                  <p className="p-8 text-center text-sm text-ink-muted">
                    {isAdmin ? (
                      <>
                        No goose rampages recorded yet. Click <strong className="text-ink">Force Spawn</strong> to summon the first visitor!
                      </>
                    ) : (
                      <>
                        No goose rampages recorded yet. Wild geese spawn spontaneously during Tomato, Basil, and Caprese games, or an admin can summon one.
                      </>
                    )}
                  </p>
                ) : (
                  <div className="overflow-x-auto">
                    <table className="w-full text-left text-sm">
                      <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted border-b border-line">
                        <tr>
                          <th className="py-3 px-4">Goose</th>
                          <th className="py-3 px-4">Peak Chaos</th>
                          <th className="py-3 px-4 text-right">Feeds</th>
                          <th className="py-3 px-4 text-right">Actions</th>
                          <th className="py-3 px-4">Nemesis / Champion</th>
                          <th className="py-3 px-4">Started</th>
                          <th className="py-3 px-4">Ended</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-line">
                        {history.map((r) => (
                          <tr
                            key={r.id}
                            onClick={() => openRampageDetail(r.id)}
                            className="hover:bg-hover/60 cursor-pointer transition-colors"
                          >
                            <td className="py-3 px-4">
                              <button
                                type="button"
                                aria-label={`Inspect action log for ${r.goose_name}`}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  openRampageDetail(r.id);
                                }}
                                className="text-left font-semibold text-ink hover:text-accent-ink hover:underline transition-colors"
                              >
                                {r.goose_name}
                              </button>
                              <p className="text-xs text-ink-muted">by {r.harvester_name}</p>
                            </td>
                            <td className="py-3 px-4">
                              <ChaosBadge
                                level={r.chaos_level}
                                emoji={r.chaos_emoji}
                                label={r.chaos_label}
                              />
                            </td>
                            <td className="py-3 px-4 text-right font-mono font-semibold text-ink tabular-nums">
                              {formatNumber(r.total_feedings)}
                            </td>
                            <td className="py-3 px-4 text-right font-mono font-semibold text-ink tabular-nums">
                              {formatNumber(r.total_actions)}
                            </td>
                            <td className="py-3 px-4 text-xs text-ink-secondary space-y-0.5">
                              <div>🎯 {r.nemesis_name || '-'}</div>
                              <div>🏆 {r.champion_name || '-'}</div>
                            </td>
                            <td className="py-3 px-4 text-xs text-ink-secondary">
                              <TimeDisplay value={r.started_at} />
                            </td>
                            <td className="py-3 px-4 text-xs">
                              {r.ended_at ? (
                                <TimeDisplay value={r.ended_at} className="text-ink-secondary" />
                              ) : (
                                <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold uppercase bg-ochre-bg text-ochre-ink border border-ochre-border">
                                  <BoltIcon className="h-3 w-3" aria-hidden="true" /> Active
                                </span>
                              )}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </section>
          </div>
        )}

        {/* TAB 2: MEMBER ARSENAL & STATS LOOKUP */}
        {tab === 'arsenal' && (
          <div
            id={`${fieldId}-panel-arsenal`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-arsenal`}
            className="space-y-6"
          >
            <section className="wlm-ledger rounded-xl bg-card p-5 space-y-3">
              <div>
                <h2 className="font-display text-base font-bold text-ink">
                  Inspect Member Goose Arsenal &amp; Stats
                </h2>
                <p className="text-xs text-ink-muted mt-0.5">
                  Search by member name or paste a Discord user ID to inspect active 72-hour Goose Ammo and lifetime Goose stats.
                </p>
              </div>
              <form onSubmit={handleMemberSearch} className="flex flex-wrap gap-2">
                <input
                  type="text"
                  aria-label="Search display name, username, or Discord user ID"
                  value={memberQuery}
                  onChange={(e) => setMemberQuery(e.target.value)}
                  placeholder="Search display name, @username, or Discord user ID..."
                  className="flex-1 min-w-[220px] rounded-lg bg-canvas border border-line px-3.5 py-2 text-sm text-ink placeholder:text-ink-muted"
                />
                <button
                  type="submit"
                  disabled={memberSearching || !memberQuery.trim()}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  <MagnifyingGlassIcon className="h-4 w-4" aria-hidden="true" />
                  {memberSearching ? 'Searching...' : 'Look Up'}
                </button>
              </form>

              {memberHits.length > 0 && (
                <div className="pt-1 flex flex-wrap gap-2">
                  {memberHits.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => loadMemberArsenal(m.id)}
                      className="wlm-pressable inline-flex items-center gap-2 px-3 py-1.5 rounded-lg bg-canvas hover:bg-hover border border-line text-xs text-ink"
                    >
                      {m.avatar_url && (
                        <img
                          src={m.avatar_url}
                          alt=""
                          className="h-5 w-5 rounded-full border border-line"
                        />
                      )}
                      <span className="font-semibold">{m.display_name}</span>
                    </button>
                  ))}
                </div>
              )}
            </section>

            {arsenalLoading && (
              <div className="text-sm text-ink-muted py-4">Loading member Goose profile...</div>
            )}

            {arsenalData && !arsenalLoading && (
              <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                <div className="bg-card px-5 py-4 flex flex-wrap items-center justify-between gap-3">
                  <div className="flex items-center gap-3">
                    {arsenalData.avatar_url && (
                      <img
                        src={arsenalData.avatar_url}
                        alt={arsenalData.display_name}
                        className="h-11 w-11 rounded-full border border-line"
                      />
                    )}
                    <div>
                      <h3 className="font-display text-lg font-bold text-ink">
                        {arsenalData.display_name}
                      </h3>
                      <p className="text-xs font-mono text-ink-muted">{arsenalData.user_id}</p>
                    </div>
                  </div>
                  {canModerate && (
                    <button
                      type="button"
                      onClick={() => openDossier(arsenalData.user_id)}
                      className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover border border-line text-accent-ink"
                    >
                      Open Staff Dossier
                    </button>
                  )}
                </div>

                {/* Lifetime Goose Stats Hairline Strip */}
                <div className="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-7 divide-y lg:divide-y-0 divide-x divide-line bg-inset/25">
                  {[
                    { label: 'Splatted', value: arsenalData.stats.total_times_splatted, cls: 'text-clay-ink' },
                    { label: 'Gifts', value: arsenalData.stats.total_gifts_received, cls: 'text-sage-ink' },
                    { label: 'Blessings', value: arsenalData.stats.total_blessings_received, cls: 'text-sunbeam-ink' },
                    { label: 'Feedings', value: arsenalData.stats.total_feedings, cls: 'text-sage-ink' },
                    { label: 'Nemesis', value: arsenalData.stats.times_as_nemesis, cls: 'text-clay-ink' },
                    { label: 'Champion', value: arsenalData.stats.times_as_champion, cls: 'text-ochre-ink' },
                    { label: 'Witnessed', value: arsenalData.stats.rampages_witnessed, cls: 'text-accent-ink' },
                  ].map((s) => (
                    <div key={s.label} className="px-3.5 py-3 text-center">
                      <p className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted">
                        {s.label}
                      </p>
                      <p className={`font-mono text-lg font-bold mt-1 tabular-nums ${s.cls}`}>
                        {formatNumber(s.value)}
                      </p>
                    </div>
                  ))}
                </div>

                {/* Active 72h Arsenal */}
                <div className="bg-card divide-y divide-line">
                  <div className="px-5 py-3 bg-inset/40">
                    <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                      Active 72-Hour Special Ammo
                    </h4>
                  </div>
                  {arsenalData.items.length === 0 ? (
                    <p className="px-5 py-5 text-sm text-ink-muted">
                      No active Goose ammo in this member&apos;s arsenal right now.
                    </p>
                  ) : (
                    <div className="divide-y divide-line">
                      {arsenalData.items.map((item) => (
                        <div
                          key={item.id}
                          className="px-5 py-4 flex flex-wrap items-start justify-between gap-3 hover:bg-hover/50 transition-colors"
                        >
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="text-lg" aria-hidden="true">{item.emoji}</span>
                              <span className="font-semibold text-ink">{item.display_name}</span>
                              <span className="text-xs font-mono font-semibold px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border tabular-nums">
                                ×{item.quantity}
                              </span>
                              {item.remaining_uses != null && (
                                <span className="text-xs font-mono px-2 py-0.5 rounded-md bg-ochre-bg text-ochre-ink border border-ochre-border tabular-nums">
                                  {item.remaining_uses}{' '}
                                  {item.remaining_uses === 1 ? 'use' : 'uses'} left
                                </span>
                              )}
                            </div>
                            <p className="text-xs text-ink-secondary mt-1">{item.description}</p>
                            <p className="text-xs text-ink-muted mt-1.5">
                              Expires <TimeDisplay value={item.expires_at} className="text-ink font-medium" />
                              {item.expiring_soon && (
                                <span className="ml-2 text-ochre-ink font-semibold">⏰ Expiring soon</span>
                              )}
                            </p>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </section>
            )}
          </div>
        )}

        {/* TAB 3: GOOSE SETTINGS */}
        {tab === 'settings' && form && (
          <div
            id={`${fieldId}-panel-settings`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-settings`}
          >
            <form
              onSubmit={handleSaveSettings}
              className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line max-w-3xl"
            >
              <div className="bg-card px-6 py-4">
                <h2 className="font-display text-base font-bold text-ink">
                  Goose Chaos Event Settings
                </h2>
                <p className="text-xs text-ink-muted mt-0.5 leading-relaxed">
                  Configure where Goose Spawn Alerts, Watch Threads, and Gazettes appear, plus chaos pacing and spawn odds.
                  {!isAdmin && ' (Read-only. Admins can edit settings.)'}
                </p>
              </div>

              <label className="bg-inset/35 px-6 py-4 flex items-center justify-between gap-3 cursor-pointer">
                <div>
                  <p className="text-sm font-semibold text-ink">Enable Goose Chaos Events</p>
                  <p className="text-xs text-ink-muted">
                    Allow spontaneous Goose spawns and member{' '}
                    <code className="font-mono text-accent-ink">/goose</code> commands.
                  </p>
                </div>
                <input
                  type="checkbox"
                  disabled={!isAdmin}
                  checked={form.enabled}
                  onChange={(e) => setForm({ ...form, enabled: e.target.checked })}
                  className="h-5 w-5 rounded border-line bg-card accent-accent"
                />
              </label>

              <div className="bg-card p-6 grid grid-cols-1 md:grid-cols-2 gap-4">
                <div className="md:col-span-2">
                  <label htmlFor={`${fieldId}-channel`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Goose Chaos &amp; Gazette Channel
                  </label>
                  <select
                    id={`${fieldId}-channel`}
                    disabled={!isAdmin}
                    value={form.channel_id}
                    onChange={(e) => setForm({ ...form, channel_id: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink disabled:opacity-60"
                  >
                    <option value="">(Use triggering channel on natural spawns)</option>
                    {textChannels.map((ch) => (
                      <option key={ch.id} value={ch.id}>
                        #{ch.name} {ch.parent_name ? `(${ch.parent_name})` : ''}
                      </option>
                    ))}
                  </select>
                  <p className="text-xs text-ink-muted mt-1 leading-relaxed">
                    Spawn Alerts and the end-of-rampage Goose Gazette post here; periodic chaos actions run inside a public Goose Watch thread attached to the Spawn Alert.
                  </p>
                </div>

                <div>
                  <label htmlFor={`${fieldId}-spawn-chance`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Spawn Chance (%) per Tomato / Basil / Caprese Play
                  </label>
                  <input
                    id={`${fieldId}-spawn-chance`}
                    type="number"
                    step="0.1"
                    min="0"
                    max="100"
                    required
                    disabled={!isAdmin}
                    value={form.spawn_chance_pct}
                    onChange={(e) => setForm({ ...form, spawn_chance_pct: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                  <p className="text-xs text-ink-muted mt-1">Default: 2.5%</p>
                </div>

                <div>
                  <label htmlFor={`${fieldId}-ammo-expiry`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Special Ammo Expiry (Hours)
                  </label>
                  <input
                    id={`${fieldId}-ammo-expiry`}
                    type="number"
                    min="1"
                    max="720"
                    disabled={!isAdmin}
                    value={form.ammo_expiry_hours}
                    onChange={(e) => setForm({ ...form, ammo_expiry_hours: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                  <p className="text-xs text-ink-muted mt-1">Default: 72 hours (3 days)</p>
                </div>

                <div>
                  <label htmlFor={`${fieldId}-base-dur`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Base Rampage Duration (Minutes)
                  </label>
                  <input
                    id={`${fieldId}-base-dur`}
                    type="number"
                    min="15"
                    max="360"
                    disabled={!isAdmin}
                    value={form.base_duration_minutes}
                    onChange={(e) => setForm({ ...form, base_duration_minutes: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                </div>

                <div>
                  <label htmlFor={`${fieldId}-max-dur`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Maximum Rampage Cap (Minutes)
                  </label>
                  <input
                    id={`${fieldId}-max-dur`}
                    type="number"
                    min="15"
                    max="720"
                    disabled={!isAdmin}
                    value={form.max_duration_minutes}
                    onChange={(e) => setForm({ ...form, max_duration_minutes: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                </div>

                <div>
                  <label htmlFor={`${fieldId}-min-int`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Min Action Interval (Minutes)
                  </label>
                  <input
                    id={`${fieldId}-min-int`}
                    type="number"
                    min="1"
                    max="60"
                    disabled={!isAdmin}
                    value={form.action_interval_min_minutes}
                    onChange={(e) => setForm({ ...form, action_interval_min_minutes: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                </div>

                <div>
                  <label htmlFor={`${fieldId}-max-int`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Max Action Interval (Minutes)
                  </label>
                  <input
                    id={`${fieldId}-max-int`}
                    type="number"
                    min="1"
                    max="120"
                    disabled={!isAdmin}
                    value={form.action_interval_max_minutes}
                    onChange={(e) => setForm({ ...form, action_interval_max_minutes: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                </div>

                <div className="md:col-span-2">
                  <label htmlFor={`${fieldId}-feed-cd`} className="block text-xs font-medium text-ink-secondary mb-1.5">
                    Per-Member Feed Cooldown (Seconds)
                  </label>
                  <input
                    id={`${fieldId}-feed-cd`}
                    type="number"
                    min="30"
                    max="3600"
                    disabled={!isAdmin}
                    value={form.feed_cooldown_seconds}
                    onChange={(e) => setForm({ ...form, feed_cooldown_seconds: e.target.value })}
                    className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink font-mono tabular-nums disabled:opacity-60"
                  />
                  <p className="text-xs text-ink-muted mt-1">Default: 300 seconds (5 minutes)</p>
                </div>
              </div>

              <div className="bg-inset/25 grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line">
                <label className="px-6 py-4 flex items-center justify-between gap-3 cursor-pointer">
                  <div>
                    <p className="text-sm font-semibold text-ink">🪿 Chat Footprints</p>
                    <p className="text-xs text-ink-muted">
                      Occasionally react with 🪿 on chat messages during a rampage (rate-limited).
                    </p>
                  </div>
                  <input
                    type="checkbox"
                    disabled={!isAdmin}
                    checked={form.footprints_enabled}
                    onChange={(e) => setForm({ ...form, footprints_enabled: e.target.checked })}
                    className="h-5 w-5 rounded border-line bg-card accent-accent shrink-0"
                  />
                </label>

                <label className="px-6 py-4 flex items-center justify-between gap-3 cursor-pointer">
                  <div>
                    <p className="text-sm font-semibold text-ink">👋 New Member +30m Bonus</p>
                    <p className="text-xs text-ink-muted">
                      Extend active rampages by +30m when a new human joins the server.
                    </p>
                  </div>
                  <input
                    type="checkbox"
                    disabled={!isAdmin}
                    checked={form.new_member_bonus_enabled}
                    onChange={(e) => setForm({ ...form, new_member_bonus_enabled: e.target.checked })}
                    className="h-5 w-5 rounded border-line bg-card accent-accent shrink-0"
                  />
                </label>
              </div>

              {isAdmin && (
                <div className="bg-card px-6 py-4 flex justify-end">
                  <button
                    type="submit"
                    disabled={savingSettings}
                    className="wlm-pressable px-5 py-2.5 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                  >
                    {savingSettings ? 'Saving...' : 'Save Settings'}
                  </button>
                </div>
              )}
            </form>
          </div>
        )}
      </div>

      {/* Rampage Action Log Drilldown Modal */}
      {detailRampageId != null && (
        <ModalPortal>
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-4"
            role="dialog"
            aria-modal="true"
            aria-label="Rampage Action Log"
          >
          <div
            className="fixed inset-0 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            onClick={() => setDetailRampageId(null)}
            aria-hidden="true"
          />
          <div
            ref={detailModalRef}
            tabIndex={-1}
            className="wlm-popover relative z-10 w-full max-w-2xl max-h-[85vh] flex flex-col rounded-2xl overflow-hidden focus:outline-none"
          >
            <div className="px-5 py-4 border-b border-line bg-card flex items-center justify-between gap-3">
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="font-display text-base font-bold text-ink">
                    {detailData?.rampage?.goose_name || `Rampage #${detailRampageId}`}
                  </h3>
                  {detailData?.rampage && (
                    <ChaosBadge
                      level={detailData.rampage.chaos_level}
                      emoji={detailData.rampage.chaos_emoji}
                      label={detailData.rampage.chaos_label}
                    />
                  )}
                </div>
                {detailData && (
                  <p className="text-xs text-ink-muted mt-0.5">
                    {formatNumber(detailData.total_actions)} logged events · Unleashed by{' '}
                    {detailData.rampage.harvester_name}
                  </p>
                )}
              </div>
              <button
                type="button"
                onClick={() => setDetailRampageId(null)}
                className="wlm-pressable text-ink-muted hover:text-ink hover:bg-hover p-1.5 rounded-lg"
                aria-label="Close action log"
              >
                <XMarkIcon className="h-5 w-5" aria-hidden="true" />
              </button>
            </div>

            <div className="flex-1 overflow-y-auto bg-card">
              {detailLoading ? (
                <p className="p-5 text-sm text-ink-muted">Loading action log...</p>
              ) : !detailData || detailData.actions.length === 0 ? (
                <p className="p-5 text-sm text-ink-muted">No actions recorded for this rampage yet.</p>
              ) : (
                <div className="divide-y divide-line">
                  {detailData.actions.map((a) => (
                    <div
                      key={a.id}
                      className="px-5 py-3 flex flex-wrap items-center justify-between gap-2 text-xs hover:bg-hover/50 transition-colors"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <ActionBadge type={a.action_type} />
                        {a.actor_name && (
                          <span className="font-semibold text-ink">{a.actor_name}</span>
                        )}
                        {a.target_name && (
                          <span className="text-ink-secondary">
                            → <span className="font-semibold text-ink">{a.target_name}</span>
                          </span>
                        )}
                        <span className="text-ink-muted">{summarizeActionDetail(a)}</span>
                      </div>
                      <TimeDisplay value={a.created_at} className="text-ink-muted font-mono" />
                    </div>
                  ))}
                </div>
              )}
            </div>

            {detailData && detailData.total_actions > DETAIL_PAGE_SIZE && (
              <div className="px-5 py-3 border-t border-line flex items-center justify-between text-xs bg-inset/40">
                <span className="font-mono text-ink-muted tabular-nums">
                  Showing {Math.min(detailOffset + 1, detailData.total_actions)}-
                  {Math.min(detailOffset + DETAIL_PAGE_SIZE, detailData.total_actions)} of{' '}
                  {formatNumber(detailData.total_actions)}
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={detailOffset === 0}
                    onClick={() => setDetailOffset((o) => Math.max(0, o - DETAIL_PAGE_SIZE))}
                    className="wlm-pressable px-2.5 py-1 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={detailOffset + DETAIL_PAGE_SIZE >= detailData.total_actions}
                    onClick={() => setDetailOffset((o) => o + DETAIL_PAGE_SIZE)}
                    className="wlm-pressable px-2.5 py-1 rounded-lg bg-card hover:bg-hover border border-line text-ink font-semibold disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
          </div>
        </ModalPortal>
      )}

      {/* Force Spawn Dialog */}
      <ConfirmDialog
        open={spawnDialogOpen}
        variant="primary"
        title="Force Spawn a Wild Goose?"
        description="This immediately summons a new royal goose, posts a Spawn Alert with a Goose Watch thread, and starts periodic chaos actions."
        confirmLabel="Summon Goose"
        busy={actionBusy}
        onConfirm={handleForceSpawn}
        onCancel={() => setSpawnDialogOpen(false)}
      >
        <div>
          <label htmlFor={`${fieldId}-spawn-ch`} className="block text-xs font-medium text-ink-secondary mb-1.5">
            Target Broadcast Channel
          </label>
          <select
            id={`${fieldId}-spawn-ch`}
            value={spawnChannelOverride}
            onChange={(e) => setSpawnChannelOverride(e.target.value)}
            className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink"
          >
            <option value="">
              {configuredChannel
                ? `Default (#${configuredChannel.name})`
                : '(No channel: DB-only unless picked)'}
            </option>
            {textChannels.map((ch) => (
              <option key={ch.id} value={ch.id}>
                #{ch.name} {ch.parent_name ? `(${ch.parent_name})` : ''}
              </option>
            ))}
          </select>
        </div>
      </ConfirmDialog>

      {/* Force End Dialog */}
      <ConfirmDialog
        open={endDialogOpen}
        variant="danger"
        title="Force End Active Rampage?"
        description={`This immediately ends ${active?.goose_name || 'the active goose'}'s rampage, awards 72-hour Goose Crew ammo drops, and cleans up the temporary webhook.`}
        confirmLabel="End Rampage"
        busy={actionBusy}
        onConfirm={handleForceEnd}
        onCancel={() => setEndDialogOpen(false)}
      >
        <label className="flex items-center gap-2.5 text-sm text-ink cursor-pointer">
          <input
            type="checkbox"
            checked={endPostGazette}
            onChange={(e) => setEndPostGazette(e.target.checked)}
            className="h-4 w-4 rounded border-line bg-card accent-accent"
          />
          Post <strong>The Goose Gazette</strong> summary to Discord
        </label>
      </ConfirmDialog>
    </PageGuideLayout>
  );
}

export default GooseEvents;
