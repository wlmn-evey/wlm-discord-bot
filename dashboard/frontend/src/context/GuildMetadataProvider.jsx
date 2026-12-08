import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { DEFAULT_BOT_NAME } from '../utils/format';
import { GuildMetadataContext } from './GuildMetadataContext';

export function GuildMetadataProvider({ enabled, guildId, botOnline, children }) {
  const [metadata, setMetadata] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const metaGuard = useAbortableRequest();

  const refreshMetadata = useCallback(async () => {
    if (!enabled || !guildId) return;
    const { signal, isCurrent } = metaGuard.begin();
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/guild/metadata', { guildId, signal });
      if (!isCurrent()) return;
      setMetadata(data);
      setError(null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setError(err?.message || 'Could not load server channels and roles.');
    } finally {
      if (isCurrent()) {
        setLoading(false);
      }
    }
  }, [enabled, guildId, metaGuard]);

  const applyBotNicknameUpdate = useCallback((res) => {
    if (!res) return;
    setMetadata((prev) =>
      prev
        ? {
            ...prev,
            bot_nickname: res.bot_nickname ?? null,
            bot_display_name: res.bot_display_name || res.bot_nickname || DEFAULT_BOT_NAME,
            bot_global_name: res.bot_global_name || prev.bot_global_name || DEFAULT_BOT_NAME,
          }
        : prev
    );
  }, []);

  useEffect(() => {
    if (enabled && guildId) {
      refreshMetadata();
    } else {
      metaGuard.abort();
      setMetadata(null);
      setError(null);
    }
  }, [enabled, guildId, botOnline, refreshMetadata, metaGuard]);

  const derived = useMemo(() => {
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

    const botNickname = metadata?.bot_nickname || null;
    const botDisplayName = metadata?.bot_display_name || botNickname || DEFAULT_BOT_NAME;
    const botGlobalName = metadata?.bot_global_name || DEFAULT_BOT_NAME;

    return {
      botConnected: Boolean(metadata?.bot_connected),
      botNickname,
      botDisplayName,
      botGlobalName,
      botAvatarUrl: metadata?.bot_avatar_url || null,
      botCanChangeNickname: Boolean(metadata?.bot_can_change_nickname),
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
    };
  }, [metadata, guildId]);

  const value = useMemo(
    () => ({
      metadata,
      loading,
      error,
      ...derived,
      refreshMetadata,
      applyBotNicknameUpdate,
    }),
    [metadata, loading, error, derived, refreshMetadata, applyBotNicknameUpdate]
  );

  return <GuildMetadataContext.Provider value={value}>{children}</GuildMetadataContext.Provider>;
}
