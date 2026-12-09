import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { apiFetch, isAbortError, setActiveGuildId } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { SANDBOX_GUILD_ID, isSandboxGuildId } from '../sandbox/constants';
import { getSandboxGuildSummary, subscribeSandboxChanges } from '../sandbox/sandboxEngine';
import { GuildContext } from './GuildContext';

const LAST_GUILD_STORAGE_KEY = 'wlm_last_guild_id';

function readStoredGuildId() {
  try {
    const raw = window.localStorage.getItem(LAST_GUILD_STORAGE_KEY);
    if (!raw || !/^\d{15,22}$/.test(raw) || isSandboxGuildId(raw)) {
      return null;
    }
    return raw;
  } catch {
    return null;
  }
}

function persistStoredGuildId(guildId) {
  try {
    if (guildId && /^\d{15,22}$/.test(String(guildId))) {
      // Never overwrite the user's real last-opened server with the Sandbox ID.
      if (isSandboxGuildId(guildId)) return;
      window.localStorage.setItem(LAST_GUILD_STORAGE_KEY, String(guildId));
    } else {
      window.localStorage.removeItem(LAST_GUILD_STORAGE_KEY);
    }
  } catch {
    // Ignore storage quota/privacy-mode errors
  }
}

export function GuildProvider({ user, enabled, children }) {
  const [connectedGuilds, setConnectedGuilds] = useState(() => user?.managed_guilds || []);
  const [invitableGuilds, setInvitableGuilds] = useState([]);
  const [primaryGuildId, setPrimaryGuildId] = useState(() => user?.primary_guild_id || null);
  const [botClientId, setBotClientId] = useState(() => user?.bot_client_id || null);
  const [allowlistEnabled, setAllowlistEnabled] = useState(() => Boolean(user?.allowlist_enabled));
  const [selectedGuildId, setSelectedGuildIdState] = useState(() => readStoredGuildId());
  const [sandboxGuild, setSandboxGuild] = useState(() => getSandboxGuildSummary());
  const [loading, setLoading] = useState(false);
  const [loadedOnce, setLoadedOnce] = useState(false);
  const [error, setError] = useState(null);
  const guildsGuard = useAbortableRequest();
  const selectedGuildIdRef = useRef(selectedGuildId);
  selectedGuildIdRef.current = selectedGuildId;

  // Keep sandbox guild descriptor synced with in-browser Sandbox state mutations
  useEffect(() => {
    setSandboxGuild(getSandboxGuildSummary());
    return subscribeSandboxChanges(({ summary }) => {
      if (summary) {
        setSandboxGuild(summary);
      } else {
        setSandboxGuild(getSandboxGuildSummary());
      }
    });
  }, []);

  // Sync immediate seed values whenever `user` changes (e.g., fresh login)
  useEffect(() => {
    if (user?.managed_guilds && user.managed_guilds.length > 0) {
      setConnectedGuilds((prev) => (prev.length > 0 ? prev : user.managed_guilds));
    }
    if (user?.primary_guild_id) {
      setPrimaryGuildId(user.primary_guild_id);
    }
    if (user?.bot_client_id) {
      setBotClientId(user.bot_client_id);
    }
    setAllowlistEnabled(Boolean(user?.allowlist_enabled));
  }, [user]);

  const refreshGuilds = useCallback(async () => {
    setSandboxGuild(getSandboxGuildSummary());
    if (!enabled) return null;
    const { signal, isCurrent } = guildsGuard.begin();
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/auth/guilds', { signal });
      if (!isCurrent()) return null;
      const nextConnected = data.connected_guilds || [];
      setConnectedGuilds(nextConnected);
      setInvitableGuilds(data.invitable_guilds || []);
      setPrimaryGuildId(data.primary_guild_id || null);
      setBotClientId(data.bot_client_id || null);
      setAllowlistEnabled(Boolean(data.allowlist_enabled));
      setSelectedGuildIdState((prev) =>
        prev && (isSandboxGuildId(prev) || nextConnected.some((g) => g.guild_id === prev))
          ? prev
          : null
      );
      setLoadedOnce(true);
      setError(null);
      return data;
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return null;
      setLoadedOnce(true);
      setError(err?.message || 'Could not load your Discord servers right now.');
      return null;
    } finally {
      if (isCurrent()) {
        setLoading(false);
      }
    }
  }, [enabled, guildsGuard]);

  useEffect(() => {
    if (enabled) {
      refreshGuilds();
    } else {
      guildsGuard.abort();
      setConnectedGuilds([]);
      setInvitableGuilds([]);
      const keepSandbox = isSandboxGuildId(selectedGuildIdRef.current);
      setSelectedGuildIdState((prev) => (isSandboxGuildId(prev) ? prev : null));
      setActiveGuildId(keepSandbox ? SANDBOX_GUILD_ID : null);
      setLoadedOnce(false);
      setError(null);
    }
  }, [enabled, refreshGuilds, guildsGuard]);

  const selectGuild = useCallback((guildId) => {
    const normalized =
      guildId !== null && guildId !== undefined && /^\d{15,22}$/.test(String(guildId).trim())
        ? String(guildId).trim()
        : null;
    setActiveGuildId(normalized);
    setSelectedGuildIdState(normalized);
    if (normalized && !isSandboxGuildId(normalized)) {
      persistStoredGuildId(normalized);
    }
  }, []);

  const enterSandbox = useCallback(() => {
    setSandboxGuild(getSandboxGuildSummary());
    setActiveGuildId(SANDBOX_GUILD_ID);
    setSelectedGuildIdState(SANDBOX_GUILD_ID);
  }, []);

  const exitSandbox = useCallback(() => {
    setSelectedGuildIdState((prev) => (isSandboxGuildId(prev) ? null : prev));
    if (isSandboxGuildId(selectedGuildIdRef.current)) {
      setActiveGuildId(null);
    }
  }, []);

  const resolveDefaultGuildId = useCallback(() => {
    if (connectedGuilds.length === 0) return null;
    const stored = readStoredGuildId();
    if (stored && connectedGuilds.some((g) => g.guild_id === stored)) {
      return stored;
    }
    if (connectedGuilds.length === 1) {
      return connectedGuilds[0].guild_id;
    }
    if (primaryGuildId && connectedGuilds.some((g) => g.guild_id === primaryGuildId)) {
      return primaryGuildId;
    }
    return connectedGuilds[0].guild_id;
  }, [connectedGuilds, primaryGuildId]);

  const isSandboxActive = isSandboxGuildId(selectedGuildId);

  const activeGuild = useMemo(() => {
    if (isSandboxActive) {
      return sandboxGuild;
    }
    return connectedGuilds.find((g) => g.guild_id === selectedGuildId) || null;
  }, [connectedGuilds, selectedGuildId, isSandboxActive, sandboxGuild]);

  const value = useMemo(
    () => ({
      connectedGuilds,
      invitableGuilds,
      primaryGuildId,
      botClientId,
      allowlistEnabled,
      isBotOwner: Boolean(user?.is_bot_owner),
      selectedGuildId,
      activeGuild,
      isSandboxActive,
      sandboxGuild,
      loading,
      loadedOnce,
      guildsLoaded: loadedOnce,
      error,
      selectGuild,
      enterSandbox,
      exitSandbox,
      resolveDefaultGuildId,
      refreshGuilds,
    }),
    [
      connectedGuilds,
      invitableGuilds,
      primaryGuildId,
      botClientId,
      allowlistEnabled,
      user?.is_bot_owner,
      selectedGuildId,
      activeGuild,
      isSandboxActive,
      sandboxGuild,
      loading,
      loadedOnce,
      error,
      selectGuild,
      enterSandbox,
      exitSandbox,
      resolveDefaultGuildId,
      refreshGuilds,
    ]
  );

  return <GuildContext.Provider value={value}>{children}</GuildContext.Provider>;
}
