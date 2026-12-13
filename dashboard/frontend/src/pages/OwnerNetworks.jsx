import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  CheckCircleIcon,
  CommandLineIcon,
  ExclamationTriangleIcon,
  GlobeAltIcon,
  PencilSquareIcon,
  PlusIcon,
  ServerStackIcon,
  ShieldExclamationIcon,
  StarIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, getOwnerCommandDiff, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuilds } from '../context/GuildContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';
import { handleRovingKeyDown } from '../utils/a11y';
import { formatNumber } from '../utils/format';

const EMPTY_NETWORK_FORM = {
  name: '',
  slug: '',
  description: '',
  share_tomato_economy: true,
  share_privacy_preferences: true,
  share_givebutter_supporters: true,
};

function formatStepBreakdown(steps, actions) {
  const matches = (steps || []).filter((s) => actions.includes(s.action) && s.row_count > 0);
  if (matches.length === 0) return 'None found';
  return matches.map((s) => `${s.label} (${s.row_count})`).join(', ');
}

function defaultDestinationGuildId(memberGuilds) {
  if (!memberGuilds || memberGuilds.length === 0) return '';
  const primary = memberGuilds.find((g) => g.is_primary);
  return (primary || memberGuilds[0]).guild_id;
}

export default function OwnerNetworks() {
  const toast = useToast();
  const { refreshGuilds } = useGuilds();

  const [activeTab, setActiveTab] = useState('networks');
  const [serverFilter, setServerFilter] = useState('all');

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(null);
  const [guilds, setGuilds] = useState([]);
  const [networks, setNetworks] = useState([]);
  const [allowedGuildIds, setAllowedGuildIds] = useState([]);

  // Create / Edit network form state
  const [editingId, setEditingId] = useState(null);
  const [netForm, setNetForm] = useState(EMPTY_NETWORK_FORM);
  const [savingNet, setSavingNet] = useState(false);

  // Confirm dialog when disabling share_tomato_economy on an existing network
  const [disableTomatoConfirm, setDisableTomatoConfirm] = useState(null);
  const [disableTomatoDestGuildId, setDisableTomatoDestGuildId] = useState('');

  // Per-guild network assignment draft map: { [guildId]: { networkId: string, mergeTomato: boolean } }
  const [guildDrafts, setGuildDrafts] = useState({});
  // Per-action busy state: { guildId: string, action: 'network' | 'primary' } | null
  const [busyAction, setBusyAction] = useState(null);

  // Confirm dialogs for guild network assignment, set primary, and delete network
  const [pendingAssign, setPendingAssign] = useState(null);
  const [pendingPrimary, setPendingPrimary] = useState(null);
  const [deleteTarget, setDeleteTarget] = useState(null);
  const [deleteDestGuildId, setDeleteDestGuildId] = useState('');
  const [deletingNet, setDeletingNet] = useState(false);

  // Network-Wide GDPR Erasure (Bot Owner)
  const [eraseNetworkId, setEraseNetworkId] = useState('');
  const [eraseUserId, setEraseUserId] = useState('');
  const [erasePreview, setErasePreview] = useState(null);
  const [eraseDone, setEraseDone] = useState(null);
  const [erasePreviewBusy, setErasePreviewBusy] = useState(false);
  const [confirmNetworkErase, setConfirmNetworkErase] = useState(false);
  const [eraseExecBusy, setEraseExecBusy] = useState(false);

  // Platform ops & Slash Command Sync Preview
  const [syncingCmds, setSyncingCmds] = useState(false);
  const [backingUp, setBackingUp] = useState(false);
  const [loadingCmdDiff, setLoadingCmdDiff] = useState(false);
  const [cmdDiffError, setCmdDiffError] = useState(null);
  const [cmdDiff, setCmdDiff] = useState(null);
  const loadGuard = useAbortableRequest();
  const cmdDiffGuard = useAbortableRequest();

  // Synchronous in-flight submission guards (FE-11)
  const saveNetInFlightRef = useRef(false);
  const deleteNetInFlightRef = useRef(false);
  const assignInFlightRef = useRef(false);
  const primaryInFlightRef = useRef(false);
  const syncCmdsInFlightRef = useRef(false);
  const cmdDiffInFlightRef = useRef(false);
  const backupInFlightRef = useRef(false);
  const erasePreviewInFlightRef = useRef(false);
  const eraseExecInFlightRef = useRef(false);

  const tabPrefix = useId();
  const tabRefs = useRef([]);

  const loadData = useCallback(async () => {
    const { signal, isCurrent } = loadGuard.begin();
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/owner/guilds', { signal });
      if (!isCurrent()) return;
      const gList = data.guilds || [];
      const nList = data.networks || [];
      setGuilds(gList);
      setNetworks(nList);
      setAllowedGuildIds(data.allowed_guild_ids || []);
      const drafts = {};
      for (const g of gList) {
        drafts[g.guild_id] = {
          networkId: g.network_id !== null && g.network_id !== undefined ? String(g.network_id) : '',
          mergeTomato: false,
        };
      }
      setGuildDrafts(drafts);
      setEraseNetworkId((prev) => {
        if (prev && nList.some((n) => String(n.id) === prev)) return prev;
        return nList.length > 0 ? String(nList[0].id) : '';
      });
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setError(err.message || 'Could not load owner networks console.');
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [loadGuard]);

  useEffect(() => {
    document.title = 'Community Networks & Servers · WLM Owner Console';
    loadData();
  }, [loadData]);

  const startCreate = () => {
    setEditingId(null);
    setNetForm(EMPTY_NETWORK_FORM);
  };

  const startEdit = (net) => {
    setEditingId(net.id);
    setNetForm({
      name: net.name,
      slug: net.slug,
      description: net.description || '',
      share_tomato_economy: Boolean(net.share_tomato_economy),
      share_privacy_preferences: Boolean(net.share_privacy_preferences),
      share_givebutter_supporters: Boolean(net.share_givebutter_supporters),
    });
  };

  const executeSaveNetwork = async (tomatoDestGuildId = null) => {
    if (saveNetInFlightRef.current) return;
    const trimmedName = netForm.name.trim();
    if (!trimmedName) {
      toast.error('Network name is required.');
      return;
    }
    saveNetInFlightRef.current = true;
    try {
      setSavingNet(true);
      if (editingId) {
        const payload = {
          name: trimmedName,
          description: netForm.description.trim(),
          share_tomato_economy: netForm.share_tomato_economy,
          share_privacy_preferences: netForm.share_privacy_preferences,
          share_givebutter_supporters: netForm.share_givebutter_supporters,
        };
        if (tomatoDestGuildId) {
          payload.tomato_destination_guild_id = tomatoDestGuildId;
        }
        await apiFetch(`/api/owner/networks/${editingId}`, {
          method: 'PUT',
          body: JSON.stringify(payload),
        });
        toast.success(`Updated network "${trimmedName}".`);
      } else {
        await apiFetch('/api/owner/networks', {
          method: 'POST',
          body: JSON.stringify({
            name: trimmedName,
            slug: netForm.slug.trim() || null,
            description: netForm.description.trim(),
            share_tomato_economy: netForm.share_tomato_economy,
            share_privacy_preferences: netForm.share_privacy_preferences,
            share_givebutter_supporters: netForm.share_givebutter_supporters,
          }),
        });
        toast.success(`Created Community Network "${trimmedName}".`);
      }
      setDisableTomatoConfirm(null);
      setDisableTomatoDestGuildId('');
      startCreate();
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      saveNetInFlightRef.current = false;
      setSavingNet(false);
    }
  };

  const handleSaveNetwork = async (e) => {
    e.preventDefault();
    if (saveNetInFlightRef.current) return;
    const trimmedName = netForm.name.trim();
    if (!trimmedName) {
      toast.error('Network name is required.');
      return;
    }
    if (editingId) {
      const existingNet = networks.find((n) => n.id === editingId);
      const disablingTomato = Boolean(
        existingNet?.share_tomato_economy && !netForm.share_tomato_economy
      );
      if (disablingTomato) {
        const memberGuilds = guilds.filter((g) => g.network_id === existingNet.id);
        setDisableTomatoDestGuildId(defaultDestinationGuildId(memberGuilds));
        setDisableTomatoConfirm({ network: existingNet, memberGuilds });
        return;
      }
    }
    await executeSaveNetwork(null);
  };

  const openDeleteNetworkDialog = (net) => {
    const memberGuilds = guilds.filter((g) => g.network_id === net.id);
    setDeleteDestGuildId(defaultDestinationGuildId(memberGuilds));
    setDeleteTarget({ network: net, memberGuilds });
  };

  const handleDeleteNetwork = async () => {
    if (!deleteTarget?.network || deleteNetInFlightRef.current) return;
    const { network, memberGuilds } = deleteTarget;
    deleteNetInFlightRef.current = true;
    try {
      setDeletingNet(true);
      const qs =
        network.share_tomato_economy && memberGuilds.length > 0 && deleteDestGuildId
          ? `?tomato_destination_guild_id=${encodeURIComponent(deleteDestGuildId)}`
          : '';
      await apiFetch(`/api/owner/networks/${network.id}${qs}`, { method: 'DELETE' });
      toast.success(
        `Deleted network "${network.name}". All member servers are now standalone with privacy preferences preserved.`
      );
      if (editingId === network.id) startCreate();
      setDeleteTarget(null);
      setDeleteDestGuildId('');
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      deleteNetInFlightRef.current = false;
      setDeletingNet(false);
    }
  };

  const requestAssignNetwork = (guild) => {
    const draft = guildDrafts[guild.guild_id] || { networkId: '', mergeTomato: false };
    const nextNetId = draft.networkId ? Number(draft.networkId) : null;
    const targetNet = nextNetId ? networks.find((n) => n.id === nextNetId) || null : null;
    const currentNet =
      guild.network_id !== null && guild.network_id !== undefined
        ? networks.find((n) => n.id === guild.network_id) || null
        : null;
    const willMerge = Boolean(nextNetId && draft.mergeTomato && targetNet?.share_tomato_economy);
    setPendingAssign({
      guild,
      nextNetId,
      targetNet,
      currentNet,
      willMerge,
    });
  };

  const executeAssignNetwork = async () => {
    if (!pendingAssign || assignInFlightRef.current) return;
    const { guild, nextNetId, willMerge } = pendingAssign;
    assignInFlightRef.current = true;
    try {
      setBusyAction({ guildId: guild.guild_id, action: 'network' });
      const res = await apiFetch(`/api/owner/guilds/${guild.guild_id}/network`, {
        method: 'PUT',
        body: JSON.stringify({
          network_id: nextNetId,
          merge_tomato_into_network: willMerge,
        }),
      });
      const mergeNote =
        res.merged_tomato_profiles > 0
          ? ` Merged ${res.merged_tomato_profiles} Tomato profile(s).`
          : '';
      toast.success(
        nextNetId
          ? `Linked ${guild.name} to network.${mergeNote}`
          : `Unlinked ${guild.name} (now standalone).`
      );
      setPendingAssign(null);
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      assignInFlightRef.current = false;
      setBusyAction(null);
    }
  };

  const executeSetPrimary = async () => {
    if (!pendingPrimary || primaryInFlightRef.current) return;
    const guild = pendingPrimary;
    primaryInFlightRef.current = true;
    try {
      setBusyAction({ guildId: guild.guild_id, action: 'primary' });
      await apiFetch(`/api/owner/guilds/${guild.guild_id}/primary`, { method: 'PUT' });
      toast.success(`${guild.name} is now the Primary Server.`);
      setPendingPrimary(null);
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      primaryInFlightRef.current = false;
      setBusyAction(null);
    }
  };

  const handlePreviewCommandDiff = useCallback(async () => {
    if (cmdDiffInFlightRef.current) return;
    cmdDiffInFlightRef.current = true;
    const { signal, isCurrent } = cmdDiffGuard.begin();
    try {
      setLoadingCmdDiff(true);
      setCmdDiffError(null);
      const res = await getOwnerCommandDiff({ signal });
      if (!isCurrent()) return;
      setCmdDiff(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      const msg = err?.message || 'Could not load slash command diff preview.';
      setCmdDiffError(msg);
      toast.error(msg);
    } finally {
      cmdDiffInFlightRef.current = false;
      if (isCurrent()) setLoadingCmdDiff(false);
    }
  }, [cmdDiffGuard, toast]);

  const handleSyncGlobalCommands = async () => {
    if (syncCmdsInFlightRef.current) return;
    syncCmdsInFlightRef.current = true;
    try {
      setSyncingCmds(true);
      const res = await apiFetch('/api/owner/sync-commands', { method: 'POST' });
      toast.success(res.message || 'Global slash commands synced across all servers.');
      if (cmdDiff) {
        handlePreviewCommandDiff();
      }
    } catch (err) {
      toast.error(err.message);
    } finally {
      syncCmdsInFlightRef.current = false;
      setSyncingCmds(false);
    }
  };

  const handleDownloadBackup = async () => {
    if (backupInFlightRef.current) return;
    backupInFlightRef.current = true;
    try {
      setBackingUp(true);
      const filename = await apiDownload('/api/owner/backup', {
        method: 'POST',
        filenameFallback: 'wlm-platform-backup.json',
      });
      toast.success(`Downloaded platform database backup (${filename}).`);
    } catch (err) {
      toast.error(err.message);
    } finally {
      backupInFlightRef.current = false;
      setBackingUp(false);
    }
  };

  const handlePreviewNetworkErasure = async (e) => {
    e.preventDefault();
    if (erasePreviewInFlightRef.current) return;
    const cleanedUid = eraseUserId.trim();
    if (!eraseNetworkId) {
      toast.error('Choose a Community Network first.');
      return;
    }
    if (!/^\d{15,22}$/.test(cleanedUid)) {
      toast.error('Enter a valid numeric Discord User ID (15 to 22 digits).');
      return;
    }
    erasePreviewInFlightRef.current = true;
    try {
      setErasePreviewBusy(true);
      setEraseDone(null);
      const res = await apiFetch(
        `/api/owner/networks/${encodeURIComponent(eraseNetworkId)}/privacy/erase/${encodeURIComponent(cleanedUid)}?confirm=false`,
        { method: 'POST' }
      );
      const summary = res?.summary || res;
      const targetNet = networks.find((n) => String(n.id) === eraseNetworkId);
      setErasePreview({
        networkId: eraseNetworkId,
        networkName: targetNet?.name || `Network #${eraseNetworkId}`,
        userId: cleanedUid,
        guildCount: res?.guild_count ?? targetNet?.guild_count ?? null,
        summary,
      });
    } catch (err) {
      toast.error(err.message || 'Could not preview network-wide GDPR erasure.');
    } finally {
      erasePreviewInFlightRef.current = false;
      setErasePreviewBusy(false);
    }
  };

  const handleExecuteNetworkErasure = async () => {
    if (!erasePreview || eraseExecInFlightRef.current) return;
    eraseExecInFlightRef.current = true;
    try {
      setEraseExecBusy(true);
      const res = await apiFetch(
        `/api/owner/networks/${encodeURIComponent(erasePreview.networkId)}/privacy/erase/${encodeURIComponent(erasePreview.userId)}?confirm=true`,
        { method: 'POST' }
      );
      const summary = res?.summary || res;
      setEraseDone({
        networkName: erasePreview.networkName,
        userId: erasePreview.userId,
        discordPending: Boolean(res?.discord_cleanup_pending),
        summary,
      });
      setErasePreview(null);
      setConfirmNetworkErase(false);
      toast.success(
        `Completed network database erasure for ${erasePreview.userId} in ${erasePreview.networkName}.`
      );
    } catch (err) {
      toast.error(err.message || 'Network-wide GDPR erasure failed.');
    } finally {
      eraseExecInFlightRef.current = false;
      setEraseExecBusy(false);
    }
  };

  const assignDialogCopy = (() => {
    if (!pendingAssign) return null;
    const { guild, nextNetId, targetNet, currentNet, willMerge } = pendingAssign;
    if (!nextNetId) {
      return {
        variant: 'warning',
        title: `Unlink "${guild.name}" from ${currentNet?.name || 'its network'}?`,
        description:
          `"${guild.name}" will immediately become a standalone server. Active member privacy opt-outs and consents will be copied onto this server so protections stay intact. ` +
          `Any shared Tomato Game wallet stays with the network (members in "${guild.name}" will use standalone balances), and shared Givebutter Supporter perks will no longer apply to this server.`,
        confirmLabel: 'Unlink Server',
      };
    }
    if (willMerge) {
      return {
        variant: 'danger',
        title: `Link "${guild.name}" & Merge Tomato Balances?`,
        description:
          `This action is irreversible: all standalone Tomato Game coins, stats, and bag inventories for "${guild.name}" will be folded into "${targetNet?.name || 'this network'}"'s shared network wallet and the standalone guild Tomato rows will be permanently removed. ` +
          `Privacy opt-outs and consents will also sync with the network if enabled.`,
        confirmLabel: 'Link & Merge Balances',
      };
    }
    const features = [];
    if (targetNet?.share_tomato_economy) features.push('Shared Tomato Economy');
    if (targetNet?.share_privacy_preferences) features.push('Shared Privacy Opt-Outs');
    if (targetNet?.share_givebutter_supporters) features.push('Shared Givebutter Supporters');
    return {
      variant: 'primary',
      title: `Link "${guild.name}" to "${targetNet?.name || 'Community Network'}"?`,
      description:
        `"${guild.name}" will join "${targetNet?.name || 'this network'}"` +
        (features.length > 0 ? ` (${features.join(', ')}). ` : '. ') +
        (currentNet
          ? `It will be detached from "${currentNet.name}" while preserving active privacy preferences. `
          : '') +
        (targetNet?.share_tomato_economy
          ? `Standalone Tomato balances on "${guild.name}" will remain untouched while the server switches to the shared network wallet.`
          : 'Moderation logs, XP, channels, and roles remain strictly per-server.'),
      confirmLabel: 'Link Server',
    };
  })();

  const isAssignBusy = Boolean(
    pendingAssign &&
      busyAction?.guildId === pendingAssign.guild.guild_id &&
      busyAction?.action === 'network'
  );
  const isPrimaryBusy = Boolean(
    pendingPrimary &&
      busyAction?.guildId === pendingPrimary.guild_id &&
      busyAction?.action === 'primary'
  );

  const telemetry = useMemo(() => {
    const connectedCount = guilds.filter((g) => g.connected).length;
    const linkedCount = guilds.filter(
      (g) => g.network_id !== null && g.network_id !== undefined
    ).length;
    const standaloneCount = guilds.length - linkedCount;
    const primaryGuild = guilds.find((g) => g.is_primary) || null;
    const sharedTomatoNets = networks.filter((n) => n.share_tomato_economy).length;
    const blockedCount =
      allowedGuildIds.length > 0
        ? guilds.filter((g) => !allowedGuildIds.includes(g.guild_id)).length
        : 0;
    return {
      connectedCount,
      offlineCount: guilds.length - connectedCount,
      linkedCount,
      standaloneCount,
      primaryGuild,
      sharedTomatoNets,
      blockedCount,
    };
  }, [guilds, networks, allowedGuildIds]);

  const filteredGuilds = useMemo(() => {
    if (serverFilter === 'connected') return guilds.filter((g) => g.connected);
    if (serverFilter === 'linked') {
      return guilds.filter((g) => g.network_id !== null && g.network_id !== undefined);
    }
    if (serverFilter === 'standalone') {
      return guilds.filter((g) => g.network_id === null || g.network_id === undefined);
    }
    return guilds;
  }, [guilds, serverFilter]);

  const ribbonMetrics = useMemo(() => {
    const list = [
      {
        id: 'networks',
        label: 'Networks',
        value: formatNumber(networks.length),
        tone: 'accent',
      },
      {
        id: 'connected',
        label: 'Connected',
        value: `${formatNumber(telemetry.connectedCount)}/${formatNumber(guilds.length)}`,
        tone:
          guilds.length > 0 && telemetry.offlineCount === 0
            ? 'success'
            : telemetry.connectedCount > 0
              ? 'warning'
              : 'neutral',
      },
      {
        id: 'linked',
        label: 'Linked',
        value: formatNumber(telemetry.linkedCount),
        tone: 'neutral',
      },
    ];
    if (allowedGuildIds.length > 0) {
      list.push({
        id: 'allowlist',
        label: 'Allowlist',
        value: formatNumber(allowedGuildIds.length),
        tone: 'warning',
      });
    }
    return list;
  }, [
    networks.length,
    guilds.length,
    telemetry.connectedCount,
    telemetry.offlineCount,
    telemetry.linkedCount,
    allowedGuildIds.length,
  ]);

  const ownerTabs = useMemo(
    () => [
      {
        id: 'networks',
        label: 'Community Networks',
        count: networks.length,
        urgent: false,
        icon: GlobeAltIcon,
      },
      {
        id: 'servers',
        label: 'Platform Servers',
        count: guilds.length,
        urgent: telemetry.blockedCount > 0,
        icon: ServerStackIcon,
      },
      {
        id: 'erasure',
        label: 'Network GDPR Erasure',
        count: erasePreview ? 1 : null,
        urgent: Boolean(erasePreview),
        icon: ShieldExclamationIcon,
      },
    ],
    [networks.length, guilds.length, telemetry.blockedCount, erasePreview]
  );

  return (
    <PageGuideLayout
      pageKey="ownerNetworks"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Community Networks"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={syncingCmds}
                onClick={handleSyncGlobalCommands}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${syncingCmds ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                {syncingCmds ? 'Syncing...' : 'Sync Global Commands'}
              </button>
              <button
                type="button"
                disabled={backingUp}
                onClick={handleDownloadBackup}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                <ArrowDownTrayIcon className="h-3.5 w-3.5" aria-hidden="true" />
                {backingUp ? 'Preparing...' : 'Full Platform Backup'}
              </button>
              <button
                type="button"
                disabled={loading}
                onClick={loadData}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`}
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
            aria-label="Community networks summary"
            className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card"
          >
            <div className="xl:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
              <div>
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                  Community Networks &amp; Platform Servers
                </h1>
                <p className="text-sm text-ink-secondary mt-1 max-w-xl leading-relaxed">
                  Group related Discord servers into a Community Network to share Tomato Game
                  wallets, member privacy preferences, or Givebutter Supporter perks, while keeping
                  moderation, XP, channels, and roles completely isolated per server.
                </p>
              </div>
            </div>

            <div className="xl:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              <button
                type="button"
                onClick={() => setActiveTab('networks')}
                className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                  activeTab === 'networks' ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                }`}
              >
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Networks
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(networks.length)}
                </span>
                <span className="text-xs font-medium text-accent-ink">
                  {formatNumber(telemetry.sharedTomatoNets)} sharing Tomato
                </span>
              </button>

              <button
                type="button"
                onClick={() => {
                  setActiveTab('servers');
                  setServerFilter('connected');
                }}
                className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                  activeTab === 'servers' && serverFilter === 'connected'
                    ? 'bg-accent-soft/75'
                    : 'hover:bg-hover/70'
                }`}
              >
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Connected
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(telemetry.connectedCount)}/{formatNumber(guilds.length)}
                </span>
                <span
                  className={`text-xs font-medium ${
                    guilds.length > 0 && telemetry.offlineCount === 0
                      ? 'text-sage-ink'
                      : 'text-ochre-ink'
                  }`}
                >
                  {telemetry.offlineCount > 0
                    ? `${formatNumber(telemetry.offlineCount)} offline`
                    : 'All servers online'}
                </span>
              </button>

              <button
                type="button"
                onClick={() => {
                  setActiveTab('servers');
                  setServerFilter('linked');
                }}
                className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                  activeTab === 'servers' && serverFilter === 'linked'
                    ? 'bg-accent-soft/75'
                    : 'hover:bg-hover/70'
                }`}
              >
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Linked Servers
                </span>
                <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                  {formatNumber(telemetry.linkedCount)}
                </span>
                <span className="text-xs font-medium text-ink-muted">
                  {formatNumber(telemetry.standaloneCount)} standalone
                </span>
              </button>

              <button
                type="button"
                onClick={() => {
                  setActiveTab('servers');
                  setServerFilter('all');
                }}
                className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                  activeTab === 'servers' && serverFilter === 'all'
                    ? 'bg-accent-soft/75'
                    : 'hover:bg-hover/70'
                }`}
              >
                <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                  Primary Server
                </span>
                <span className="font-display text-base font-bold text-ink truncate">
                  {telemetry.primaryGuild ? telemetry.primaryGuild.name : 'Unassigned'}
                </span>
                <span
                  className={`text-xs font-medium ${
                    telemetry.primaryGuild ? 'text-ochre-ink' : 'text-clay-ink'
                  }`}
                >
                  {allowedGuildIds.length > 0
                    ? `Allowlist (${formatNumber(allowedGuildIds.length)})`
                    : 'Default webhooks & links'}
                </span>
              </button>
            </div>
          </section>

          {allowedGuildIds.length > 0 && (
            <div className="bg-ochre-bg px-5 py-3 text-xs text-ochre-ink flex flex-wrap items-center gap-x-2 gap-y-1">
              <strong>Allowlist Active:</strong>
              <span>
                Only these {allowedGuildIds.length} server ID(s) are permitted by{' '}
                <code className="font-mono font-semibold">ALLOWED_GUILD_IDS</code>:
              </span>
              <span className="font-mono text-ink-secondary">{allowedGuildIds.join(', ')}</span>
            </div>
          )}
        </div>

        {/* Compact Slash Command Sync Preview (Dry Run) */}
        <section
          aria-label="Slash command sync preview"
          className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
        >
          <div className="px-5 py-3.5 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
            <div className="flex items-start gap-2.5 min-w-0">
              <CommandLineIcon
                className="h-5 w-5 text-accent-ink shrink-0 mt-0.5"
                aria-hidden="true"
              />
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="font-display text-sm font-bold text-ink">
                    Slash Command Sync Preview
                  </h2>
                  {cmdDiff && !cmdDiff.bot_connected && (
                    <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                      <ExclamationTriangleIcon className="h-3 w-3" aria-hidden="true" />
                      Bot Offline
                    </span>
                  )}
                  {cmdDiff?.bot_connected && cmdDiff.diff?.summary && (
                    <span
                      className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${
                        cmdDiff.diff.summary.in_sync
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                      }`}
                    >
                      {cmdDiff.diff.summary.in_sync ? (
                        <>
                          <CheckCircleIcon className="h-3 w-3" aria-hidden="true" />
                          In Sync
                        </>
                      ) : (
                        <>
                          <ExclamationTriangleIcon className="h-3 w-3" aria-hidden="true" />
                          Updates Pending
                        </>
                      )}
                    </span>
                  )}
                </div>
                <p className="text-xs text-ink-secondary mt-0.5">
                  Compare compiled bot commands against Discord&apos;s live global registry without
                  writing any changes.
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2 shrink-0">
              <button
                type="button"
                disabled={loadingCmdDiff}
                onClick={handlePreviewCommandDiff}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loadingCmdDiff ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                {loadingCmdDiff ? 'Checking Live Commands...' : 'Preview Diff (Dry Run)'}
              </button>
              {cmdDiff?.bot_connected && cmdDiff.diff && !cmdDiff.diff.summary.in_sync && (
                <button
                  type="button"
                  disabled={syncingCmds}
                  onClick={handleSyncGlobalCommands}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  {syncingCmds ? 'Syncing...' : 'Sync Global Commands'}
                </button>
              )}
              {cmdDiff && (
                <button
                  type="button"
                  onClick={() => {
                    setCmdDiff(null);
                    setCmdDiffError(null);
                  }}
                  className="text-xs font-semibold text-ink-muted hover:text-ink px-1.5"
                >
                  Hide
                </button>
              )}
            </div>
          </div>

          {cmdDiffError && (
            <div
              role="alert"
              className="px-5 py-3 bg-clay-bg text-xs text-clay-ink flex items-center justify-between gap-2"
            >
              <span>{cmdDiffError}</span>
              <button
                type="button"
                onClick={handlePreviewCommandDiff}
                className="wlm-pressable px-2.5 py-1 rounded-lg bg-clay-fill text-on-accent font-semibold"
              >
                Retry
              </button>
            </div>
          )}

          {cmdDiff && !cmdDiff.bot_connected && (
            <div className="px-5 py-3 bg-ochre-bg/55 text-xs text-ochre-ink flex flex-wrap items-center justify-between gap-2">
              <span>
                {cmdDiff.notice ||
                  'Discord bot is currently offline. Reconnect the bot to compare compiled commands against Discord.'}
              </span>
              <span className="font-mono text-ink-secondary tabular-nums">
                {formatNumber(cmdDiff.compiled_count)} compiled locally
              </span>
            </div>
          )}

          {cmdDiff?.bot_connected && cmdDiff.diff && (
            <div className="divide-y divide-line">
              <div className="grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/20 text-xs">
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    + Added
                  </span>
                  <span
                    className={`font-mono text-base font-bold tabular-nums ${
                      cmdDiff.diff.summary.added_count > 0 ? 'text-sage-ink' : 'text-ink'
                    }`}
                  >
                    {formatNumber(cmdDiff.diff.summary.added_count)}
                  </span>
                </div>
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    ~ Changed
                  </span>
                  <span
                    className={`font-mono text-base font-bold tabular-nums ${
                      cmdDiff.diff.summary.changed_count > 0 ? 'text-ochre-ink' : 'text-ink'
                    }`}
                  >
                    {formatNumber(cmdDiff.diff.summary.changed_count)}
                  </span>
                </div>
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    - Removed
                  </span>
                  <span
                    className={`font-mono text-base font-bold tabular-nums ${
                      cmdDiff.diff.summary.removed_count > 0 ? 'text-clay-ink' : 'text-ink'
                    }`}
                  >
                    {formatNumber(cmdDiff.diff.summary.removed_count)}
                  </span>
                </div>
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    = Unchanged
                  </span>
                  <span className="font-mono text-base font-bold text-ink tabular-nums">
                    {formatNumber(cmdDiff.diff.summary.unchanged_count)}
                  </span>
                </div>
              </div>

              {cmdDiff.diff.summary.in_sync ? (
                <div className="px-5 py-3 bg-sage-bg/45 text-xs text-sage-ink flex flex-wrap items-center justify-between gap-2">
                  <span>
                    All {formatNumber(cmdDiff.diff.summary.compiled_count)} compiled commands match
                    Discord&apos;s live global registry.
                  </span>
                  <span className="text-ink-muted">
                    Checked <TimeDisplay value={cmdDiff.checked_at} />
                  </span>
                </div>
              ) : (
                <div className="px-5 py-3.5 space-y-3 text-xs bg-card">
                  {cmdDiff.diff.added?.length > 0 && (
                    <div className="space-y-1">
                      <p className="font-semibold text-sage-ink">
                        + Added ({formatNumber(cmdDiff.diff.added.length)})
                      </p>
                      <ul className="space-y-1 font-mono text-[11px] text-ink-secondary">
                        {cmdDiff.diff.added.map((entry) => (
                          <li key={`add-${entry.kind}-${entry.name}`}>
                            <span className="text-sage-ink font-semibold">
                              +{entry.kind === 'chat_input' ? ` /${entry.name}` : ` ${entry.name}`}
                            </span>
                            {entry.description ? ` : ${entry.description}` : ''}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  {cmdDiff.diff.changed?.length > 0 && (
                    <div className="space-y-1.5">
                      <p className="font-semibold text-ochre-ink">
                        ~ Changed ({formatNumber(cmdDiff.diff.changed.length)})
                      </p>
                      <div className="divide-y divide-line border border-line rounded-lg overflow-hidden bg-canvas">
                        {cmdDiff.diff.changed.map((entry) => (
                          <div key={`chg-${entry.kind}-${entry.name}`} className="px-3 py-2 space-y-1">
                            <p className="font-mono font-semibold text-ink">
                              ~ {entry.kind === 'chat_input' ? `/${entry.name}` : entry.name}
                            </p>
                            <ul className="space-y-0.5 font-mono text-[11px] text-ink-secondary">
                              {(entry.changes || []).map((chg, idx) => (
                                <li key={`${entry.name}-${chg.field}-${idx}`}>
                                  <span className="text-accent-ink">{chg.field}</span>:{' '}
                                  {chg.before ?? 'none'} → {chg.after ?? 'removed'}
                                </li>
                              ))}
                            </ul>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}

                  {cmdDiff.diff.removed?.length > 0 && (
                    <div className="space-y-1">
                      <p className="font-semibold text-clay-ink">
                        - Removed ({formatNumber(cmdDiff.diff.removed.length)})
                      </p>
                      <ul className="space-y-1 font-mono text-[11px] text-ink-secondary">
                        {cmdDiff.diff.removed.map((entry) => (
                          <li key={`rem-${entry.kind}-${entry.name}`}>
                            <span className="text-clay-ink font-semibold">
                              -{entry.kind === 'chat_input' ? ` /${entry.name}` : ` ${entry.name}`}
                            </span>
                            {entry.description ? ` : ${entry.description}` : ''}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  <p className="text-[11px] text-ink-muted">
                    Checked <TimeDisplay value={cmdDiff.checked_at} />. Dry run only: no changes
                    have been pushed to Discord yet.
                  </p>
                </div>
              )}
            </div>
          )}
        </section>

        {error && (
          <div
            role="alert"
            className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3.5 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3"
          >
            <span>{error}</span>
            <button
              type="button"
              onClick={loadData}
              className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
            >
              Try Again
            </button>
          </div>
        )}

        {/* Architectural Bottom-Border Hairline Tab Strip */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Owner networks console sections"
        >
          {ownerTabs.map((item, idx) => {
            const selected = activeTab === item.id;
            return (
              <button
                key={item.id}
                id={`${tabPrefix}-tab-${item.id}`}
                ref={(el) => {
                  tabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`${tabPrefix}-panel-${item.id}`}
                tabIndex={selected ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(
                    e,
                    ownerTabs,
                    idx,
                    (next) => setActiveTab(next.id),
                    tabRefs
                  )
                }
                onClick={() => setActiveTab(item.id)}
                className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <item.icon className="h-4 w-4" aria-hidden="true" />
                <span>{item.label}</span>
                {item.count !== null && (
                  <span
                    className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                      item.urgent
                        ? 'bg-clay-bg text-clay-ink border border-clay-border'
                        : selected
                          ? 'bg-accent-soft text-accent-ink'
                          : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {formatNumber(item.count)}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {/* Tab 1: Community Networks + Create/Edit Form */}
        {activeTab === 'networks' && (
          <div
            id={`${tabPrefix}-panel-networks`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-networks`}
          >
            <div className="wlm-ledger rounded-xl overflow-hidden grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card">
              <div className="lg:col-span-7 divide-y divide-line">
                <div className="bg-inset/35 px-5 py-3.5 flex items-center justify-between gap-2">
                  <h2 className="font-display text-sm font-extrabold uppercase tracking-[0.08em] text-ink">
                    Community Networks{' '}
                    <span className="font-mono text-ink-muted font-semibold tabular-nums">
                      ({formatNumber(networks.length)})
                    </span>
                  </h2>
                  {editingId && (
                    <button
                      type="button"
                      onClick={startCreate}
                      className="text-xs font-semibold text-accent-ink hover:underline"
                    >
                      + New Network
                    </button>
                  )}
                </div>

                {loading ? (
                  <div className="p-8 text-center text-sm text-ink-muted">Loading networks...</div>
                ) : networks.length === 0 ? (
                  <div className="p-8 text-center text-sm text-ink-muted">
                    No Community Networks created yet. Create one on the right to link sister
                    servers.
                  </div>
                ) : (
                  <div className="divide-y divide-line">
                    {networks.map((net) => {
                      const isEditing = editingId === net.id;
                      return (
                        <div
                          key={net.id}
                          className={`px-5 py-4 space-y-3 transition-colors ${
                            isEditing ? 'bg-accent-soft/45' : 'hover:bg-hover/40'
                          }`}
                        >
                          <div className="flex flex-wrap items-start justify-between gap-3">
                            <div className="min-w-0">
                              <div className="flex items-center gap-2 flex-wrap">
                                <h3 className="font-display text-base font-bold text-ink">
                                  {net.name}
                                </h3>
                                <span className="px-2 py-0.5 rounded bg-inset border border-line font-mono text-[11px] text-ink-muted">
                                  {net.slug}
                                </span>
                                <span className="px-2 py-0.5 rounded-md bg-accent-soft border border-accent-border font-mono text-[11px] font-semibold text-accent-ink tabular-nums">
                                  {formatNumber(net.guild_count)}{' '}
                                  {net.guild_count === 1 ? 'server' : 'servers'}
                                </span>
                              </div>
                              {net.description && (
                                <p className="text-xs text-ink-secondary mt-1 leading-relaxed">
                                  {net.description}
                                </p>
                              )}
                            </div>
                            <div className="flex items-center gap-1.5 shrink-0">
                              <button
                                type="button"
                                onClick={() => startEdit(net)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                              >
                                <PencilSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Edit
                              </button>
                              <button
                                type="button"
                                onClick={() => openDeleteNetworkDialog(net)}
                                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-bg hover:bg-clay-fill text-clay-ink hover:text-on-accent border border-clay-border"
                              >
                                <TrashIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Delete
                              </button>
                            </div>
                          </div>

                          <div className="flex flex-wrap gap-2 text-[11px]">
                            <span
                              className={`px-2.5 py-1 rounded-md border font-medium ${
                                net.share_tomato_economy
                                  ? 'bg-sage-bg border-sage-border text-sage-ink'
                                  : 'bg-inset border-line text-ink-muted'
                              }`}
                            >
                              Shared Tomato Economy: {net.share_tomato_economy ? 'On' : 'Off'}
                            </span>
                            <span
                              className={`px-2.5 py-1 rounded-md border font-medium ${
                                net.share_privacy_preferences
                                  ? 'bg-sage-bg border-sage-border text-sage-ink'
                                  : 'bg-inset border-line text-ink-muted'
                              }`}
                            >
                              Shared Privacy Opt-Outs:{' '}
                              {net.share_privacy_preferences ? 'On' : 'Off'}
                            </span>
                            <span
                              className={`px-2.5 py-1 rounded-md border font-medium ${
                                net.share_givebutter_supporters
                                  ? 'bg-sage-bg border-sage-border text-sage-ink'
                                  : 'bg-inset border-line text-ink-muted'
                              }`}
                            >
                              Shared Givebutter Supporters:{' '}
                              {net.share_givebutter_supporters ? 'On' : 'Off'}
                            </span>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>

              {/* Create / Edit Network Form */}
              <form
                onSubmit={handleSaveNetwork}
                className="lg:col-span-5 bg-inset/20 p-5 sm:p-6 space-y-4"
              >
                <div className="flex items-center justify-between gap-2">
                  <div>
                    <h2 className="font-display text-base font-bold text-ink flex items-center gap-1.5">
                      {editingId ? (
                        <PencilSquareIcon
                          className="h-4 w-4 text-accent-ink"
                          aria-hidden="true"
                        />
                      ) : (
                        <PlusIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                      )}
                      {editingId ? 'Edit Community Network' : 'Create Community Network'}
                    </h2>
                  </div>
                  {editingId && (
                    <button
                      type="button"
                      onClick={startCreate}
                      className="text-xs font-semibold text-ink-muted hover:text-ink"
                    >
                      Cancel
                    </button>
                  )}
                </div>

                <div className="space-y-1">
                  <label htmlFor="net-name" className="block text-xs font-semibold text-ink">
                    Network Name
                  </label>
                  <input
                    id="net-name"
                    type="text"
                    required
                    maxLength={80}
                    value={netForm.name}
                    onChange={(e) => setNetForm((f) => ({ ...f, name: e.target.value }))}
                    placeholder="e.g. Wanna Learn More Network"
                    className="w-full rounded-lg bg-card border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
                  />
                </div>

                {!editingId && (
                  <div className="space-y-1">
                    <label htmlFor="net-slug" className="block text-xs font-semibold text-ink">
                      Slug (Optional)
                    </label>
                    <input
                      id="net-slug"
                      type="text"
                      maxLength={50}
                      value={netForm.slug}
                      onChange={(e) => setNetForm((f) => ({ ...f, slug: e.target.value }))}
                      placeholder="auto-generated from name"
                      className="w-full rounded-lg bg-card border border-line-strong px-3 py-2 text-xs font-mono text-ink placeholder:text-ink-muted"
                    />
                  </div>
                )}

                <div className="space-y-1">
                  <label htmlFor="net-desc" className="block text-xs font-semibold text-ink">
                    Description
                  </label>
                  <textarea
                    id="net-desc"
                    rows={2}
                    maxLength={240}
                    value={netForm.description}
                    onChange={(e) => setNetForm((f) => ({ ...f, description: e.target.value }))}
                    placeholder="Optional note about which sister servers belong to this network"
                    className="w-full rounded-lg bg-card border border-line-strong px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
                  />
                </div>

                <div className="space-y-2.5 pt-1">
                  <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Shared Features Across Network
                  </p>
                  <label className="flex items-start gap-2.5 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={netForm.share_tomato_economy}
                      onChange={(e) =>
                        setNetForm((f) => ({ ...f, share_tomato_economy: e.target.checked }))
                      }
                      className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent"
                    />
                    <span>
                      <strong className="text-ink block">Share Tomato Game Economy</strong>
                      Coins, bags, badges, and stats travel with members across linked servers.
                    </span>
                  </label>
                  <label className="flex items-start gap-2.5 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={netForm.share_privacy_preferences}
                      onChange={(e) =>
                        setNetForm((f) => ({ ...f, share_privacy_preferences: e.target.checked }))
                      }
                      className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent"
                    />
                    <span>
                      <strong className="text-ink block">Share Privacy Preferences</strong>
                      Opt-outs and consents apply across every server in this network.
                    </span>
                  </label>
                  <label className="flex items-start gap-2.5 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={netForm.share_givebutter_supporters}
                      onChange={(e) =>
                        setNetForm((f) => ({
                          ...f,
                          share_givebutter_supporters: e.target.checked,
                        }))
                      }
                      className="mt-0.5 h-4 w-4 rounded border-line-strong bg-card accent-accent"
                    />
                    <span>
                      <strong className="text-ink block">Share Givebutter Supporters</strong>
                      Verified donors automatically receive each server&apos;s local Supporter role
                      (when linked to the Primary Server&apos;s network).
                    </span>
                  </label>
                </div>

                <button
                  type="submit"
                  disabled={savingNet}
                  className="wlm-pressable w-full py-2 px-4 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                >
                  {savingNet
                    ? 'Saving...'
                    : editingId
                      ? 'Save Network Changes'
                      : 'Create Network'}
                </button>
              </form>
            </div>
          </div>
        )}

        {/* Tab 2: All Known Platform Servers */}
        {activeTab === 'servers' && (
          <div
            id={`${tabPrefix}-panel-servers`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-servers`}
          >
            <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-2.5">
                <div className="flex flex-wrap items-center gap-1.5">
                  {[
                    { id: 'all', label: 'All Servers', count: guilds.length },
                    { id: 'connected', label: 'Connected', count: telemetry.connectedCount },
                    { id: 'linked', label: 'Linked', count: telemetry.linkedCount },
                    { id: 'standalone', label: 'Standalone', count: telemetry.standaloneCount },
                  ].map((chip) => (
                    <button
                      key={chip.id}
                      type="button"
                      onClick={() => setServerFilter(chip.id)}
                      className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold border transition-colors ${
                        serverFilter === chip.id
                          ? 'bg-accent-soft border-accent-border text-accent-ink'
                          : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      <span>{chip.label}</span>
                      <span className="font-mono text-[11px] tabular-nums opacity-80">
                        {formatNumber(chip.count)}
                      </span>
                    </button>
                  ))}
                </div>
                <span className="font-mono text-xs text-ink-muted tabular-nums">
                  {formatNumber(filteredGuilds.length)} shown
                </span>
              </div>

              {loading && guilds.length === 0 ? (
                <div className="bg-card p-8 text-center text-sm text-ink-muted">
                  Loading platform servers...
                </div>
              ) : guilds.length === 0 ? (
                <div className="bg-card p-8 text-center text-sm text-ink-muted">
                  No servers registered yet.
                </div>
              ) : filteredGuilds.length === 0 ? (
                <div className="bg-card p-8 text-center space-y-2">
                  <p className="text-sm text-ink-muted">No servers match this filter.</p>
                  <button
                    type="button"
                    onClick={() => setServerFilter('all')}
                    className="text-xs font-semibold text-accent-ink hover:underline"
                  >
                    Show all servers
                  </button>
                </div>
              ) : (
                <div className="divide-y divide-line bg-card">
                  {filteredGuilds.map((g) => {
                    const draft = guildDrafts[g.guild_id] || {
                      networkId: '',
                      mergeTomato: false,
                    };
                    const currentNetStr =
                      g.network_id !== null && g.network_id !== undefined
                        ? String(g.network_id)
                        : '';
                    const targetNet = draft.networkId
                      ? networks.find((n) => String(n.id) === draft.networkId) || null
                      : null;
                    const changed = draft.networkId !== currentNetStr;
                    const canMergeTomato = Boolean(
                      changed && draft.networkId && targetNet?.share_tomato_economy
                    );
                    const isRowBusy = busyAction?.guildId === g.guild_id;
                    const isSavingNet = isRowBusy && busyAction?.action === 'network';
                    const isSettingPrimary = isRowBusy && busyAction?.action === 'primary';
                    const isAllowed =
                      allowedGuildIds.length === 0 || allowedGuildIds.includes(g.guild_id);
                    const canOpenDashboard = Boolean(g.is_active && g.connected && isAllowed);

                    return (
                      <div
                        key={g.guild_id}
                        className="px-5 py-4 flex flex-col xl:flex-row xl:items-center justify-between gap-4 hover:bg-hover/40 transition-colors"
                      >
                        <div className="flex items-start gap-3 min-w-0">
                          {g.icon_url ? (
                            <img
                              src={g.icon_url}
                              alt=""
                              className="h-11 w-11 rounded-xl object-cover border border-line shrink-0"
                            />
                          ) : (
                            <div className="h-11 w-11 rounded-xl bg-accent-soft border border-accent-border text-accent-ink font-bold text-sm flex items-center justify-center shrink-0">
                              {(g.name || 'S').slice(0, 2).toUpperCase()}
                            </div>
                          )}
                          <div className="min-w-0">
                            <div className="flex items-center gap-2 flex-wrap">
                              {canOpenDashboard ? (
                                <Link
                                  to={`/g/${g.guild_id}`}
                                  className="font-display text-sm font-bold text-ink hover:text-accent-ink truncate"
                                >
                                  {g.name}
                                </Link>
                              ) : (
                                <span
                                  className="font-display text-sm font-bold text-ink-muted truncate"
                                  title={
                                    !isAllowed
                                      ? 'Blocked by ALLOWED_GUILD_IDS'
                                      : !g.is_active
                                        ? 'Bot is no longer active in this server'
                                        : 'Bot is currently offline for this server'
                                  }
                                >
                                  {g.name}
                                </span>
                              )}
                              {g.is_primary && (
                                <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-semibold bg-ochre-bg text-ochre-ink border border-ochre-border">
                                  <StarIcon className="h-3 w-3" aria-hidden="true" />
                                  Primary
                                </span>
                              )}
                              {!isAllowed && (
                                <span className="px-2 py-0.5 rounded-md text-[11px] font-semibold border bg-clay-bg text-clay-ink border-clay-border">
                                  Not in Allowlist
                                </span>
                              )}
                              {!g.is_active && (
                                <span className="px-2 py-0.5 rounded-md text-[11px] font-medium border bg-inset text-ink-muted border-line">
                                  Inactive
                                </span>
                              )}
                              <span
                                className={`px-2 py-0.5 rounded-md text-[11px] font-semibold border ${
                                  g.connected
                                    ? 'bg-sage-bg text-sage-ink border-sage-border'
                                    : 'bg-inset text-ink-muted border-line'
                                }`}
                              >
                                {g.connected ? 'Connected' : 'Offline'}
                              </span>
                              {g.setup_completed && (
                                <span className="inline-flex items-center gap-0.5 text-[11px] font-semibold text-sage-ink">
                                  <CheckCircleIcon className="h-3 w-3" aria-hidden="true" />
                                  Configured
                                </span>
                              )}
                              {g.bot_nickname && (
                                <span
                                  className="px-2 py-0.5 rounded-md text-[11px] font-semibold bg-accent-soft text-accent-ink border border-accent-border"
                                  title="Custom server bot nickname (default: WLMNOP)"
                                >
                                  Bot: {g.bot_nickname}
                                </span>
                              )}
                            </div>
                            <p className="text-[11px] text-ink-muted mt-0.5">
                              <span className="font-mono">{g.guild_id}</span>
                              {g.member_count !== null && g.member_count !== undefined
                                ? ` · ${g.member_count.toLocaleString()} members`
                                : ''}
                              {' · Last seen '}
                              <TimeDisplay value={g.last_seen_at} />
                            </p>
                          </div>
                        </div>

                        <div className="flex flex-wrap items-center gap-2.5 shrink-0">
                          <select
                            aria-label={`Community Network for ${g.name}`}
                            value={draft.networkId}
                            disabled={isRowBusy}
                            onChange={(e) =>
                              setGuildDrafts((prev) => ({
                                ...prev,
                                [g.guild_id]: {
                                  networkId: e.target.value,
                                  mergeTomato: false,
                                },
                              }))
                            }
                            className="rounded-lg bg-canvas border border-line-strong px-3 py-1.5 text-xs text-ink"
                          >
                            <option value="">Standalone (Isolated)</option>
                            {networks.map((n) => (
                              <option key={n.id} value={String(n.id)}>
                                Network: {n.name}
                              </option>
                            ))}
                          </select>

                          {canMergeTomato && (
                            <label className="inline-flex items-center gap-1.5 text-[11px] text-ink-secondary cursor-pointer">
                              <input
                                type="checkbox"
                                checked={draft.mergeTomato}
                                disabled={isRowBusy}
                                onChange={(e) =>
                                  setGuildDrafts((prev) => ({
                                    ...prev,
                                    [g.guild_id]: {
                                      ...draft,
                                      mergeTomato: e.target.checked,
                                    },
                                  }))
                                }
                                className="h-3.5 w-3.5 rounded border-line-strong bg-card accent-accent"
                              />
                              Merge Tomato balances
                            </label>
                          )}

                          <button
                            type="button"
                            disabled={isRowBusy || !changed}
                            onClick={() => requestAssignNetwork(g)}
                            className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
                          >
                            {isSavingNet ? 'Saving...' : 'Save Network'}
                          </button>

                          {!g.is_primary && (
                            <button
                              type="button"
                              disabled={isRowBusy}
                              onClick={() => setPendingPrimary(g)}
                              className="wlm-pressable px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-40"
                              title="Make this the default server for Givebutter webhooks and bare portal links"
                            >
                              {isSettingPrimary ? 'Setting Primary...' : 'Set Primary'}
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          </div>
        )}

        {/* Tab 3: Network-Wide GDPR Erasure (Bot Owner Only) */}
        {activeTab === 'erasure' && (
          <div
            id={`${tabPrefix}-panel-erasure`}
            role="tabpanel"
            aria-labelledby={`${tabPrefix}-tab-erasure`}
          >
            <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-clay-bg/55 px-5 py-4 flex items-start gap-3">
                <ShieldExclamationIcon
                  className="h-5 w-5 text-clay-ink shrink-0 mt-0.5"
                  aria-hidden="true"
                />
                <div>
                  <h2 className="font-display text-base font-bold text-ink">
                    Network-Wide GDPR Erasure (Bot Owner)
                  </h2>
                  <p className="text-xs text-ink-secondary mt-1 max-w-3xl leading-relaxed">
                    Erase a member&apos;s personal records across every server in a Community
                    Network, including shared network Tomato wallets, shared privacy records, and
                    shared Givebutter donor links (revoking Supporter roles across participating
                    servers). Safety warnings and moderation audit logs remain legally exempt.
                  </p>
                </div>
              </div>

              <div className="bg-card p-5 sm:p-6 space-y-4">
                {networks.length === 0 ? (
                  <p className="text-xs text-ink-muted">
                    Create a Community Network first to run network-wide GDPR erasures.
                  </p>
                ) : (
                  <form onSubmit={handlePreviewNetworkErasure} className="space-y-3">
                    <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
                      <div className="space-y-1">
                        <label
                          htmlFor="owner-erase-net"
                          className="block text-xs font-semibold text-ink"
                        >
                          Community Network
                        </label>
                        <select
                          id="owner-erase-net"
                          value={eraseNetworkId}
                          onChange={(e) => {
                            setEraseNetworkId(e.target.value);
                            setErasePreview(null);
                          }}
                          className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink"
                        >
                          {networks.map((n) => (
                            <option key={n.id} value={String(n.id)}>
                              {n.name} ({n.guild_count} {n.guild_count === 1 ? 'server' : 'servers'}
                              )
                            </option>
                          ))}
                        </select>
                      </div>
                      <div className="space-y-1">
                        <label
                          htmlFor="owner-erase-uid"
                          className="block text-xs font-semibold text-ink"
                        >
                          Discord User ID
                        </label>
                        <input
                          id="owner-erase-uid"
                          type="text"
                          inputMode="numeric"
                          required
                          value={eraseUserId}
                          onChange={(e) => {
                            setEraseUserId(e.target.value);
                            setErasePreview(null);
                          }}
                          placeholder="e.g. 123456789012345678"
                          className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs font-mono text-ink placeholder:text-ink-muted"
                        />
                      </div>
                      <div className="flex items-end">
                        <button
                          type="submit"
                          disabled={erasePreviewBusy || !eraseNetworkId || !eraseUserId.trim()}
                          className="wlm-pressable w-full inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
                        >
                          <ExclamationTriangleIcon className="h-4 w-4" aria-hidden="true" />
                          {erasePreviewBusy ? 'Checking Records...' : 'Preview Network Erasure'}
                        </button>
                      </div>
                    </div>
                  </form>
                )}
              </div>

              {eraseDone && (
                <div className="bg-sage-bg/70 px-5 py-4 text-xs text-sage-ink space-y-1">
                  <p className="font-semibold">
                    Network Database Erasure Completed ({eraseDone.networkName} · User{' '}
                    <span className="font-mono">{eraseDone.userId}</span>)
                  </p>
                  {eraseDone.discordPending && (
                    <p role="status">
                      Discord cleanup is queued. Check each server’s Privacy settings for
                      pending updates. Members’ original Discord posts remain under their control.
                    </p>
                  )}
                  <p className="text-ink-secondary">
                    Deleted {formatNumber(eraseDone.summary?.total_deleted ?? 0)} record(s),
                    anonymized {formatNumber(eraseDone.summary?.total_anonymized ?? 0)}{' '}
                    contribution(s), and retained{' '}
                    {formatNumber(eraseDone.summary?.total_exempt ?? 0)} safety/moderation
                    record(s).
                  </p>
                </div>
              )}

              {erasePreview && (
                <div className="bg-inset/35 px-5 py-5 space-y-3 text-xs text-ink-secondary">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <p className="font-display font-bold text-clay-ink text-sm">
                      Erasure Preview: {erasePreview.networkName} · User{' '}
                      <span className="font-mono">{erasePreview.userId}</span>
                      {erasePreview.guildCount !== null
                        ? ` (${erasePreview.guildCount} servers)`
                        : ''}
                    </p>
                    <button
                      type="button"
                      onClick={() => setErasePreview(null)}
                      className="text-xs font-semibold text-ink-muted hover:text-ink"
                    >
                      Dismiss
                    </button>
                  </div>
                  <p>
                    <strong className="text-ink">
                      Will be permanently deleted (
                      {formatNumber(erasePreview.summary?.total_deleted ?? 0)}):
                    </strong>{' '}
                    {formatStepBreakdown(erasePreview.summary?.steps, ['hard_delete'])}
                  </p>
                  <p>
                    <strong className="text-ink">
                      Will be redacted &amp; anonymized (
                      {formatNumber(erasePreview.summary?.total_anonymized ?? 0)}):
                    </strong>{' '}
                    {formatStepBreakdown(erasePreview.summary?.steps, ['anonymize', 'sentinel'])}
                  </p>
                  <p>
                    <strong className="text-ink">
                      Retained for safety / legal accountability (
                      {formatNumber(erasePreview.summary?.total_exempt ?? 0)}):
                    </strong>{' '}
                    {formatStepBreakdown(erasePreview.summary?.steps, ['exempt'])}
                  </p>
                  <div className="flex flex-wrap gap-2 pt-1">
                    <button
                      type="button"
                      onClick={() => setConfirmNetworkErase(true)}
                      className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-clay-fill hover:opacity-90 px-4 py-2 text-xs font-semibold text-on-accent"
                    >
                      <TrashIcon className="h-4 w-4" aria-hidden="true" />
                      Execute Network Erasure...
                    </button>
                    <button
                      type="button"
                      onClick={() => setErasePreview(null)}
                      className="wlm-pressable rounded-lg bg-canvas hover:bg-hover border border-line px-3.5 py-2 text-xs font-semibold text-ink"
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              )}
            </section>
          </div>
        )}
      </div>

      {/* Confirm: Guild Network Assignment / Merge / Unlink */}
      <ConfirmDialog
        open={Boolean(pendingAssign)}
        variant={assignDialogCopy?.variant || 'primary'}
        title={assignDialogCopy?.title || 'Update server network?'}
        description={assignDialogCopy?.description || ''}
        confirmLabel={assignDialogCopy?.confirmLabel || 'Confirm'}
        busy={isAssignBusy}
        onConfirm={executeAssignNetwork}
        onCancel={() => setPendingAssign(null)}
      />

      {/* Confirm: Set Primary Server */}
      <ConfirmDialog
        open={Boolean(pendingPrimary)}
        variant="warning"
        title={`Set "${pendingPrimary?.name}" as Primary Server?`}
        description="This migrates the shared Givebutter donation ledger and donor links to this server, updates which Community Network participates in Givebutter Supporter perks, and changes the default server for bare member portal links (without ?guild_id=)."
        confirmLabel="Set Primary Server"
        busy={isPrimaryBusy}
        onConfirm={executeSetPrimary}
        onCancel={() => setPendingPrimary(null)}
      />

      {/* Confirm: Disable Shared Tomato Economy (Destination Picker) */}
      <ConfirmDialog
        open={Boolean(disableTomatoConfirm)}
        variant="warning"
        title={`Disable Shared Tomato Economy for "${disableTomatoConfirm?.network?.name}"?`}
        description={
          disableTomatoConfirm?.memberGuilds?.length > 0
            ? 'All shared network Tomato coins, stats, and inventories will be moved into the destination server selected below so balances are preserved. Other servers in this network will use standalone Tomato balances.'
            : 'Shared Tomato Economy will be turned off for this network.'
        }
        confirmLabel="Save & Move Balances"
        busy={savingNet}
        confirmDisabled={
          disableTomatoConfirm?.memberGuilds?.length > 0 && !disableTomatoDestGuildId
        }
        onConfirm={() => executeSaveNetwork(disableTomatoDestGuildId || null)}
        onCancel={() => setDisableTomatoConfirm(null)}
      >
        {disableTomatoConfirm?.memberGuilds?.length > 0 && (
          <div className="space-y-1.5">
            <label
              htmlFor="disable-tomato-dest"
              className="block text-xs font-semibold text-ink-secondary"
            >
              Destination Server for Shared Tomato Balances
            </label>
            <select
              id="disable-tomato-dest"
              value={disableTomatoDestGuildId}
              onChange={(e) => setDisableTomatoDestGuildId(e.target.value)}
              className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink"
            >
              {disableTomatoConfirm.memberGuilds.map((mg) => (
                <option key={mg.guild_id} value={mg.guild_id}>
                  {mg.name}
                  {mg.is_primary ? ' (Primary)' : ''}
                </option>
              ))}
            </select>
          </div>
        )}
      </ConfirmDialog>

      {/* Confirm: Delete Network (Destination Picker when Tomato Sharing is On) */}
      <ConfirmDialog
        open={Boolean(deleteTarget)}
        variant="danger"
        title={`Delete "${deleteTarget?.network?.name}" network?`}
        description={
          deleteTarget?.network?.share_tomato_economy && deleteTarget?.memberGuilds?.length > 0
            ? 'Every server in this network will become standalone. Active member privacy opt-outs and consents are preserved on each server, and shared Tomato balances will be moved to the destination server selected below.'
            : 'Every server currently in this network will become standalone. Active member privacy opt-outs and consents are preserved on each server.'
        }
        confirmLabel="Delete Network"
        busy={deletingNet}
        confirmDisabled={
          Boolean(
            deleteTarget?.network?.share_tomato_economy &&
              deleteTarget?.memberGuilds?.length > 0 &&
              !deleteDestGuildId
          )
        }
        onConfirm={handleDeleteNetwork}
        onCancel={() => setDeleteTarget(null)}
      >
        {deleteTarget?.network?.share_tomato_economy && deleteTarget?.memberGuilds?.length > 0 && (
          <div className="space-y-1.5">
            <label
              htmlFor="delete-net-dest"
              className="block text-xs font-semibold text-ink-secondary"
            >
              Move Shared Tomato Balances To
            </label>
            <select
              id="delete-net-dest"
              value={deleteDestGuildId}
              onChange={(e) => setDeleteDestGuildId(e.target.value)}
              className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-xs text-ink"
            >
              {deleteTarget.memberGuilds.map((mg) => (
                <option key={mg.guild_id} value={mg.guild_id}>
                  {mg.name}
                  {mg.is_primary ? ' (Primary)' : ''}
                </option>
              ))}
            </select>
          </div>
        )}
      </ConfirmDialog>

      {/* Confirm: Execute Network-Wide GDPR Erasure */}
      <ConfirmDialog
        open={confirmNetworkErase}
        variant="danger"
        title={`Permanently erase user ${erasePreview?.userId} across ${erasePreview?.networkName}?`}
        description={`This permanently deletes ${erasePreview?.summary?.total_deleted ?? 0} personal record(s), anonymizes ${erasePreview?.summary?.total_anonymized ?? 0} contribution(s), and revokes shared Supporter roles across every server in ${erasePreview?.networkName}. This cannot be undone.`}
        confirmLabel="Execute Network Erasure"
        busy={eraseExecBusy}
        onConfirm={handleExecuteNetworkErasure}
        onCancel={() => setConfirmNetworkErase(false)}
      />
    </PageGuideLayout>
  );
}
