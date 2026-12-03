import React, { useCallback, useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowDownTrayIcon,
  ArrowPathIcon,
  CheckCircleIcon,
  GlobeAltIcon,
  PencilSquareIcon,
  PlusIcon,
  ServerStackIcon,
  StarIcon,
  TrashIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch } from '../api';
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

  // Per-guild network assignment draft map: { [guildId]: { networkId: string, mergeTomato: boolean } }
  const [guildDrafts, setGuildDrafts] = useState({});
  const [busyGuildId, setBusyGuildId] = useState(null);
  const [deleteTarget, setDeleteTarget] = useState(null);
  const [deletingNet, setDeletingNet] = useState(false);

  // Platform ops
  const [syncingCmds, setSyncingCmds] = useState(false);
  const [backingUp, setBackingUp] = useState(false);

  const loadData = useCallback(async () => {
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/owner/guilds');
      const gList = data.guilds || [];
      setGuilds(gList);
      setNetworks(data.networks || []);
      setAllowedGuildIds(data.allowed_guild_ids || []);
      const drafts = {};
      for (const g of gList) {
        drafts[g.guild_id] = {
          networkId: g.network_id !== null && g.network_id !== undefined ? String(g.network_id) : '',
          mergeTomato: false,
        };
      }
      setGuildDrafts(drafts);
    } catch (err) {
      setError(err.message || 'Could not load owner networks console.');
    } finally {
      setLoading(false);
    }
  }, []);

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

  const handleSaveNetwork = async (e) => {
    e.preventDefault();
    const trimmedName = netForm.name.trim();
    if (!trimmedName) {
      toast.error('Network name is required.');
      return;
    }
    try {
      setSavingNet(true);
      if (editingId) {
        await apiFetch(`/api/owner/networks/${editingId}`, {
          method: 'PUT',
          body: JSON.stringify({
            name: trimmedName,
            description: netForm.description.trim(),
            share_tomato_economy: netForm.share_tomato_economy,
            share_privacy_preferences: netForm.share_privacy_preferences,
            share_givebutter_supporters: netForm.share_givebutter_supporters,
          }),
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
      startCreate();
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSavingNet(false);
    }
  };

  const handleDeleteNetwork = async () => {
    if (!deleteTarget) return;
    try {
      setDeletingNet(true);
      await apiFetch(`/api/owner/networks/${deleteTarget.id}`, { method: 'DELETE' });
      toast.success(`Deleted network "${deleteTarget.name}". All member servers are now standalone.`);
      if (editingId === deleteTarget.id) startCreate();
      setDeleteTarget(null);
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setDeletingNet(false);
    }
  };

  const handleAssignNetwork = async (guild) => {
    const draft = guildDrafts[guild.guild_id] || { networkId: '', mergeTomato: false };
    const nextNetId = draft.networkId ? Number(draft.networkId) : null;
    try {
      setBusyGuildId(guild.guild_id);
      const res = await apiFetch(`/api/owner/guilds/${guild.guild_id}/network`, {
        method: 'PUT',
        body: JSON.stringify({
          network_id: nextNetId,
          merge_tomato_into_network: Boolean(nextNetId && draft.mergeTomato),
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
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyGuildId(null);
    }
  };

  const handleSetPrimary = async (guild) => {
    try {
      setBusyGuildId(guild.guild_id);
      await apiFetch(`/api/owner/guilds/${guild.guild_id}/primary`, { method: 'PUT' });
      toast.success(`${guild.name} is now the Primary Server.`);
      await Promise.all([loadData(), refreshGuilds()]);
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyGuildId(null);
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
                        onClick={() => setDeleteTarget(net)}
                        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-red-900/50 hover:bg-red-700 text-red-200 hover:text-white border border-red-700/60 transition"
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
              <PlusIcon className="h-4 w-4 text-indigo-400" />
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
                Verified donors automatically receive each server&apos;s local Supporter role.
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
              const changed = draft.networkId !== currentNetStr || draft.mergeTomato;
              const isBusy = busyGuildId === g.guild_id;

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
                        <Link
                          to={`/g/${g.guild_id}`}
                          className="text-sm font-bold text-white hover:text-indigo-300 truncate"
                        >
                          {g.name}
                        </Link>
                        {g.is_primary && (
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[10px] font-semibold bg-amber-900/50 text-amber-200 border border-amber-500/50">
                            <StarIcon className="h-3 w-3" />
                            Primary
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
                      disabled={isBusy}
                      onChange={(e) =>
                        setGuildDrafts((prev) => ({
                          ...prev,
                          [g.guild_id]: { ...draft, networkId: e.target.value },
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

                    {draft.networkId && draft.networkId !== currentNetStr && (
                      <label className="inline-flex items-center gap-1.5 text-[11px] text-gray-300 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={draft.mergeTomato}
                          onChange={(e) =>
                            setGuildDrafts((prev) => ({
                              ...prev,
                              [g.guild_id]: { ...draft, mergeTomato: e.target.checked },
                            }))
                          }
                          className="h-3.5 w-3.5 rounded border-gray-600 bg-gray-900 accent-indigo-500"
                        />
                        Merge Tomato balances
                      </label>
                    )}

                    <button
                      type="button"
                      disabled={isBusy || !changed}
                      onClick={() => handleAssignNetwork(g)}
                      className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40 transition"
                    >
                      {isBusy ? 'Saving...' : 'Save Network'}
                    </button>

                    {!g.is_primary && (
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => handleSetPrimary(g)}
                        className="px-2.5 py-1.5 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 disabled:opacity-40 transition"
                        title="Make this the default server for Givebutter webhooks and bare portal links"
                      >
                        Set Primary
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        variant="danger"
        title={`Delete "${deleteTarget?.name}" network?`}
        description="Deleting a Community Network does not delete any server data. Every server currently in this network will become a standalone server."
        confirmLabel="Delete Network"
        busy={deletingNet}
        onConfirm={handleDeleteNetwork}
        onCancel={() => setDeleteTarget(null)}
      />
    </div>
  );
}
