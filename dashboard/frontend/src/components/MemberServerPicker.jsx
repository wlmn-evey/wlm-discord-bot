import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ExclamationTriangleIcon, GlobeAltIcon, ServerStackIcon } from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';

const SNOWFLAKE_RE = /^\d{15,22}$/;

/**
 * Compact server selector for authenticated member portals (/portal, /privacy, /appeals, /donate, /profile).
 */
export default function MemberServerPicker({
  enabled,
  selectedGuildId,
  onSelectGuild,
  onActiveGuildChange,
  filterGivebutter = false,
  allowExternalSelection = false,
}) {
  const [guilds, setGuilds] = useState([]);
  const [primaryGuildId, setPrimaryGuildId] = useState(null);
  const [loaded, setLoaded] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const loadGuard = useAbortableRequest();

  const onSelectGuildRef = useRef(onSelectGuild);
  const onActiveGuildChangeRef = useRef(onActiveGuildChange);
  const selectedGuildIdRef = useRef(selectedGuildId);
  const allowExternalRef = useRef(allowExternalSelection);

  useEffect(() => {
    onSelectGuildRef.current = onSelectGuild;
    onActiveGuildChangeRef.current = onActiveGuildChange;
    selectedGuildIdRef.current = selectedGuildId;
    allowExternalRef.current = allowExternalSelection;
  });

  const loadGuilds = useCallback(async () => {
    if (!enabled) return;
    const { signal, isCurrent } = loadGuard.begin();
    setLoading(true);
    setError(null);
    try {
      const data = await apiFetch('/api/member/guilds', {
        suppressUnauthorized: true,
        signal,
      });
      if (!isCurrent()) return;
      const list = data?.guilds || [];
      const primary = data?.primary_guild_id || null;
      setGuilds(list);
      setPrimaryGuildId(primary);
      setLoaded(true);
      setError(null);

      const currentGid = selectedGuildIdRef.current;
      const notify = onSelectGuildRef.current;
      if (!notify || list.length === 0) return;

      const fallback = list.find((g) => g.guild_id === primary) || list[0];
      if (!currentGid && fallback) {
        notify(fallback.guild_id, fallback, {
          replace: true,
          isPrimaryFallback: Boolean(primary && fallback.guild_id === primary),
        });
      } else if (
        currentGid &&
        !allowExternalRef.current &&
        !list.some((g) => g.guild_id === currentGid) &&
        fallback
      ) {
        notify(fallback.guild_id, fallback, {
          replace: true,
          isPrimaryFallback: false,
        });
      }
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setLoaded(true);
      if (err?.status !== 401) {
        setError(err?.message || 'Could not load your Discord server list.');
      }
    } finally {
      if (isCurrent()) {
        setLoading(false);
      }
    }
  }, [enabled, loadGuard]);

  useEffect(() => {
    if (!enabled) {
      loadGuard.abort();
      setGuilds([]);
      setPrimaryGuildId(null);
      setLoaded(false);
      setLoading(false);
      setError(null);
      return undefined;
    }
    loadGuilds();
    return () => {
      loadGuard.abort();
    };
  }, [enabled, loadGuilds, loadGuard]);

  const validSelectedId =
    selectedGuildId && SNOWFLAKE_RE.test(String(selectedGuildId).trim())
      ? String(selectedGuildId).trim()
      : null;

  const matchedGuild = useMemo(
    () => (validSelectedId ? guilds.find((g) => g.guild_id === validSelectedId) || null : null),
    [guilds, validSelectedId]
  );

  const isExternalSelection = Boolean(
    allowExternalSelection && validSelectedId && loaded && !matchedGuild
  );

  const active = useMemo(() => {
    if (matchedGuild) return matchedGuild;
    if (isExternalSelection) return null;
    return guilds.find((g) => g.guild_id === primaryGuildId) || guilds[0] || null;
  }, [matchedGuild, isExternalSelection, guilds, primaryGuildId]);

  useEffect(() => {
    if (!enabled) {
      onActiveGuildChangeRef.current?.(null);
      return;
    }
    if (!loaded) return;
    onActiveGuildChangeRef.current?.(active);
  }, [enabled, loaded, active]);

  if (!enabled) return null;

  if (error) {
    return (
      <div
        role="alert"
        className="flex flex-wrap items-center justify-between gap-3 text-xs bg-clay-bg border border-clay-border text-clay-ink rounded-2xl px-4 py-2.5"
      >
        <div className="flex items-center gap-2 min-w-0">
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
          <span className="truncate">{error}</span>
        </div>
        <button
          type="button"
          disabled={loading}
          onClick={loadGuilds}
          className="wlm-pressable shrink-0 rounded-lg bg-clay-fill hover:opacity-90 text-on-accent font-semibold px-3 py-1 disabled:opacity-50"
        >
          {loading ? 'Retrying...' : 'Retry'}
        </button>
      </div>
    );
  }

  if (guilds.length === 0 && !isExternalSelection) return null;

  if (!isExternalSelection && guilds.length === 1 && active) {
    return (
      <div className="flex flex-wrap items-center gap-2 text-xs text-ink-secondary bg-card border border-line rounded-2xl px-4 py-2.5">
        {active.icon_url ? (
          <img src={active.icon_url} alt="" className="h-5 w-5 rounded-full object-cover" />
        ) : (
          <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
        )}
        <span className="font-semibold text-ink">{active.name}</span>
        {active.network_name && (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-accent-soft border border-accent-border text-accent-ink text-[11px] font-medium">
            <GlobeAltIcon className="h-3 w-3" aria-hidden="true" />
            {active.network_name}
          </span>
        )}
      </div>
    );
  }

  if (isExternalSelection && guilds.length === 0) {
    return (
      <div className="flex flex-wrap items-center gap-2 text-xs text-ink-secondary bg-card border border-line rounded-2xl px-4 py-2.5">
        <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
        <span className="font-semibold text-ink">Selected server ({validSelectedId})</span>
      </div>
    );
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 bg-card border border-line rounded-2xl px-4 py-2.5">
      <div className="flex items-center gap-2 text-xs text-ink-secondary min-w-0">
        {active?.icon_url ? (
          <img
            src={active.icon_url}
            alt=""
            className="h-6 w-6 rounded-full object-cover shrink-0 border border-line"
          />
        ) : (
          <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
        )}
        <span className="font-medium text-ink-secondary">Server:</span>
        {active?.network_name && (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-accent-soft border border-accent-border text-accent-ink text-[11px] font-medium truncate">
            <GlobeAltIcon className="h-3 w-3 shrink-0" aria-hidden="true" />
            {active.network_name}
          </span>
        )}
      </div>
      <select
        aria-label="Select Discord server"
        value={isExternalSelection ? validSelectedId : active?.guild_id || ''}
        onChange={(e) => {
          const nextId = e.target.value;
          const nextGuild = guilds.find((g) => g.guild_id === nextId) || null;
          onSelectGuild?.(nextId, nextGuild, { replace: false });
        }}
        className="rounded-lg bg-inset border border-line px-3 py-1.5 text-xs font-medium text-ink focus:border-accent focus-visible:ring-2 focus-visible:ring-accent max-w-xs"
      >
        {isExternalSelection && (
          <option value={validSelectedId}>Selected server ({validSelectedId})</option>
        )}
        {guilds.map((g) => (
          <option key={g.guild_id} value={g.guild_id}>
            {g.name}
            {g.is_primary ? ' (Primary)' : ''}
            {g.network_name ? ` · ${g.network_name}` : ''}
            {filterGivebutter && !g.share_givebutter_supporters ? ' (Donations unavailable)' : ''}
          </option>
        ))}
      </select>
    </div>
  );
}
