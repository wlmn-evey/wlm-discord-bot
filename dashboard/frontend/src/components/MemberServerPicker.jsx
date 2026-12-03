import React, { useEffect, useState } from 'react';
import { GlobeAltIcon, ServerStackIcon } from '@heroicons/react/24/outline';
import { apiFetch } from '../api';

/**
 * Compact server selector for authenticated member portals (/privacy, /appeals, /donate, /profile).
 * Automatically loads `/api/member/guilds`, highlights the active server (with any Community Network
 * badge), and shows a switcher dropdown whenever the member belongs to 2+ servers with the bot.
 */
export default function MemberServerPicker({
  enabled,
  selectedGuildId,
  onSelectGuild,
  filterGivebutter = false,
}) {
  const [guilds, setGuilds] = useState([]);
  const [primaryGuildId, setPrimaryGuildId] = useState(null);

  useEffect(() => {
    if (!enabled) {
      setGuilds([]);
      return undefined;
    }
    let cancelled = false;
    apiFetch('/api/member/guilds', { suppressUnauthorized: true })
      .then((data) => {
        if (cancelled) return;
        const list = data?.guilds || [];
        setGuilds(list);
        setPrimaryGuildId(data?.primary_guild_id || null);
        // If no guild is selected yet, notify parent with primary or first server.
        if (!selectedGuildId && list.length > 0 && onSelectGuild) {
          const fallback =
            list.find((g) => g.guild_id === data?.primary_guild_id) || list[0];
          if (fallback) {
            onSelectGuild(fallback.guild_id, fallback, { replace: true });
          }
        }
      })
      .catch(() => {
        // Non-fatal: single-server fallback still works seamlessly
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled]);

  if (!enabled || guilds.length === 0) return null;

  const active =
    guilds.find((g) => g.guild_id === selectedGuildId) ||
    guilds.find((g) => g.guild_id === primaryGuildId) ||
    guilds[0];

  if (guilds.length === 1 && active) {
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

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 bg-gray-900/70 border border-gray-700 rounded-xl px-4 py-2.5">
      <div className="flex items-center gap-2 text-xs text-gray-300 min-w-0">
        {active?.icon_url ? (
          <img src={active.icon_url} alt="" className="h-6 w-6 rounded-full object-cover shrink-0" />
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
        value={active?.guild_id || ''}
        onChange={(e) => {
          const nextId = e.target.value;
          const nextGuild = guilds.find((g) => g.guild_id === nextId) || null;
          onSelectGuild?.(nextId, nextGuild, { replace: false });
        }}
        className="rounded-lg bg-gray-800 border border-gray-600 px-3 py-1.5 text-xs font-medium text-white focus:border-indigo-500 focus:outline-none max-w-xs"
      >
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
