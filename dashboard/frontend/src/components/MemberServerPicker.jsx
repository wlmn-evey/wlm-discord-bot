import React, { useEffect, useRef, useState } from 'react';
import { GlobeAltIcon, ServerStackIcon } from '@heroicons/react/24/outline';
import { apiFetch } from '../api';

const SNOWFLAKE_RE = /^\d{15,22}$/;

/**
 * Compact server selector for authenticated member portals (/privacy, /appeals, /donate, /profile).
 */
export default function MemberServerPicker({
  enabled,
  selectedGuildId,
  onSelectGuild,
  filterGivebutter = false,
  allowExternalSelection = false,
}) {
  const [guilds, setGuilds] = useState([]);
  const [primaryGuildId, setPrimaryGuildId] = useState(null);
  const [loaded, setLoaded] = useState(false);

  const onSelectGuildRef = useRef(onSelectGuild);
  const selectedGuildIdRef = useRef(selectedGuildId);
  const allowExternalRef = useRef(allowExternalSelection);

  useEffect(() => {
    onSelectGuildRef.current = onSelectGuild;
    selectedGuildIdRef.current = selectedGuildId;
    allowExternalRef.current = allowExternalSelection;
  });

  useEffect(() => {
    if (!enabled) {
      setGuilds([]);
      setPrimaryGuildId(null);
      setLoaded(false);
      return undefined;
    }
    let cancelled = false;
    apiFetch('/api/member/guilds', { suppressUnauthorized: true })
      .then((data) => {
        if (cancelled) return;
        const list = data?.guilds || [];
        const primary = data?.primary_guild_id || null;
        setGuilds(list);
        setPrimaryGuildId(primary);
        setLoaded(true);

        const currentGid = selectedGuildIdRef.current;
        const notify = onSelectGuildRef.current;
        if (!notify || list.length === 0) return;

        const fallback = list.find((g) => g.guild_id === primary) || list[0];
        if (!currentGid && fallback) {
          notify(fallback.guild_id, fallback, { replace: true });
        } else if (
          currentGid &&
          !allowExternalRef.current &&
          !list.some((g) => g.guild_id === currentGid) &&
          fallback
        ) {
          notify(fallback.guild_id, fallback, { replace: true });
        }
      })
      .catch(() => {
        if (!cancelled) setLoaded(true);
      });
    return () => {
      cancelled = true;
    };
  }, [enabled]);

  if (!enabled) return null;

  const validSelectedId =
    selectedGuildId && SNOWFLAKE_RE.test(String(selectedGuildId).trim())
      ? String(selectedGuildId).trim()
      : null;
  const matchedGuild = validSelectedId
    ? guilds.find((g) => g.guild_id === validSelectedId) || null
    : null;
  const isExternalSelection = Boolean(
    allowExternalSelection && validSelectedId && loaded && !matchedGuild
  );

  if (guilds.length === 0 && !isExternalSelection) return null;

  const active =
    matchedGuild ||
    (isExternalSelection
      ? null
      : guilds.find((g) => g.guild_id === primaryGuildId) || guilds[0]);

  if (!isExternalSelection && guilds.length === 1 && active) {
    return (
      <div className="flex flex-wrap items-center gap-2 text-xs text-ink-secondary bg-card border border-line rounded-xl px-3.5 py-2.5">
        {active.icon_url ? (
          <img src={active.icon_url} alt="" className="h-5 w-5 rounded-full object-cover" />
        ) : (
          <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" />
        )}
        <span className="font-semibold text-ink">{active.name}</span>
        {active.network_name && (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-accent-soft border border-accent-border text-accent-ink text-[11px] font-medium">
            <GlobeAltIcon className="h-3 w-3" />
            {active.network_name}
          </span>
        )}
      </div>
    );
  }

  if (isExternalSelection && guilds.length === 0) {
    return (
      <div className="flex flex-wrap items-center gap-2 text-xs text-ink-secondary bg-card border border-line rounded-xl px-3.5 py-2.5">
        <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" />
        <span className="font-semibold text-ink">Selected server ({validSelectedId})</span>
      </div>
    );
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 bg-card border border-line rounded-xl px-4 py-2.5">
      <div className="flex items-center gap-2 text-xs text-ink-secondary min-w-0">
        {active?.icon_url ? (
          <img
            src={active.icon_url}
            alt=""
            className="h-6 w-6 rounded-full object-cover shrink-0 border border-line"
          />
        ) : (
          <ServerStackIcon className="h-4 w-4 text-accent-ink shrink-0" />
        )}
        <span className="font-medium text-ink-secondary">Server:</span>
        {active?.network_name && (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-accent-soft border border-accent-border text-accent-ink text-[11px] font-medium truncate">
            <GlobeAltIcon className="h-3 w-3 shrink-0" />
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
        className="rounded-xl bg-inset border border-line px-3 py-1.5 text-xs font-medium text-ink focus:border-accent focus:outline-none max-w-xs"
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
