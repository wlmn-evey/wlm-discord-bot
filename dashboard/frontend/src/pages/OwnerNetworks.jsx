import React, { useCallback, useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  GlobeAltIcon,
  PencilSquareIcon,
  PlusIcon,
  ServerStackIcon,
  ShieldExclamationIcon,
  StarIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuilds } from '../context/GuildContext';
import { useToast } from '../context/ToastContext';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';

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

  // Platform ops
  const [syncingCmds, setSyncingCmds] = useState(false);
  const [backingUp, setBackingUp] = useState(false);
  const loadGuard = useAbortableRequest();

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
    const trimmedName = netForm.name.trim();
    if (!trimmedName) {
      toast.error('Network name is required.');
      return;
    }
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
      setSavingNet(false);
    }
  };

  const handleSaveNetwork = async (e) => {
    e.preventDefault();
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
    if (!deleteTarget?.network) return;
    const { network, memberGuilds } = deleteTarget;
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
    if (!pendingAssign) return;
    const { guild, nextNetId, willMerge } = pendingAssign;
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
      setBusyAction(null);
    }
  };

  const executeSetPrimary = async () => {
    if (!pendingPrimary) return;
    const guild = pendingPrimary;
    try {
      setBusyAction({ guildId: guild.guild_id, action: 'primary' });
      await apiFetch(`/api/owner/guilds/${guild.guild_id}/primary`, { method: 'PUT' });
      toast.success(`${guild.name} is now the Primary Server.`);
      setPendingPrimary(null);
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyAction(null);
    }
  };

  const handleSyncGlobalCommands = async () => {
    try {
      setSyncingCmds(true);
      const res = await apiFetch('/api/owner/sync-commands', { method: 'POST' });
      toast.success(res.message || 'Global slash commands synced across all servers.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSyncingCmds(false);
    }
  };

  const handleDownloadBackup = async () => {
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
      setBackingUp(false);
    }
  };

  const handlePreviewNetworkErasure = async (e) => {
    e.preventDefault();
    const cleanedUid = eraseUserId.trim();
    if (!eraseNetworkId) {
      toast.error('Choose a Community Network first.');
      return;
    }
    if (!/^\d{15,22}$/.test(cleanedUid)) {
      toast.error('Enter a valid numeric Discord User ID (15–22 digits).');
      return;
    }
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
      setErasePreviewBusy(false);
    }
  };

  const handleExecuteNetworkErasure = async () => {
    if (!erasePreview) return;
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
        summary,
      });
      setErasePreview(null);
      setConfirmNetworkErase(false);
      toast.success(
        `Completed network-wide GDPR erasure for ${erasePreview.userId} in ${erasePreview.networkName}.`
      );
    } catch (err) {
      toast.error(err.message || 'Network-wide GDPR erasure failed.');
    } finally {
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

  return (
    <div className="p-6 max-w-6xl mx-auto space-y-8">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div>
          <div className="flex items-center gap-2 text-xs font-semibold uppercase tracking-wider text-amber-300">
            <GlobeAltIcon className="h-4 w-4" />
            Bot Owner Console
          </div>
          <h2 className="text-2xl font-bold text-white mt-1">
            Community Networks &amp; Platform Servers
          </h2>
          <p className="text-sm text-gray-400 mt-1 max-w-2xl">
            Group related Discord servers into a Community Network to share Tomato Game wallets,
            member privacy preferences, or Givebutter Supporter perks — while keeping moderation,
            XP, channels, and roles completely isolated per server.
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={syncingCmds}
            onClick={handleSyncGlobalCommands}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50 transition"
          >
            <ArrowPathIcon className={`h-4 w-4 ${syncingCmds ? 'animate-spin' : ''}`} />
            {syncingCmds ? 'Syncing...' : 'Sync Global Commands'}
          </button>
          <button
            type="button"
            disabled={backingUp}
            onClick={handleDownloadBackup}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50 transition"
          >
            <ArrowDownTrayIcon className="h-4 w-4" />
            {backingUp ? 'Preparing...' : 'Full Platform Backup'}
          </button>
        </div>
      </div>

      {error && (
        <div className="rounded-xl bg-red-950/60 border border-red-700 p-4 text-sm text-red-200">
          {error}
        </div>
      )}

      {allowedGuildIds.length > 0 && (
        <div className="rounded-xl bg-gray-800 border border-amber-500/40 px-4 py-3 text-xs text-amber-200">
          <strong>Allowlist Active:</strong> Only these {allowedGuildIds.length} server ID(s) are
          permitted by <code className="text-amber-100">ALLOWED_GUILD_IDS</code>:{' '}
          <span className="font-mono text-gray-300">{allowedGuildIds.join(', ')}</span>
        </div>
      )}

      {/* Community Networks Grid + Form */}
      <div className="grid grid-cols-1 lg:grid-cols-3 gap-6">
        <div className="lg:col-span-2 space-y-4">
          <div className="flex items-center justify-between">
            <h3 className="text-lg font-semibold text-white">
              Community Networks ({networks.length})
            </h3>
            <button
              type="button"
              onClick={loadData}
              className="text-xs text-indigo-300 hover:text-indigo-200"
            >
              Refresh
            </button>
          </div>

          {loading ? (
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-6 text-sm text-gray-400">
              Loading networks...
            </div>
          ) : networks.length === 0 ? (
            <div className="rounded-xl bg-gray-800 border border-gray-700 p-6 text-sm text-gray-400">
              No Community Networks created yet. Create one on the right to link sister servers.
            </div>
          ) : (
            <div className="space-y-3">
              {networks.map((net) => (
                <div
                  key={net.id}
                  className="rounded-xl bg-gray-800 border border-gray-700 p-4 space-y-3"
                >
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 flex-wrap">
                        <h4 className="text-base font-bold text-white">{net.name}</h4>
                        <span className="px-2 py-0.5 rounded bg-gray-900 border border-gray-700 font-mono text-[11px] text-gray-400">
                          {net.slug}
                        </span>
                        <span className="px-2 py-0.5 rounded-full bg-indigo-900/50 border border-indigo-600/50 text-[11px] text-indigo-200">
                          {net.guild_count} {net.guild_count === 1 ? 'server' : 'servers'}
                        </span>
                      </div>
                      {net.description && (
                        <p className="text-xs text-gray-400 mt-1">{net.description}</p>
                      )}
                    </div>
                    <div className="flex items-center gap-1.5 shrink-0">
                      <button
                        type="button"
                        onClick={() => startEdit(net)}
                        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 transition"
                      >
                        <PencilSquareIcon className="h-3.5 w-3.5" />
                        Edit
                      </button>
                      <button
                        type="button"
                        onClick={() => openDeleteNetworkDialog(net)}
                        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-red-900/50 hover:bg-clay-fill text-red-200 hover:text-on-accent border border-red-700/60 transition"
                      >
                        <TrashIcon className="h-3.5 w-3.5" />
                        Delete
                      </button>
                    </div>
                  </div>

                  <div className="flex flex-wrap gap-2 text-[11px]">
                    <span
                      className={`px-2.5 py-1 rounded-full border ${
                        net.share_tomato_economy
                          ? 'bg-emerald-900/40 border-emerald-700 text-emerald-200'
                          : 'bg-gray-900 border-gray-700 text-gray-500'
                      }`}
                    >
                      🍅 Shared Tomato Economy: {net.share_tomato_economy ? 'On' : 'Off'}
                    </span>
                    <span
                      className={`px-2.5 py-1 rounded-full border ${
                        net.share_privacy_preferences
                          ? 'bg-emerald-900/40 border-emerald-700 text-emerald-200'
                          : 'bg-gray-900 border-gray-700 text-gray-500'
                      }`}
                    >
                      🔒 Shared Privacy Opt-Outs: {net.share_privacy_preferences ? 'On' : 'Off'}
                    </span>
                    <span
                      className={`px-2.5 py-1 rounded-full border ${
                        net.share_givebutter_supporters
                          ? 'bg-emerald-900/40 border-emerald-700 text-emerald-200'
                          : 'bg-gray-900 border-gray-700 text-gray-500'
                      }`}
                    >
                      💖 Shared Givebutter Supporters:{' '}
                      {net.share_givebutter_supporters ? 'On' : 'Off'}
                    </span>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Create / Edit Network Form */}
        <form
          onSubmit={handleSaveNetwork}
          className="rounded-xl bg-gray-800 border border-gray-700 p-5 space-y-4 h-fit"
        >
          <div className="flex items-center justify-between">
            <h3 className="text-base font-bold text-white flex items-center gap-1.5">
              {editingId ? (
                <PencilSquareIcon className="h-4 w-4 text-indigo-400" />
              ) : (
                <PlusIcon className="h-4 w-4 text-indigo-400" />
              )}
              {editingId ? 'Edit Community Network' : 'Create Community Network'}
            </h3>
            {editingId && (
              <button
                type="button"
                onClick={startCreate}
                className="text-xs text-gray-400 hover:text-white"
              >
                Cancel
              </button>
            )}
          </div>

          <div className="space-y-1">
            <label htmlFor="net-name" className="block text-xs font-medium text-gray-300">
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
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            />
          </div>

          {!editingId && (
            <div className="space-y-1">
              <label htmlFor="net-slug" className="block text-xs font-medium text-gray-300">
                Slug (Optional)
              </label>
              <input
                id="net-slug"
                type="text"
                maxLength={50}
                value={netForm.slug}
                onChange={(e) => setNetForm((f) => ({ ...f, slug: e.target.value }))}
                placeholder="auto-generated from name"
                className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs font-mono text-gray-200"
              />
            </div>
          )}

          <div className="space-y-1">
            <label htmlFor="net-desc" className="block text-xs font-medium text-gray-300">
              Description
            </label>
            <textarea
              id="net-desc"
              rows={2}
              maxLength={240}
              value={netForm.description}
              onChange={(e) => setNetForm((f) => ({ ...f, description: e.target.value }))}
              placeholder="Optional note about which sister servers belong to this network"
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
            />
          </div>

          <div className="space-y-2.5 pt-1">
            <p className="text-xs font-semibold text-gray-300">Shared Features Across Network</p>
            <label className="flex items-start gap-2.5 text-xs text-gray-300 cursor-pointer">
              <input
                type="checkbox"
                checked={netForm.share_tomato_economy}
                onChange={(e) =>
                  setNetForm((f) => ({ ...f, share_tomato_economy: e.target.checked }))
                }
                className="mt-0.5 h-4 w-4 rounded border-gray-600 bg-gray-900 accent-indigo-500"
              />
              <span>
                <strong className="text-white block">Share Tomato Game Economy</strong>
                Coins, bags, badges, and stats travel with members across linked servers.
              </span>
            </label>
            <label className="flex items-start gap-2.5 text-xs text-gray-300 cursor-pointer">
              <input
                type="checkbox"
                checked={netForm.share_privacy_preferences}
                onChange={(e) =>
                  setNetForm((f) => ({ ...f, share_privacy_preferences: e.target.checked }))
                }
                className="mt-0.5 h-4 w-4 rounded border-gray-600 bg-gray-900 accent-indigo-500"
              />
              <span>
                <strong className="text-white block">Share Privacy Preferences</strong>
                Opt-outs and consents apply across every server in this network.
              </span>
            </label>
            <label className="flex items-start gap-2.5 text-xs text-gray-300 cursor-pointer">
              <input
                type="checkbox"
                checked={netForm.share_givebutter_supporters}
                onChange={(e) =>
                  setNetForm((f) => ({ ...f, share_givebutter_supporters: e.target.checked }))
                }
                className="mt-0.5 h-4 w-4 rounded border-gray-600 bg-gray-900 accent-indigo-500"
              />
              <span>
                <strong className="text-white block">Share Givebutter Supporters</strong>
                Verified donors automatically receive each server&apos;s local Supporter role (when
                linked to the Primary Server&apos;s network).
              </span>
            </label>
          </div>

          <button
            type="submit"
            disabled={savingNet}
            className="w-full py-2 px-4 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50 transition"
          >
            {savingNet ? 'Saving...' : editingId ? 'Save Network Changes' : 'Create Network'}
          </button>
        </form>
      </div>

      {/* All Servers Table */}
      <section className="space-y-4">
        <div className="flex items-center gap-2">
          <ServerStackIcon className="h-5 w-5 text-indigo-300" />
          <h3 className="text-lg font-semibold text-white">All Known Servers ({guilds.length})</h3>
        </div>

        {guilds.length === 0 ? (
          <div className="rounded-xl bg-gray-800 border border-gray-700 p-6 text-sm text-gray-400">
            No servers registered yet.
          </div>
        ) : (
          <div className="space-y-3">
            {guilds.map((g) => {
              const draft = guildDrafts[g.guild_id] || { networkId: '', mergeTomato: false };
              const currentNetStr =
                g.network_id !== null && g.network_id !== undefined ? String(g.network_id) : '';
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
                  className="rounded-xl bg-gray-800 border border-gray-700 p-4 flex flex-col lg:flex-row lg:items-center justify-between gap-4"
                >
                  <div className="flex items-start gap-3 min-w-0">
                    {g.icon_url ? (
                      <img
                        src={g.icon_url}
                        alt=""
                        className="h-11 w-11 rounded-xl object-cover border border-gray-700 shrink-0"
                      />
                    ) : (
                      <div className="h-11 w-11 rounded-xl bg-gray-900 border border-gray-700 text-indigo-200 font-bold flex items-center justify-center shrink-0">
                        {(g.name || 'S').slice(0, 2).toUpperCase()}
                      </div>
                    )}
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 flex-wrap">
                        {canOpenDashboard ? (
                          <Link
                            to={`/g/${g.guild_id}`}
                            className="text-sm font-bold text-white hover:text-indigo-300 truncate"
                          >
                            {g.name}
                          </Link>
                        ) : (
                          <span
                            className="text-sm font-bold text-gray-300 truncate"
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
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[10px] font-semibold bg-amber-900/50 text-amber-200 border border-amber-500/50">
                            <StarIcon className="h-3 w-3" />
                            Primary
                          </span>
                        )}
                        {!isAllowed && (
                          <span className="px-2 py-0.5 rounded-full text-[10px] font-medium border bg-red-950/60 text-red-200 border-red-700/70">
                            Not in Allowlist
                          </span>
                        )}
                        {!g.is_active && (
                          <span className="px-2 py-0.5 rounded-full text-[10px] font-medium border bg-gray-900 text-gray-400 border-gray-700">
                            Inactive
                          </span>
                        )}
                        <span
                          className={`px-2 py-0.5 rounded-full text-[10px] font-medium border ${
                            g.connected
                              ? 'bg-emerald-900/40 text-emerald-300 border-emerald-700/60'
                              : 'bg-gray-900 text-gray-400 border-gray-700'
                          }`}
                        >
                          {g.connected ? 'Connected' : 'Offline'}
                        </span>
                        {g.setup_completed && (
                          <span className="inline-flex items-center gap-0.5 text-[10px] text-emerald-300">
                            <CheckCircleIcon className="h-3 w-3" />
                            Configured
                          </span>
                        )}
                        {g.bot_nickname && (
                          <span
                            className="px-2 py-0.5 rounded-full text-[10px] font-medium bg-indigo-950/70 text-indigo-200 border border-indigo-500/40"
                            title="Custom server bot nickname (default: WLMNOP)"
                          >
                            Bot: {g.bot_nickname}
                          </span>
                        )}
                      </div>
                      <p className="text-[11px] text-gray-400 mt-0.5">
                        <span className="font-mono">{g.guild_id}</span>
                        {g.member_count !== null && g.member_count !== undefined
                          ? ` · ${g.member_count.toLocaleString()} members`
                          : ''}
                        {' · Last seen '}
                        <TimeDisplay value={g.last_seen_at} />
                      </p>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-2.5">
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
                      className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-1.5 text-xs text-white"
                    >
                      <option value="">Standalone (Isolated)</option>
                      {networks.map((n) => (
                        <option key={n.id} value={String(n.id)}>
                          Network: {n.name}
                        </option>
                      ))}
                    </select>

                    {canMergeTomato && (
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-gray-300 cursor-pointer">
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
                          className="h-3.5 w-3.5 rounded border-gray-600 bg-gray-900 accent-indigo-500"
                        />
                        Merge Tomato balances
                      </label>
                    )}

                    <button
                      type="button"
                      disabled={isRowBusy || !changed}
                      onClick={() => requestAssignNetwork(g)}
                      className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40 transition"
                    >
                      {isSavingNet ? 'Saving...' : 'Save Network'}
                    </button>

                    {!g.is_primary && (
                      <button
                        type="button"
                        disabled={isRowBusy}
                        onClick={() => setPendingPrimary(g)}
                        className="px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 disabled:opacity-40 transition"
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

      {/* Network-Wide GDPR Erasure (Bot Owner Only) */}
      <section className="rounded-xl bg-red-950/20 border border-red-800/60 p-5 space-y-4">
        <div className="flex items-start gap-3">
          <ShieldExclamationIcon className="h-5 w-5 text-red-400 shrink-0 mt-0.5" />
          <div>
            <h3 className="text-base font-semibold text-red-200">
              Network-Wide GDPR Erasure (Bot Owner)
            </h3>
            <p className="text-xs text-red-100/80 mt-0.5 max-w-3xl leading-relaxed">
              Erase a member&apos;s personal records across every server in a Community Network,
              including shared network Tomato wallets, shared privacy records, and shared Givebutter
              donor links (revoking Supporter roles across participating servers). Safety warnings
              and moderation audit logs remain legally exempt.
            </p>
          </div>
        </div>

        {networks.length === 0 ? (
          <p className="text-xs text-gray-400">
            Create a Community Network first to run network-wide GDPR erasures.
          </p>
        ) : (
          <form onSubmit={handlePreviewNetworkErasure} className="space-y-3">
            <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
              <div className="space-y-1">
                <label htmlFor="owner-erase-net" className="block text-xs font-medium text-gray-300">
                  Community Network
                </label>
                <select
                  id="owner-erase-net"
                  value={eraseNetworkId}
                  onChange={(e) => {
                    setEraseNetworkId(e.target.value);
                    setErasePreview(null);
                  }}
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs text-white"
                >
                  {networks.map((n) => (
                    <option key={n.id} value={String(n.id)}>
                      {n.name} ({n.guild_count} {n.guild_count === 1 ? 'server' : 'servers'})
                    </option>
                  ))}
                </select>
              </div>
              <div className="space-y-1">
                <label htmlFor="owner-erase-uid" className="block text-xs font-medium text-gray-300">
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
                  className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-xs font-mono text-white placeholder-gray-500"
                />
              </div>
              <div className="flex items-end">
                <button
                  type="submit"
                  disabled={erasePreviewBusy || !eraseNetworkId || !eraseUserId.trim()}
                  className="w-full inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-red-700 hover:bg-red-600 text-white disabled:opacity-50 transition"
                >
                  <ExclamationTriangleIcon className="h-4 w-4" />
                  {erasePreviewBusy ? 'Checking Records...' : 'Preview Network Erasure'}
                </button>
              </div>
            </div>
          </form>
        )}

        {eraseDone && (
          <div className="rounded-lg bg-emerald-950/50 border border-emerald-600/60 p-4 text-xs text-emerald-100 space-y-1">
            <p className="font-semibold text-emerald-300">
              Network-Wide Erasure Completed ({eraseDone.networkName} · User {eraseDone.userId})
            </p>
            <p>
              Deleted {eraseDone.summary?.total_deleted ?? 0} record(s), anonymized{' '}
              {eraseDone.summary?.total_anonymized ?? 0} contribution(s), and retained{' '}
              {eraseDone.summary?.total_exempt ?? 0} safety/moderation record(s).
            </p>
          </div>
        )}

        {erasePreview && (
          <div className="rounded-lg bg-gray-900/90 border border-red-600/60 p-4 space-y-3 text-xs text-gray-200">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <p className="font-semibold text-red-200 text-sm">
                Erasure Preview: {erasePreview.networkName} · User{' '}
                <span className="font-mono">{erasePreview.userId}</span>
                {erasePreview.guildCount !== null ? ` (${erasePreview.guildCount} servers)` : ''}
              </p>
              <button
                type="button"
                onClick={() => setErasePreview(null)}
                className="text-xs text-gray-400 hover:text-white"
              >
                Dismiss
              </button>
            </div>
            <p>
              <strong>Will be permanently deleted ({erasePreview.summary?.total_deleted ?? 0}):</strong>{' '}
              {formatStepBreakdown(erasePreview.summary?.steps, ['hard_delete'])}
            </p>
            <p>
              <strong>
                Will be redacted &amp; anonymized ({erasePreview.summary?.total_anonymized ?? 0}):
              </strong>{' '}
              {formatStepBreakdown(erasePreview.summary?.steps, ['anonymize', 'sentinel'])}
            </p>
            <p>
              <strong>
                Retained for safety / legal accountability ({erasePreview.summary?.total_exempt ?? 0}):
              </strong>{' '}
              {formatStepBreakdown(erasePreview.summary?.steps, ['exempt'])}
            </p>
            <div className="flex flex-wrap gap-2 pt-1">
              <button
                type="button"
                onClick={() => setConfirmNetworkErase(true)}
                className="inline-flex items-center gap-1.5 rounded-lg bg-red-600 hover:bg-red-500 px-4 py-2 text-xs font-semibold text-white transition"
              >
                <TrashIcon className="h-4 w-4" />
                Execute Network Erasure...
              </button>
              <button
                type="button"
                onClick={() => setErasePreview(null)}
                className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3.5 py-2 text-xs font-semibold text-gray-100 transition"
              >
                Cancel
              </button>
            </div>
          </div>
        )}
      </section>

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
              className="block text-xs font-medium text-gray-200"
            >
              Destination Server for Shared Tomato Balances
            </label>
            <select
              id="disable-tomato-dest"
              value={disableTomatoDestGuildId}
              onChange={(e) => setDisableTomatoDestGuildId(e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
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
            <label htmlFor="delete-net-dest" className="block text-xs font-medium text-gray-200">
              Move Shared Tomato Balances To
            </label>
            <select
              id="delete-net-dest"
              value={deleteDestGuildId}
              onChange={(e) => setDeleteDestGuildId(e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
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
    </div>
  );
}
