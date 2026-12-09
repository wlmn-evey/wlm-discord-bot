import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { getGuildMetadata, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { isSandboxGuildId } from '../sandbox/constants';
import { subscribeSandboxChanges } from '../sandbox/sandboxEngine';
import { DEFAULT_BOT_NAME } from '../utils/format';
import { GuildMetadataContext } from './GuildMetadataContext';

const OPTIMISTIC_UPSERT_TTL_MS = 15_000;

function sortChannels(list) {
  return [...list].sort((a, b) => {
    const pa = typeof a.position === 'number' ? a.position : Number.MAX_SAFE_INTEGER;
    const pb = typeof b.position === 'number' ? b.position : Number.MAX_SAFE_INTEGER;
    if (pa !== pb) return pa - pb;
    return String(a.name || '').localeCompare(String(b.name || ''));
  });
}

function sortRolesDesc(list) {
  return [...list].sort((a, b) => {
    const pa = typeof a.position === 'number' ? a.position : 0;
    const pb = typeof b.position === 'number' ? b.position : 0;
    if (pa !== pb) return pb - pa;
    try {
      const ai = BigInt(a.id);
      const bi = BigInt(b.id);
      if (ai < bi) return -1;
      if (ai > bi) return 1;
      return 0;
    } catch {
      return String(a.id || '').localeCompare(String(b.id || ''));
    }
  });
}

function normalizeBotPermissions(raw) {
  if (!raw || typeof raw !== 'object') return null;
  return {
    manage_roles: Boolean(raw.manage_roles),
    manage_channels: Boolean(raw.manage_channels),
    manage_nicknames: Boolean(raw.manage_nicknames),
    create_private_threads: Boolean(raw.create_private_threads),
    create_public_threads: Boolean(raw.create_public_threads),
    manage_threads: Boolean(raw.manage_threads),
    send_messages_in_threads: Boolean(raw.send_messages_in_threads),
    moderate_members: Boolean(raw.moderate_members),
    view_audit_log: Boolean(raw.view_audit_log),
    embed_links: Boolean(raw.embed_links),
    attach_files: Boolean(raw.attach_files),
    add_reactions: Boolean(raw.add_reactions),
    manage_messages: Boolean(raw.manage_messages),
    manage_webhooks: Boolean(raw.manage_webhooks),
  };
}

function parseStagedPayload(action) {
  if (!action || typeof action !== 'object') return {};
  if (action.payload && typeof action.payload === 'object') return action.payload;
  if (typeof action.payload_json === 'string' && action.payload_json.trim()) {
    try {
      const parsed = JSON.parse(action.payload_json);
      return parsed && typeof parsed === 'object' ? parsed : {};
    } catch {
      return {};
    }
  }
  return {};
}

function normalizeStagedAction(action, previewEntity = null) {
  if (!action || typeof action !== 'object') return null;
  const rawId = String(action.id || previewEntity?.staged_action_id || '').trim();
  const cleanId = rawId.startsWith('staged:') ? rawId.slice('staged:'.length) : rawId;
  if (!cleanId) return null;
  const syntheticId = action.synthetic_id
    ? String(action.synthetic_id)
    : `staged:${cleanId}`;
  return {
    ...action,
    id: cleanId,
    synthetic_id: syntheticId,
    status: action.status || 'staged',
    payload: parseStagedPayload(action),
    ...(previewEntity ? { _preview_entity: previewEntity } : {}),
  };
}

function synthesizeStagedEntity(action, existingChannels) {
  if (!action || (action.status && action.status !== 'staged')) return null;
  const syntheticId = action.synthetic_id || `staged:${action.id}`;
  const payload = parseStagedPayload(action);
  const embedded = action._preview_entity || action.preview_entity || null;

  if (action.action_type === 'create_role') {
    const cleanName = String(
      embedded?.name || payload.name || String(action.display_name || 'Staged Role').replace(/^@+/, '')
    ).trim();
    return {
      kind: 'role',
      entity: {
        color: Number(embedded?.color ?? payload.color ?? action.color ?? 0),
        position: 1,
        managed: false,
        hoist: Boolean(embedded?.hoist ?? payload.hoist),
        mentionable: Boolean(embedded?.mentionable ?? payload.mentionable),
        bot_can_manage: true,
        cosmetic_eligible: true,
        member_count: 0,
        is_staff: false,
        staff_tag: null,
        ...embedded,
        id: syntheticId,
        name: cleanName,
        is_staged: true,
        staged_action_id: action.id,
        preview_summary: action.preview_summary || '',
        setting_key: action.setting_key || null,
      },
    };
  }

  if (action.action_type === 'create_category' || action.action_type === 'create_channel') {
    const isCat = action.action_type === 'create_category';
    const chKind = isCat ? 'category' : embedded?.kind || payload.kind || action.kind || 'text';
    const cleanName = String(
      embedded?.name ||
        payload.name ||
        String(action.display_name || (isCat ? 'Staged Category' : 'staged-channel')).replace(
          /^(?:#|💬|📢|📁)+/u,
          ''
        )
    ).trim();
    const parentId = isCat
      ? null
      : embedded?.parent_id || payload.parent_id
        ? String(embedded?.parent_id || payload.parent_id)
        : null;
    const parentMatch = parentId
      ? existingChannels.find((c) => String(c.id) === parentId)
      : null;

    return {
      kind: 'channel',
      entity: {
        position: 999,
        topic: isCat ? null : embedded?.topic ?? payload.topic ?? null,
        is_private:
          embedded?.is_private ??
          (payload.privacy_preset === 'staff_only' ||
            payload.privacy_preset === 'waiting_room_gated' ||
            Boolean(payload.private_to_staff)),
        bot_can_view: true,
        bot_can_send: true,
        bot_can_manage: true,
        bot_can_embed_links: true,
        bot_can_create_private_threads: chKind === 'text',
        bot_can_manage_threads: !isCat,
        ...embedded,
        id: syntheticId,
        name: cleanName,
        kind: chKind,
        parent_id: parentId,
        parent_name: embedded?.parent_name ?? parentMatch?.name ?? null,
        is_staged: true,
        staged_action_id: action.id,
        preview_summary: action.preview_summary || '',
        setting_key: action.setting_key || null,
      },
    };
  }

  return null;
}

export function GuildMetadataProvider({ enabled, guildId, botOnline, children }) {
  const [metadata, setMetadata] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const metaGuard = useAbortableRequest();
  const recentUpsertsRef = useRef({
    guildId: null,
    channels: new Map(),
    roles: new Map(),
    stagedAdded: new Map(),
    stagedRemoved: new Map(),
  });

  const resetOptimisticStore = useCallback((targetGuildId) => {
    recentUpsertsRef.current = {
      guildId: targetGuildId,
      channels: new Map(),
      roles: new Map(),
      stagedAdded: new Map(),
      stagedRemoved: new Map(),
    };
  }, []);

  const mergeRecentUpserts = useCallback((data, targetGuildId) => {
    if (!data || typeof data !== 'object') return data;
    const store = recentUpsertsRef.current;
    if (store.guildId !== targetGuildId) return data;
    const now = Date.now();

    const serverChannels = Array.isArray(data.channels) ? data.channels : [];
    const serverChIds = new Set(serverChannels.map((c) => String(c.id)));
    const extraChannels = [];
    for (const [id, entry] of store.channels.entries()) {
      if (serverChIds.has(id) || entry.expiresAt <= now) {
        store.channels.delete(id);
      } else {
        extraChannels.push(entry.item);
      }
    }

    const serverRoles = Array.isArray(data.roles) ? data.roles : [];
    const serverRoleIds = new Set(serverRoles.map((r) => String(r.id)));
    const extraRoles = [];
    for (const [id, entry] of store.roles.entries()) {
      if (serverRoleIds.has(id) || entry.expiresAt <= now) {
        store.roles.delete(id);
      } else {
        extraRoles.push(entry.item);
      }
    }

    // Merge optimistic staged actions & removals
    const serverStaged = Array.isArray(data.staged_actions) ? data.staged_actions : [];
    const serverStagedIds = new Set(serverStaged.map((a) => String(a.id)));

    const removedIds = new Set();
    for (const [id, expiresAt] of store.stagedRemoved.entries()) {
      if (!serverStagedIds.has(id) || expiresAt <= now) {
        store.stagedRemoved.delete(id);
      } else {
        removedIds.add(id);
      }
    }

    const extraStaged = [];
    for (const [id, entry] of store.stagedAdded.entries()) {
      if (serverStagedIds.has(id) || entry.expiresAt <= now) {
        store.stagedAdded.delete(id);
      } else if (!removedIds.has(id)) {
        extraStaged.push(entry.item);
      }
    }

    const mergedStaged = [
      ...serverStaged.filter((a) => !removedIds.has(String(a.id))),
      ...extraStaged,
    ];

    if (
      extraChannels.length === 0 &&
      extraRoles.length === 0 &&
      extraStaged.length === 0 &&
      removedIds.size === 0
    ) {
      return data;
    }

    return {
      ...data,
      channels:
        extraChannels.length > 0
          ? sortChannels([...serverChannels, ...extraChannels])
          : serverChannels,
      roles:
        extraRoles.length > 0 ? sortRolesDesc([...serverRoles, ...extraRoles]) : serverRoles,
      staged_actions: mergedStaged,
    };
  }, []);

  const refreshMetadata = useCallback(
    async ({ fresh = false } = {}) => {
      if (!enabled || !guildId) return null;
      const { signal, isCurrent } = metaGuard.begin();
      try {
        setLoading(true);
        setError(null);
        const data = await getGuildMetadata(guildId, { fresh, signal });
        if (!isCurrent()) return null;
        const merged = mergeRecentUpserts(data, guildId);
        setMetadata(merged);
        setError(null);
        return merged;
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return null;
        setError(err?.message || 'Could not load server channels and roles.');
        return null;
      } finally {
        if (isCurrent()) {
          setLoading(false);
        }
      }
    },
    [enabled, guildId, metaGuard, mergeRecentUpserts]
  );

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

  const upsertChannel = useCallback(
    (channel) => {
      if (!channel || !channel.id) return;
      const normalizedId = String(channel.id);
      const parentId = channel.parent_id ? String(channel.parent_id) : null;
      const optimisticChannel = {
        bot_can_view: true,
        bot_can_send: true,
        bot_can_manage: true,
        bot_can_embed_links: true,
        bot_can_create_private_threads: channel.kind === 'text',
        bot_can_manage_threads: true,
        ...channel,
        id: normalizedId,
        parent_id: parentId,
      };
      if (recentUpsertsRef.current.guildId !== guildId) {
        resetOptimisticStore(guildId);
      }
      recentUpsertsRef.current.channels.set(normalizedId, {
        item: optimisticChannel,
        expiresAt: Date.now() + OPTIMISTIC_UPSERT_TTL_MS,
      });
      setMetadata((prev) => {
        const base = prev || {
          bot_connected: true,
          guild_id: guildId || null,
          channels: [],
          roles: [],
          staged_actions: [],
        };
        const existingList = Array.isArray(base.channels) ? base.channels : [];
        const parentObj = parentId
          ? existingList.find((c) => String(c.id) === parentId && c.kind === 'category')
          : null;
        const nextChannel = {
          ...optimisticChannel,
          parent_name: channel.parent_name ?? parentObj?.name ?? null,
        };
        recentUpsertsRef.current.channels.set(normalizedId, {
          item: nextChannel,
          expiresAt: Date.now() + OPTIMISTIC_UPSERT_TTL_MS,
        });
        const filtered = existingList.filter((c) => String(c.id) !== normalizedId);
        return {
          ...base,
          channels: sortChannels([...filtered, nextChannel]),
        };
      });
    },
    [guildId, resetOptimisticStore]
  );

  const upsertRole = useCallback(
    (role) => {
      if (!role || !role.id) return;
      const normalizedId = String(role.id);
      const nextRole = {
        color: 0,
        position: 1,
        managed: false,
        hoist: false,
        mentionable: false,
        bot_can_manage: true,
        cosmetic_eligible: true,
        member_count: 0,
        ...role,
        id: normalizedId,
      };
      if (recentUpsertsRef.current.guildId !== guildId) {
        resetOptimisticStore(guildId);
      }
      recentUpsertsRef.current.roles.set(normalizedId, {
        item: nextRole,
        expiresAt: Date.now() + OPTIMISTIC_UPSERT_TTL_MS,
      });
      setMetadata((prev) => {
        const base = prev || {
          bot_connected: true,
          guild_id: guildId || null,
          channels: [],
          roles: [],
          staged_actions: [],
        };
        const existingList = Array.isArray(base.roles) ? base.roles : [];
        const filtered = existingList.filter((r) => String(r.id) !== normalizedId);
        return {
          ...base,
          roles: sortRolesDesc([...filtered, nextRole]),
        };
      });
    },
    [guildId, resetOptimisticStore]
  );

  const upsertStagedAction = useCallback(
    (stagedAction, previewEntity = null) => {
      const normalized = normalizeStagedAction(stagedAction, previewEntity);
      if (!normalized) return;
      if (recentUpsertsRef.current.guildId !== guildId) {
        resetOptimisticStore(guildId);
      }
      recentUpsertsRef.current.stagedRemoved.delete(normalized.id);
      recentUpsertsRef.current.stagedAdded.set(normalized.id, {
        item: normalized,
        expiresAt: Date.now() + OPTIMISTIC_UPSERT_TTL_MS,
      });
      setMetadata((prev) => {
        const base = prev || {
          bot_connected: true,
          guild_id: guildId || null,
          channels: [],
          roles: [],
          rehearsal_mode: true,
          rehearsal_started_at: null,
          staged_actions: [],
        };
        const existing = Array.isArray(base.staged_actions) ? base.staged_actions : [];
        const filtered = existing.filter((a) => String(a.id) !== normalized.id);
        return {
          ...base,
          staged_actions: [...filtered, normalized],
        };
      });
    },
    [guildId, resetOptimisticStore]
  );

  const removeStagedAction = useCallback(
    (id) => {
      if (!id) return;
      const raw = String(id).trim();
      const cleanId = raw.startsWith('staged:') ? raw.slice('staged:'.length) : raw;
      if (!cleanId) return;
      if (recentUpsertsRef.current.guildId !== guildId) {
        resetOptimisticStore(guildId);
      }
      recentUpsertsRef.current.stagedAdded.delete(cleanId);
      recentUpsertsRef.current.stagedRemoved.set(cleanId, Date.now() + OPTIMISTIC_UPSERT_TTL_MS);
      setMetadata((prev) => {
        if (!prev) return prev;
        const existing = Array.isArray(prev.staged_actions) ? prev.staged_actions : [];
        return {
          ...prev,
          staged_actions: existing.filter(
            (a) => String(a.id) !== cleanId && String(a.synthetic_id) !== raw
          ),
        };
      });
    },
    [guildId, resetOptimisticStore]
  );

  const setRehearsalModeLocal = useCallback((nextEnabled, startedAt = undefined) => {
    const enabledBool = Boolean(nextEnabled);
    setMetadata((prev) => {
      if (!prev) return prev;
      return {
        ...prev,
        rehearsal_mode: enabledBool,
        rehearsal_started_at:
          startedAt !== undefined
            ? startedAt
            : enabledBool
              ? prev.rehearsal_started_at || new Date().toISOString()
              : prev.rehearsal_started_at,
      };
    });
  }, []);

  useEffect(() => {
    if (recentUpsertsRef.current.guildId !== guildId) {
      resetOptimisticStore(guildId);
    }
    if (enabled && guildId) {
      refreshMetadata();
    } else {
      metaGuard.abort();
      setMetadata(null);
      setError(null);
    }
  }, [enabled, guildId, botOnline, refreshMetadata, metaGuard, resetOptimisticStore]);

  // Auto-refresh metadata when in-browser Sandbox mutations happen (e.g. Drag Bot Role Up, Reset, Go Live)
  useEffect(() => {
    if (!enabled || !isSandboxGuildId(guildId)) return undefined;
    return subscribeSandboxChanges(({ reason }) => {
      if (reason === 'reset') {
        resetOptimisticStore(guildId);
      }
      refreshMetadata();
    });
  }, [enabled, guildId, refreshMetadata, resetOptimisticStore]);

  const derived = useMemo(() => {
    const baseChannels = metadata?.channels || [];
    const baseRoles = metadata?.roles || [];
    const rawStaged = Array.isArray(metadata?.staged_actions) ? metadata.staged_actions : [];
    const stagedActions = rawStaged
      .map((a) => normalizeStagedAction(a))
      .filter((a) => a && a.status === 'staged');

    // Merge staged categories first so staged channels referencing staged parent categories resolve parent_name
    const mergedChannels = [...baseChannels];
    const seenChannelIds = new Set(mergedChannels.map((c) => String(c.id)));
    const mergedRoles = [...baseRoles];
    const seenRoleIds = new Set(mergedRoles.map((r) => String(r.id)));
    const stagedBindings = {};

    const orderedStaged = [
      ...stagedActions.filter((a) => a.action_type === 'create_category'),
      ...stagedActions.filter((a) => a.action_type !== 'create_category'),
    ];

    for (const action of orderedStaged) {
      if (action.setting_key) {
        const key = action.setting_key;
        const existing = stagedBindings[key];
        if (Array.isArray(existing)) {
          if (!existing.includes(action.synthetic_id)) {
            existing.push(action.synthetic_id);
          }
        } else if (existing) {
          if (existing !== action.synthetic_id) {
            stagedBindings[key] = [existing, action.synthetic_id];
          }
        } else if (key.endsWith('_ids')) {
          stagedBindings[key] = [action.synthetic_id];
        } else {
          stagedBindings[key] = action.synthetic_id;
        }
      }
      const preview = synthesizeStagedEntity(action, mergedChannels);
      if (!preview) continue;
      if (preview.kind === 'channel' && !seenChannelIds.has(preview.entity.id)) {
        seenChannelIds.add(preview.entity.id);
        mergedChannels.push(preview.entity);
      } else if (preview.kind === 'role' && !seenRoleIds.has(preview.entity.id)) {
        seenRoleIds.add(preview.entity.id);
        mergedRoles.push(preview.entity);
      }
    }

    const channels = sortChannels(mergedChannels);
    const roles = sortRolesDesc(mergedRoles);
    const channelMap = new Map(channels.map((c) => [String(c.id), c]));
    const roleMap = new Map(roles.map((r) => [String(r.id), r]));

    const textChannels = channels.filter((c) => c.kind === 'text' || c.kind === 'news');
    const standardTextChannels = channels.filter((c) => c.kind === 'text');
    const forumChannels = channels.filter((c) => c.kind === 'forum');
    const voiceChannels = channels.filter((c) => c.kind === 'voice' || c.kind === 'stage');
    const categories = channels.filter((c) => c.kind === 'category');

    const getStagedBindingIds = (settingKey) => {
      if (!settingKey) return [];
      const raw = stagedBindings[settingKey];
      if (Array.isArray(raw)) return raw;
      return raw ? [raw] : [];
    };

    const getChannel = (id) => (id ? channelMap.get(String(id)) || null : null);
    const getRole = (id) => (id ? roleMap.get(String(id)) || null : null);

    const getMappedLabel = (type, id, fallback = '') => {
      if (!id) return fallback;
      const key = String(id);
      if (type === 'role') {
        const role = roleMap.get(key);
        return role ? `@${role.name}` : fallback;
      }
      if (type === 'category') {
        const cat = channelMap.get(key);
        return cat ? cat.name : fallback;
      }
      const ch = channelMap.get(key);
      return ch ? `#${ch.name}` : fallback;
    };

    const channelPermissionStatus = (id, requiredPermissions = ['view', 'send']) => {
      if (!id) return 'unassigned';
      const ch = channelMap.get(String(id));
      if (ch?.is_staged) return 'ok';
      if (!metadata?.bot_connected) return 'offline';
      if (!ch) return 'missing';
      const reqs = Array.isArray(requiredPermissions) ? requiredPermissions : ['view', 'send'];
      if (reqs.includes('view') && ch.bot_can_view === false) return 'missing_view';
      if (reqs.includes('send') && ch.bot_can_send === false) return 'missing_send';
      if (
        reqs.includes('create_private_threads') &&
        ch.bot_can_create_private_threads === false
      ) {
        return 'missing_private_threads';
      }
      if (reqs.includes('manage_threads') && ch.bot_can_manage_threads === false) {
        return 'missing_manage_threads';
      }
      if (reqs.includes('embed_links') && ch.bot_can_embed_links === false) {
        return 'missing_embed_links';
      }
      return 'ok';
    };

    const botNickname = metadata?.bot_nickname || null;
    const botDisplayName = metadata?.bot_display_name || botNickname || DEFAULT_BOT_NAME;
    const botGlobalName = metadata?.bot_global_name || DEFAULT_BOT_NAME;

    const botPermissions = normalizeBotPermissions(metadata?.bot_permissions);
    const botTopPosition =
      typeof metadata?.bot_top_role_position === 'number'
        ? metadata.bot_top_role_position
        : typeof metadata?.bot_top_position === 'number'
          ? metadata.bot_top_position
          : null;
    const botTopRoleId = metadata?.bot_top_role_id ? String(metadata.bot_top_role_id) : null;
    const botCeilingCompressed = Boolean(metadata?.bot_ceiling_compressed);
    const hasCommunity = Boolean(metadata?.has_community);
    const hasNewsFeature = Boolean(metadata?.has_news_feature ?? metadata?.has_community);
    const memberCount = typeof metadata?.member_count === 'number' ? metadata.member_count : null;
    const effectiveGuildId = metadata?.guild_id || guildId || null;

    return {
      botConnected: Boolean(metadata?.bot_connected),
      botNickname,
      botDisplayName,
      botGlobalName,
      botAvatarUrl: metadata?.bot_avatar_url || null,
      botCanChangeNickname: Boolean(metadata?.bot_can_change_nickname),
      botPermissions,
      botTopPosition,
      botTopRoleId,
      botCeilingCompressed,
      hasCommunity,
      hasNewsFeature,
      memberCount,
      guildId: effectiveGuildId,
      guildName: metadata?.guild_name || null,
      isSandbox: isSandboxGuildId(effectiveGuildId),
      rehearsalMode: Boolean(metadata?.rehearsal_mode),
      rehearsalStartedAt: metadata?.rehearsal_started_at || null,
      stagedActions,
      stagedActionCount: stagedActions.length,
      stagedBindings,
      getStagedBindingIds,
      channels,
      textChannels,
      standardTextChannels,
      forumChannels,
      voiceChannels,
      categories,
      roles,
      getChannel,
      getRole,
      getMappedLabel,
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
      upsertChannel,
      upsertRole,
      upsertStagedAction,
      removeStagedAction,
      setRehearsalModeLocal,
    }),
    [
      metadata,
      loading,
      error,
      derived,
      refreshMetadata,
      applyBotNicknameUpdate,
      upsertChannel,
      upsertRole,
      upsertStagedAction,
      removeStagedAction,
      setRehearsalModeLocal,
    ]
  );

  return <GuildMetadataContext.Provider value={value}>{children}</GuildMetadataContext.Provider>;
}
