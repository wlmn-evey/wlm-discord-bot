import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { apiFetch } from '../api';
import { GuildMetadataContext } from './GuildMetadataContext';

export function GuildMetadataProvider({ enabled, guildId, botOnline, children }) {
  const [metadata, setMetadata] = useState(null);
  const [loading, setLoading] = useState(false);

  const refreshMetadata = useCallback(async () => {
    if (!enabled || !guildId) return;
    try {
      setLoading(true);
      const data = await apiFetch('/api/guild/metadata', { guildId });
      setMetadata(data);
    } catch {
      // Non-fatal: pages still fall back gracefully when metadata isn't ready yet
    } finally {
      setLoading(false);
    }
  }, [enabled, guildId]);

  useEffect(() => {
    if (enabled && guildId) {
      refreshMetadata();
    } else {
      setMetadata(null);
    }
  }, [enabled, guildId, botOnline, refreshMetadata]);

  const value = useMemo(() => {
    const channels = metadata?.channels || [];
    const roles = metadata?.roles || [];
    const channelMap = new Map(channels.map((c) => [c.id, c]));
    const roleMap = new Map(roles.map((r) => [r.id, r]));

    const textChannels = channels.filter((c) => c.kind === 'text' || c.kind === 'news');
    const forumChannels = channels.filter((c) => c.kind === 'forum');
    const categories = channels.filter((c) => c.kind === 'category');

    const getChannel = (id) => (id ? channelMap.get(String(id)) || null : null);
    const getRole = (id) => (id ? roleMap.get(String(id)) || null : null);

    const channelPermissionStatus = (id) => {
      if (!id) return 'unassigned';
      if (!metadata?.bot_connected) return 'offline';
      const ch = channelMap.get(String(id));
      if (!ch) return 'missing';
      if (!ch.bot_can_view) return 'missing_view';
      if (!ch.bot_can_send) return 'missing_send';
      return 'ok';
    };

    return {
      metadata,
      loading,
      botConnected: Boolean(metadata?.bot_connected),
      guildId: metadata?.guild_id || guildId || null,
      guildName: metadata?.guild_name || null,
      channels,
      textChannels,
      forumChannels,
      categories,
      roles,
      getChannel,
      getRole,
      channelPermissionStatus,
      refreshMetadata,
    };
  }, [metadata, guildId, loading, refreshMetadata]);

  return <GuildMetadataContext.Provider value={value}>{children}</GuildMetadataContext.Provider>;
}
