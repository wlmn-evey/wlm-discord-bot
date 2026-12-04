import React, { useCallback, useEffect, useId, useState } from 'react';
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
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useDossier } from '../context/DossierContext';
import { useToast } from '../context/ToastContext';
import { formatNumber } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';
import { useModalEscape } from '../components/modalStack';

const HISTORY_PAGE_SIZE = 15;
const DETAIL_PAGE_SIZE = 20;

const CHAOS_BADGE_STYLES = {
  normal: 'bg-purple-500/20 text-purple-200 border-purple-500/40',
  energized: 'bg-amber-500/20 text-amber-200 border-amber-500/40',
  rampage: 'bg-red-500/20 text-red-200 border-red-500/40',
  legendary: 'bg-yellow-500/25 text-yellow-200 border-yellow-400/60',
};

const ACTION_BADGES = {
  splat: { emoji: '🍅', label: 'Splat', cls: 'bg-red-500/20 text-red-200 border-red-500/40' },
  gift: { emoji: '🎁', label: 'Gift', cls: 'bg-emerald-500/20 text-emerald-200 border-emerald-500/40' },
  blessing: { emoji: '✨', label: 'Blessing', cls: 'bg-yellow-500/20 text-yellow-200 border-yellow-500/40' },
  honk: { emoji: '🎺', label: 'Honk', cls: 'bg-indigo-500/20 text-indigo-200 border-indigo-500/40' },
  feed: { emoji: '🥣', label: 'Feed', cls: 'bg-green-500/20 text-green-200 border-green-500/40' },
  activity_recharge: { emoji: '⚡', label: 'Activity Recharge', cls: 'bg-amber-500/20 text-amber-200 border-amber-500/40' },
  new_member_bonus: { emoji: '👋', label: 'New Member Bonus', cls: 'bg-teal-500/20 text-teal-200 border-teal-500/40' },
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
    <span className={`inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-xs font-semibold border ${cls}`}>
      <span aria-hidden="true">{emoji || '🪿'}</span>
      {label || level}
    </span>
  );
}

function ActionBadge({ type }) {
  const meta = ACTION_BADGES[type] || {
    emoji: '🪿',
    label: type,
    cls: 'bg-gray-700 text-gray-200 border-gray-600',
  };
  return (
    <span className={`inline-flex items-center gap-1 px-2 py-0.5 rounded text-xs font-medium border ${meta.cls}`}>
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
  const activeGuard = useAbortableRequest();
  const historyGuard = useAbortableRequest();
  const detailGuard = useAbortableRequest();
  const searchGuard = useAbortableRequest();
  const arsenalGuard = useAbortableRequest();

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
      const pct = Number(form.spawn_chance_pct);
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

  return (
    <PageGuideLayout
      pageKey="goose"
      title="Goose Chaos Events"
      subtitle="Monitor live wild goose rampages, summon or end events, inspect member 72h special ammo, and tune chaos rules."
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
              className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white transition disabled:opacity-50 disabled:cursor-not-allowed"
            >
              <SparklesIcon className="h-4 w-4" />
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
              className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-sm font-semibold bg-red-600 hover:bg-red-500 text-white transition"
            >
              <StopCircleIcon className="h-4 w-4" />
              Force End
            </button>
          )}
          <button
            type="button"
            disabled={refreshing}
            onClick={() => loadOverviewAndHistory(true, false)}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
          >
            <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>
      }
    >
      {/* Navigation Tabs */}
      <div
        className="flex flex-wrap gap-2 border-b border-gray-800 pb-3 mb-6"
        role="tablist"
        aria-label="Goose events sections"
      >
        {[
          { id: 'live', label: 'Live Control & History', icon: FireIcon },
          { id: 'arsenal', label: 'Member Arsenal & Stats', icon: MagnifyingGlassIcon },
          { id: 'settings', label: 'Settings', icon: Cog6ToothIcon },
        ].map((t) => {
          const Icon = t.icon;
          const isCurrent = tab === t.id;
          return (
            <button
              key={t.id}
              type="button"
              role="tab"
              aria-selected={isCurrent}
              onClick={() => setTab(t.id)}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-medium transition border ${
                isCurrent
                  ? 'bg-indigo-600/20 text-indigo-200 border-indigo-500/40'
                  : 'bg-gray-800/70 text-gray-400 border-gray-700 hover:text-white hover:bg-gray-800'
              }`}
            >
              <Icon className="h-4 w-4" />
              {t.label}
              {t.id === 'live' && active && (
                <span className="ml-1 inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-bold bg-amber-500/30 text-amber-200">
                  LIVE
                </span>
              )}
            </button>
          );
        })}
      </div>

      {loading && !settings ? (
        <div className="text-sm text-gray-400 py-8">Loading Goose Chaos Events...</div>
      ) : error && !settings ? (
        <div className="rounded-xl bg-red-950/60 border border-red-700 p-5 text-sm text-red-200 flex flex-wrap items-center justify-between gap-3">
          <span>Couldn&apos;t load Goose data: {error}</span>
          <button
            type="button"
            onClick={() => loadOverviewAndHistory(false, true)}
            className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : null}

      {/* TAB 1: LIVE CONTROL & HISTORY */}
      {tab === 'live' && settings && (
        <div className="space-y-6">
          {!settings.enabled && (
            <div className="rounded-xl bg-amber-950/50 border border-amber-700/70 px-4 py-3 text-sm text-amber-200 flex flex-wrap items-center justify-between gap-2">
              <span>
                Goose Chaos Events are currently <strong>paused</strong>. Natural spawns and{' '}
                <code>/goose</code> actions are disabled until{' '}
                {isAdmin ? 're-enabled in Settings.' : 'an admin re-enables them in Settings.'}
              </span>
              {isAdmin && (
                <button
                  type="button"
                  onClick={() => setTab('settings')}
                  className="text-xs font-semibold underline text-amber-100 hover:text-white"
                >
                  Open Settings
                </button>
              )}
            </div>
          )}

          {/* Active Rampage Hero Card OR All-Clear Card */}
          {active ? (
            <section className="rounded-xl bg-gray-800 border border-amber-500/50 overflow-hidden shadow-lg">
              <div className="px-5 py-4 bg-amber-500/10 border-b border-amber-500/30 flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-3">
                  <span className="text-2xl" aria-hidden="true">🪿</span>
                  <div>
                    <div className="flex flex-wrap items-center gap-2">
                      <h2 className="text-lg font-bold text-white">{active.goose_name}</h2>
                      <ChaosBadge
                        level={active.chaos_level}
                        emoji={active.chaos_emoji}
                        label={active.chaos_label}
                      />
                    </div>
                    <p className="text-xs text-gray-300 mt-0.5">
                      Rampage #{active.id} · Unleashed by{' '}
                      <span className="font-semibold text-white">{active.harvester_name}</span> (
                      {active.spawn_source.replace(/_/g, ' ')})
                    </p>
                  </div>
                </div>
                <div className="flex items-center gap-2 text-xs font-semibold text-amber-200 bg-gray-900/70 px-3 py-1.5 rounded-lg border border-amber-500/30">
                  <ClockIcon className="h-4 w-4" />
                  <span>{formatCountdown(active.remaining_seconds)}</span>
                </div>
              </div>

              <div className="p-5 space-y-5">
                {/* Chaos Progress Bar */}
                <div>
                  <div className="flex items-center justify-between text-xs mb-1.5">
                    <span className="text-gray-300 font-medium">
                      {active.next_chaos_level
                        ? `Feedings Progress toward ${active.next_chaos_level}`
                        : 'Maximum Legendary Chaos Reached!'}
                    </span>
                    <span className="font-mono text-gray-300">
                      {active.next_chaos_threshold
                        ? `${active.total_feedings} / ${active.next_chaos_threshold} feeds`
                        : `${active.total_feedings} feeds (MAX)`}
                    </span>
                  </div>
                  <div className="w-full h-2.5 bg-gray-900 rounded-full overflow-hidden border border-gray-700">
                    <div
                      className="h-full bg-gradient-to-r from-indigo-500 via-amber-400 to-yellow-300 transition-all duration-300"
                      style={{ width: `${progressPct}%` }}
                    />
                  </div>
                </div>

                {/* Live KPIs */}
                <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
                  <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Feedings</p>
                    <p className="text-xl font-bold text-emerald-300 mt-1">
                      {formatNumber(active.total_feedings)}
                    </p>
                  </div>
                  <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Chaos Actions</p>
                    <p className="text-xl font-bold text-amber-300 mt-1">
                      {formatNumber(active.total_actions)}
                    </p>
                  </div>
                  <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Started</p>
                    <p className="text-sm font-medium text-gray-200 mt-1.5">
                      <TimeDisplay value={active.started_at} />
                    </p>
                  </div>
                  <div className="rounded-lg bg-gray-900/70 border border-gray-700 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Expires</p>
                    <p className="text-sm font-medium text-gray-200 mt-1.5">
                      <TimeDisplay value={active.expires_at} mode="local" />
                    </p>
                  </div>
                </div>

                {/* Recent Actions Feed */}
                <div>
                  <div className="flex items-center justify-between mb-2">
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400">
                      Recent Activity (Live Feed)
                    </h3>
                    <button
                      type="button"
                      onClick={() => openRampageDetail(active.id)}
                      className="text-xs font-medium text-indigo-300 hover:text-indigo-200"
                    >
                      View full action log →
                    </button>
                  </div>
                  {recentActions.length === 0 ? (
                    <p className="text-xs text-gray-400 bg-gray-900/50 border border-gray-700/70 rounded-lg p-3">
                      Waiting for the goose&apos;s first move or first feeding...
                    </p>
                  ) : (
                    <div className="divide-y divide-gray-700/70 rounded-lg bg-gray-900/50 border border-gray-700/70">
                      {recentActions.map((a) => (
                        <div
                          key={a.id}
                          className="px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs"
                        >
                          <div className="flex flex-wrap items-center gap-2">
                            <ActionBadge type={a.action_type} />
                            {a.actor_name && (
                              <span className="text-gray-200 font-medium">{a.actor_name}</span>
                            )}
                            {a.target_name && (
                              <span className="text-gray-200">
                                → <span className="font-medium text-white">{a.target_name}</span>
                              </span>
                            )}
                            <span className="text-gray-400">{summarizeActionDetail(a)}</span>
                          </div>
                          <TimeDisplay value={a.created_at} className="text-gray-500" />
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            </section>
          ) : (
            <section className="rounded-xl bg-gray-800 border border-gray-700 p-6 flex flex-wrap items-center justify-between gap-4">
              <div className="flex items-start gap-3">
                <span className="text-3xl" aria-hidden="true">🪿</span>
                <div>
                  <h2 className="text-base font-semibold text-white">All Clear — No Goose Active</h2>
                  <p className="text-sm text-gray-400 mt-1">
                    Spontaneous spawns roll at{' '}
                    <strong className="text-gray-200">
                      {(settings.spawn_chance * 100).toFixed(1)}%
                    </strong>{' '}
                    on <code>/tomato</code>, <code>/basil</code>, and <code>/caprese</code> plays.
                    {configuredChannel ? (
                      <>
                        {' '}
                        Broadcasts &amp; Gazettes post in{' '}
                        <strong className="text-indigo-300">#{configuredChannel.name}</strong>.
                      </>
                    ) : (
                      <span className="text-amber-300">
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
                  className="px-3.5 py-2 rounded-lg text-xs font-semibold bg-amber-600/20 hover:bg-amber-600/30 text-amber-200 border border-amber-500/40"
                >
                  Pick Goose Channel
                </button>
              )}
            </section>
          )}

          {/* Rampage History Table */}
          <section className="rounded-xl bg-gray-800 border border-gray-700 overflow-hidden">
            <div className="px-5 py-4 border-b border-gray-700 flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 className="text-base font-semibold text-white">Rampage History</h3>
                <p className="text-xs text-gray-400">
                  {formatNumber(historyTotal)} recorded rampage{historyTotal === 1 ? '' : 's'} · Click any row to inspect the full action log
                </p>
              </div>
              {(historyOffset > 0 || historyTotal > HISTORY_PAGE_SIZE) && (
                <div className="flex items-center gap-2 text-xs">
                  <button
                    type="button"
                    disabled={historyOffset === 0}
                    onClick={() => setHistoryOffset((o) => Math.max(0, o - HISTORY_PAGE_SIZE))}
                    className="px-2.5 py-1.5 rounded bg-gray-900 border border-gray-700 text-white disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <span className="text-gray-400">
                    {Math.min(historyOffset + 1, historyTotal)}–
                    {Math.min(historyOffset + HISTORY_PAGE_SIZE, historyTotal)} of {historyTotal}
                  </span>
                  <button
                    type="button"
                    disabled={historyOffset + HISTORY_PAGE_SIZE >= historyTotal}
                    onClick={() => setHistoryOffset((o) => o + HISTORY_PAGE_SIZE)}
                    className="px-2.5 py-1.5 rounded bg-gray-900 border border-gray-700 text-white disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              )}
            </div>

            {history.length === 0 ? (
              <p className="p-8 text-center text-sm text-gray-400">
                {isAdmin ? (
                  <>
                    No goose rampages recorded yet. Click <strong>Force Spawn</strong> to summon the first visitor!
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
                  <thead className="bg-gray-900/70 text-xs uppercase tracking-wider text-gray-400 border-b border-gray-700">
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
                  <tbody className="divide-y divide-gray-700/70">
                    {history.map((r) => (
                      <tr
                        key={r.id}
                        onClick={() => openRampageDetail(r.id)}
                        className="hover:bg-gray-700/40 cursor-pointer transition"
                      >
                        <td className="py-3 px-4">
                          <button
                            type="button"
                            aria-label={`Inspect action log for ${r.goose_name}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              openRampageDetail(r.id);
                            }}
                            className="text-left font-semibold text-white hover:text-indigo-300 hover:underline transition"
                          >
                            {r.goose_name}
                          </button>
                          <p className="text-xs text-gray-400">by {r.harvester_name}</p>
                        </td>
                        <td className="py-3 px-4">
                          <ChaosBadge
                            level={r.chaos_level}
                            emoji={r.chaos_emoji}
                            label={r.chaos_label}
                          />
                        </td>
                        <td className="py-3 px-4 text-right font-mono text-gray-200">
                          {formatNumber(r.total_feedings)}
                        </td>
                        <td className="py-3 px-4 text-right font-mono text-gray-200">
                          {formatNumber(r.total_actions)}
                        </td>
                        <td className="py-3 px-4 text-xs text-gray-300 space-y-0.5">
                          <div>🎯 {r.nemesis_name || '—'}</div>
                          <div>🏆 {r.champion_name || '—'}</div>
                        </td>
                        <td className="py-3 px-4 text-xs text-gray-300">
                          <TimeDisplay value={r.started_at} />
                        </td>
                        <td className="py-3 px-4 text-xs">
                          {r.ended_at ? (
                            <TimeDisplay value={r.ended_at} className="text-gray-300" />
                          ) : (
                            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-amber-500/20 text-amber-200 border border-amber-500/40">
                              <BoltIcon className="h-3 w-3" /> Active
                            </span>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>
        </div>
      )}

      {/* TAB 2: MEMBER ARSENAL & STATS LOOKUP */}
      {tab === 'arsenal' && (
        <div className="space-y-6">
          <section className="rounded-xl bg-gray-800 border border-gray-700 p-5">
            <h2 className="text-base font-semibold text-white mb-1">Inspect Member Goose Arsenal &amp; Stats</h2>
            <p className="text-xs text-gray-400 mb-4">
              Search by member name or paste a Discord user ID to inspect active 72-hour Goose Ammo and lifetime Goose stats.
            </p>
            <form onSubmit={handleMemberSearch} className="flex flex-wrap gap-2">
              <input
                type="text"
                aria-label="Search display name, username, or Discord user ID"
                value={memberQuery}
                onChange={(e) => setMemberQuery(e.target.value)}
                placeholder="Search display name, @username, or Discord user ID..."
                className="flex-1 min-w-[220px] rounded-lg bg-gray-900 border border-gray-700 px-3.5 py-2 text-sm text-white placeholder-gray-500 focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent"
              />
              <button
                type="submit"
                disabled={memberSearching || !memberQuery.trim()}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
              >
                <MagnifyingGlassIcon className="h-4 w-4" />
                {memberSearching ? 'Searching...' : 'Look Up'}
              </button>
            </form>

            {memberHits.length > 0 && (
              <div className="mt-3 flex flex-wrap gap-2">
                {memberHits.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    onClick={() => loadMemberArsenal(m.id)}
                    className="inline-flex items-center gap-2 px-3 py-1.5 rounded-lg bg-gray-900 hover:bg-gray-700 border border-gray-700 text-xs text-gray-200 transition"
                  >
                    {m.avatar_url && (
                      <img src={m.avatar_url} alt="" className="h-5 w-5 rounded-full" />
                    )}
                    <span className="font-medium">{m.display_name}</span>
                  </button>
                ))}
              </div>
            )}
          </section>

          {arsenalLoading && (
            <div className="text-sm text-gray-400 py-4">Loading member Goose profile...</div>
          )}

          {arsenalData && !arsenalLoading && (
            <section className="rounded-xl bg-gray-800 border border-gray-700 p-5 space-y-5">
              <div className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-700 pb-4">
                <div className="flex items-center gap-3">
                  {arsenalData.avatar_url && (
                    <img
                      src={arsenalData.avatar_url}
                      alt={arsenalData.display_name}
                      className="h-11 w-11 rounded-full border border-gray-600"
                    />
                  )}
                  <div>
                    <h3 className="text-lg font-bold text-white">{arsenalData.display_name}</h3>
                    <p className="text-xs font-mono text-gray-400">{arsenalData.user_id}</p>
                  </div>
                </div>
                {canModerate && (
                  <button
                    type="button"
                    onClick={() => openDossier(arsenalData.user_id)}
                    className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-900 hover:bg-gray-700 border border-gray-700 text-indigo-300"
                  >
                    Open Staff Dossier
                  </button>
                )}
              </div>

              {/* Lifetime Goose Stats */}
              <div className="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-7 gap-2.5">
                {[
                  { label: 'Splatted', value: arsenalData.stats.total_times_splatted, cls: 'text-red-300' },
                  { label: 'Gifts', value: arsenalData.stats.total_gifts_received, cls: 'text-emerald-300' },
                  { label: 'Blessings', value: arsenalData.stats.total_blessings_received, cls: 'text-yellow-300' },
                  { label: 'Feedings', value: arsenalData.stats.total_feedings, cls: 'text-green-300' },
                  { label: 'Nemesis', value: arsenalData.stats.times_as_nemesis, cls: 'text-rose-300' },
                  { label: 'Champion', value: arsenalData.stats.times_as_champion, cls: 'text-amber-300' },
                  { label: 'Witnessed', value: arsenalData.stats.rampages_witnessed, cls: 'text-indigo-300' },
                ].map((s) => (
                  <div
                    key={s.label}
                    className="rounded-lg bg-gray-900/70 border border-gray-700 p-3 text-center"
                  >
                    <p className="text-[11px] text-gray-400">{s.label}</p>
                    <p className={`text-lg font-bold mt-0.5 ${s.cls}`}>{formatNumber(s.value)}</p>
                  </div>
                ))}
              </div>

              {/* Active 72h Arsenal */}
              <div>
                <h4 className="text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2.5">
                  Active 72-Hour Special Ammo
                </h4>
                {arsenalData.items.length === 0 ? (
                  <p className="text-sm text-gray-400 bg-gray-900/50 border border-gray-700/70 rounded-lg p-4">
                    No active Goose ammo in this member&apos;s arsenal right now.
                  </p>
                ) : (
                  <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                    {arsenalData.items.map((item) => (
                      <div
                        key={item.id}
                        className="rounded-lg bg-gray-900/70 border border-gray-700 p-4 flex items-start justify-between gap-3"
                      >
                        <div>
                          <div className="flex items-center gap-2">
                            <span className="text-lg" aria-hidden="true">{item.emoji}</span>
                            <span className="font-semibold text-white">{item.display_name}</span>
                            <span className="text-xs font-mono px-2 py-0.5 rounded bg-indigo-500/20 text-indigo-200 border border-indigo-500/30">
                              ×{item.quantity}
                            </span>
                            {item.remaining_uses != null && (
                              <span className="text-xs px-2 py-0.5 rounded bg-amber-500/20 text-amber-200 border border-amber-500/30">
                                {item.remaining_uses}{' '}
                                {item.remaining_uses === 1 ? 'use' : 'uses'} left
                              </span>
                            )}
                          </div>
                          <p className="text-xs text-gray-400 mt-1">{item.description}</p>
                          <p className="text-xs text-gray-400 mt-2">
                            Expires <TimeDisplay value={item.expires_at} className="text-gray-200" />
                            {item.expiring_soon && (
                              <span className="ml-2 text-amber-300 font-semibold">⏰ Expiring soon</span>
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
        <form
          onSubmit={handleSaveSettings}
          className="rounded-xl bg-gray-800 border border-gray-700 p-6 space-y-6 max-w-3xl"
        >
          <div>
            <h2 className="text-base font-semibold text-white">Goose Chaos Event Settings</h2>
            <p className="text-xs text-gray-400 mt-0.5">
              Configure where Goose Spawn Alerts, Watch Threads, and Gazettes appear, plus chaos pacing and spawn odds.
              {!isAdmin && ' (Read-only — Admins can edit settings.)'}
            </p>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
            <label className="flex items-center justify-between gap-3 rounded-lg bg-gray-900/70 border border-gray-700 p-3.5 md:col-span-2">
              <div>
                <p className="text-sm font-medium text-white">Enable Goose Chaos Events</p>
                <p className="text-xs text-gray-400">
                  Allow spontaneous Goose spawns and member <code>/goose</code> commands.
                </p>
              </div>
              <input
                type="checkbox"
                disabled={!isAdmin}
                checked={form.enabled}
                onChange={(e) => setForm({ ...form, enabled: e.target.checked })}
                className="h-5 w-5 rounded border-gray-600 bg-gray-800 text-indigo-500"
              />
            </label>

            <div className="md:col-span-2">
              <label htmlFor={`${fieldId}-channel`} className="block text-xs font-medium text-gray-300 mb-1.5">
                Goose Chaos &amp; Gazette Channel
              </label>
              <select
                id={`${fieldId}-channel`}
                disabled={!isAdmin}
                value={form.channel_id}
                onChange={(e) => setForm({ ...form, channel_id: e.target.value })}
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              >
                <option value="">(Use triggering channel on natural spawns)</option>
                {textChannels.map((ch) => (
                  <option key={ch.id} value={ch.id}>
                    #{ch.name} {ch.parent_name ? `(${ch.parent_name})` : ''}
                  </option>
                ))}
              </select>
              <p className="text-xs text-gray-400 mt-1">
                Spawn Alerts and the end-of-rampage Goose Gazette post here; periodic chaos actions run inside a public Goose Watch thread attached to the Spawn Alert.
              </p>
            </div>

            <div>
              <label htmlFor={`${fieldId}-spawn-chance`} className="block text-xs font-medium text-gray-300 mb-1.5">
                Spawn Chance (%) per Tomato / Basil / Caprese Play
              </label>
              <input
                id={`${fieldId}-spawn-chance`}
                type="number"
                step="0.1"
                min="0"
                max="100"
                disabled={!isAdmin}
                value={form.spawn_chance_pct}
                onChange={(e) => setForm({ ...form, spawn_chance_pct: e.target.value })}
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
              <p className="text-xs text-gray-500 mt-1">Default: 2.5%</p>
            </div>

            <div>
              <label htmlFor={`${fieldId}-ammo-expiry`} className="block text-xs font-medium text-gray-300 mb-1.5">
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
              <p className="text-xs text-gray-500 mt-1">Default: 72 hours (3 days)</p>
            </div>

            <div>
              <label htmlFor={`${fieldId}-base-dur`} className="block text-xs font-medium text-gray-300 mb-1.5">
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
            </div>

            <div>
              <label htmlFor={`${fieldId}-max-dur`} className="block text-xs font-medium text-gray-300 mb-1.5">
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
            </div>

            <div>
              <label htmlFor={`${fieldId}-min-int`} className="block text-xs font-medium text-gray-300 mb-1.5">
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
            </div>

            <div>
              <label htmlFor={`${fieldId}-max-int`} className="block text-xs font-medium text-gray-300 mb-1.5">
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
            </div>

            <div className="md:col-span-2">
              <label htmlFor={`${fieldId}-feed-cd`} className="block text-xs font-medium text-gray-300 mb-1.5">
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
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-60"
              />
              <p className="text-xs text-gray-500 mt-1">Default: 300 seconds (5 minutes)</p>
            </div>

            <label className="flex items-center justify-between gap-3 rounded-lg bg-gray-900/70 border border-gray-700 p-3.5">
              <div>
                <p className="text-sm font-medium text-white">🪿 Chat Footprints</p>
                <p className="text-xs text-gray-400">
                  Occasionally react with 🪿 on chat messages during a rampage (rate-limited).
                </p>
              </div>
              <input
                type="checkbox"
                disabled={!isAdmin}
                checked={form.footprints_enabled}
                onChange={(e) => setForm({ ...form, footprints_enabled: e.target.checked })}
                className="h-5 w-5 rounded border-gray-600 bg-gray-800 text-indigo-500"
              />
            </label>

            <label className="flex items-center justify-between gap-3 rounded-lg bg-gray-900/70 border border-gray-700 p-3.5">
              <div>
                <p className="text-sm font-medium text-white">👋 New Member +30m Bonus</p>
                <p className="text-xs text-gray-400">
                  Extend active rampages by +30m when a new human joins the server.
                </p>
              </div>
              <input
                type="checkbox"
                disabled={!isAdmin}
                checked={form.new_member_bonus_enabled}
                onChange={(e) => setForm({ ...form, new_member_bonus_enabled: e.target.checked })}
                className="h-5 w-5 rounded border-gray-600 bg-gray-800 text-indigo-500"
              />
            </label>
          </div>

          {isAdmin && (
            <div className="flex justify-end pt-2 border-t border-gray-700">
              <button
                type="submit"
                disabled={savingSettings}
                className="px-5 py-2.5 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
              >
                {savingSettings ? 'Saving...' : 'Save Settings'}
              </button>
            </div>
          )}
        </form>
      )}

      {/* Rampage Action Log Drilldown Modal */}
      {detailRampageId != null && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label="Rampage Action Log"
        >
          <div
            className="fixed inset-0 bg-black/70 backdrop-blur-xs"
            onClick={() => setDetailRampageId(null)}
            aria-hidden="true"
          />
          <div className="relative z-10 w-full max-w-2xl max-h-[85vh] flex flex-col rounded-xl bg-gray-800 border border-gray-700 shadow-2xl overflow-hidden">
            <div className="px-5 py-4 border-b border-gray-700 flex items-center justify-between gap-3">
              <div>
                <div className="flex items-center gap-2">
                  <h3 className="text-base font-bold text-white">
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
                  <p className="text-xs text-gray-400 mt-0.5">
                    {formatNumber(detailData.total_actions)} logged events · Unleashed by{' '}
                    {detailData.rampage.harvester_name}
                  </p>
                )}
              </div>
              <button
                type="button"
                onClick={() => setDetailRampageId(null)}
                className="text-gray-400 hover:text-white p-1 rounded"
                aria-label="Close action log"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            <div className="flex-1 overflow-y-auto p-5">
              {detailLoading ? (
                <p className="text-sm text-gray-400">Loading action log...</p>
              ) : !detailData || detailData.actions.length === 0 ? (
                <p className="text-sm text-gray-400">No actions recorded for this rampage yet.</p>
              ) : (
                <div className="divide-y divide-gray-700/70 rounded-lg bg-gray-900/50 border border-gray-700/70">
                  {detailData.actions.map((a) => (
                    <div
                      key={a.id}
                      className="px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <ActionBadge type={a.action_type} />
                        {a.actor_name && (
                          <span className="font-medium text-white">{a.actor_name}</span>
                        )}
                        {a.target_name && (
                          <span className="text-gray-300">
                            → <span className="font-medium text-white">{a.target_name}</span>
                          </span>
                        )}
                        <span className="text-gray-400">{summarizeActionDetail(a)}</span>
                      </div>
                      <TimeDisplay value={a.created_at} className="text-gray-500" />
                    </div>
                  ))}
                </div>
              )}
            </div>

            {detailData && detailData.total_actions > DETAIL_PAGE_SIZE && (
              <div className="px-5 py-3 border-t border-gray-700 flex items-center justify-between text-xs bg-gray-900/40">
                <span className="text-gray-400">
                  Showing {Math.min(detailOffset + 1, detailData.total_actions)}–
                  {Math.min(detailOffset + DETAIL_PAGE_SIZE, detailData.total_actions)} of{' '}
                  {detailData.total_actions}
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={detailOffset === 0}
                    onClick={() => setDetailOffset((o) => Math.max(0, o - DETAIL_PAGE_SIZE))}
                    className="px-2.5 py-1 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    disabled={detailOffset + DETAIL_PAGE_SIZE >= detailData.total_actions}
                    onClick={() => setDetailOffset((o) => o + DETAIL_PAGE_SIZE)}
                    className="px-2.5 py-1 rounded bg-gray-800 border border-gray-700 text-white disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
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
          <label htmlFor={`${fieldId}-spawn-ch`} className="block text-xs font-medium text-gray-300 mb-1.5">
            Target Broadcast Channel
          </label>
          <select
            id={`${fieldId}-spawn-ch`}
            value={spawnChannelOverride}
            onChange={(e) => setSpawnChannelOverride(e.target.value)}
            className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
          >
            <option value="">
              {configuredChannel
                ? `Default (#${configuredChannel.name})`
                : '(No channel — DB-only unless picked)'}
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
        <label className="flex items-center gap-2.5 text-sm text-gray-200">
          <input
            type="checkbox"
            checked={endPostGazette}
            onChange={(e) => setEndPostGazette(e.target.checked)}
            className="h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
          />
          Post <strong>The Goose Gazette</strong> summary to Discord
        </label>
      </ConfirmDialog>
    </PageGuideLayout>
  );
}

export default GooseEvents;
