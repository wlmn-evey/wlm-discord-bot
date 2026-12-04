import React, { useEffect, useRef, useState } from 'react';
import { GlobeAltIcon, ServerStackIcon } from '@heroicons/react/24/outline';
import { apiFetch } from '../api';

const SNOWFLAKE_RE = /^\d{15,22}$/;

/**
 * Compact server selector for authenticated member portals (/privacy, /appeals, /donate, /profile).
 * Automatically loads `/api/member/guilds`, highlights the active server (with any Community Network
 * badge), and shows a switcher dropdown whenever the member belongs to 2+ servers with the bot.
 *
 * When `allowExternalSelection` is true (e.g. `/appeals`, which supports kicked/banned members),
 * a `?guild_id=` not present in `/api/member/guilds` is rendered explicitly as a synthetic option
 * instead of silently displaying a different server.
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
      <div className="flex flex-wrap items-center gap-2 text-xs text-gray-300 bg-gray-900/70 border border-gray-700/80 rounded-xl px-3.5 py-2">
        {active.icon_url ? (
          <img src={active.icon_url} alt="" className="h-5 w-5 rounded-full object-cover" />
        ) : (
          <ServerStackIcon className="h-4 w-4 text-indigo-300 shrink-0" />
        )}
        <span className="font-medium text-white">{active.name}</span>
        {active.network_name && (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-indigo-500/15 border border-indigo-500/40 text-indigo-200 text-[11px]">
            <GlobeAltIcon className="h-3 w-3" />
            {active.network_name}
          </span>
        )}
      </div>
    );
  }

  if (isExternalSelection && guilds.length === 0) {
    return (
      <div className="flex flex-wrap items-center gap-2 text-xs text-gray-300 bg-gray-900/70 border border-gray-700/80 rounded-xl px-3.5 py-2">
        <ServerStackIcon className="h-4 w-4 text-indigo-300 shrink-0" />
        <span className="font-medium text-white">Selected server ({validSelectedId})</span>
      </div>
    );
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 bg-gray-900/70 border border-gray-700 rounded-xl px-4 py-2.5">
      <div className="flex items-center gap-2 text-xs text-gray-300 min-w-0">
        {active?.icon_url ? (
          <img
            src={active.icon_url}
            alt=""
            className="h-6 w-6 rounded-full object-cover shrink-0"
          />
        ) : (
          <ServerStackIcon className="h-4 w-4 text-indigo-300 shrink-0" />
        )}
        <span className="font-medium text-gray-300">Server:</span>
        {active?.network_name && (
          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-indigo-500/15 border border-indigo-500/40 text-indigo-200 text-[11px] truncate">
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
        className="rounded-lg bg-gray-800 border border-gray-600 px-3 py-1.5 text-xs font-medium text-white focus:border-indigo-500 focus:outline-none max-w-xs"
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
