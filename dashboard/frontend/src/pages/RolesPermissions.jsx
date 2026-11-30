import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  ArrowPathIcon,
  BarsArrowUpIcon,
  ExclamationTriangleIcon,
  TableCellsIcon,
} from '@heroicons/react/24/outline';
import PageGuideLayout from '../components/PageGuideLayout';
import ChannelAccessMatrix from '../components/roles/ChannelAccessMatrix';
import ChannelOverwriteModal from '../components/roles/ChannelOverwriteModal';
import RolePriorityManager from '../components/roles/RolePriorityManager';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { apiFetch } from '../api';

export default function RolesPermissions({ onDirtyChange }) {
  const toast = useToast();
  const { refreshMetadata } = useGuildMetadata();

  const [data, setData] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState(null);
  const [activeTab, setActiveTab] = useState('matrix');
  const [focusedRoleId, setFocusedRoleId] = useState(null);
  const [selectedCell, setSelectedCell] = useState(null);

  const loadMatrix = useCallback(async ({ silent = false } = {}) => {
    try {
      if (silent) setRefreshing(true);
      else setLoading(true);
      setError(null);
      const res = await apiFetch('/api/roles/matrix');
      setData(res);
    } catch (e) {
      setError(e.message || 'Failed to load roles and permissions matrix.');
    } finally {
      setLoading(false);
      setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    loadMatrix();
  }, [loadMatrix]);

  const roles = useMemo(() => data?.roles || [], [data]);
  const channels = useMemo(() => data?.channels || [], [data]);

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
    return {
      totalRoles: roles.length,
      staffRoles,
      cosmeticRoles,
      contentChannels: contentChannels.length,
      categories: categories.length,
      customOverwrites,
    };
  }, [roles, channels]);

  const handleSavePositions = async (positions) => {
    try {
      const res = await apiFetch('/api/roles/positions', {
        method: 'PUT',
        body: JSON.stringify({ positions }),
      });
      toast.success(
        `Saved ${res.updated_count} role ${res.updated_count === 1 ? 'priority' : 'priorities'} in Discord.`
      );
      onDirtyChange?.(false);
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

  const handleInspectRoleInMatrix = (roleId) => {
    setFocusedRoleId(roleId);
    setActiveTab('matrix');
  };

  const handleToggleRoleHeader = (roleId) => {
    setFocusedRoleId((prev) => (prev === roleId ? null : roleId));
  };

  const botTopRole = roles.find((r) => r.id === data?.bot_top_role_id) || null;

  return (
    <PageGuideLayout
      pageKey="roles-permissions"
      title="Roles & Permissions"
      subtitle="Bird's-eye view of every role's priority, color hierarchy, and channel access across your Discord server."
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
          <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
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
              <div className="text-2xl font-bold text-indigo-300 mt-1">{stats.customOverwrites}</div>
              <div className="text-[11px] text-gray-400 mt-1">
                Explicit role overrides active
              </div>
            </div>
            <div className="bg-gray-800/80 border border-gray-700 rounded-xl p-4">
              <div className="text-xs text-gray-400">Bot Hierarchy Ceiling</div>
              <div className="text-sm font-bold text-white mt-1.5 truncate">
                {botTopRole ? `@${botTopRole.name}` : 'Unknown'}
              </div>
              <div className="text-[11px] mt-1">
                {data.bot_can_manage_roles ? (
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
          <div className="flex flex-wrap items-center gap-2 border-b border-gray-800 pb-3">
            <button
              type="button"
              onClick={() => setActiveTab('matrix')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'matrix'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <TableCellsIcon className="h-4 w-4" />
              Channel Access Matrix
            </button>
            <button
              type="button"
              onClick={() => setActiveTab('priorities')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-semibold border transition ${
                activeTab === 'priorities'
                  ? 'bg-indigo-600/25 text-indigo-100 border-indigo-500/50'
                  : 'bg-gray-800/80 text-gray-400 border-gray-700 hover:text-white'
              }`}
            >
              <BarsArrowUpIcon className="h-4 w-4" />
              Role Priority &amp; Hierarchy
              {data.recommended_splatted_position != null && (
                <span className="ml-1 px-1.5 py-0.5 rounded-full text-[10px] bg-red-500/25 text-red-200 border border-red-500/40">
                  Tip
                </span>
              )}
            </button>
          </div>

          {activeTab === 'matrix' ? (
            <ChannelAccessMatrix
              roles={roles}
              channels={channels}
              focusedRoleId={focusedRoleId}
              onClearFocusedRole={() => setFocusedRoleId(null)}
              onSelectRoleHeader={handleToggleRoleHeader}
              onSelectCell={(channel, role, access) => setSelectedCell({ channel, role, access })}
            />
          ) : (
            <RolePriorityManager
              roles={roles}
              totalContentChannels={stats.contentChannels}
              botTopRoleId={data.bot_top_role_id}
              botCanManageRoles={data.bot_can_manage_roles}
              actorCanEdit={data.actor_can_edit}
              splattedRoleId={data.splatted_role_id}
              recommendedSplattedPosition={data.recommended_splatted_position}
              onSavePositions={handleSavePositions}
              onInspectRoleInMatrix={handleInspectRoleInMatrix}
              onDirtyChange={onDirtyChange}
            />
          )}
        </div>
      )}

      <ChannelOverwriteModal
        open={Boolean(selectedCell)}
        channel={selectedCell?.channel}
        role={selectedCell?.role}
        access={selectedCell?.access}
        canEdit={Boolean(data?.actor_can_edit)}
        onClose={() => setSelectedCell(null)}
        onSave={handleSaveOverwrite}
        onReset={handleResetOverwrite}
      />
    </PageGuideLayout>
  );
}
