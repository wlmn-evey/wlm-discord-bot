import React from 'react';
import { useGuildMetadata } from '../../context/GuildMetadataContext';

export default function SplattedRolePicker({ value, onChange, onFocus }) {
  const { roles, botConnected } = useGuildMetadata();
  const safeRoles = roles.filter((r) => !r.managed);
  const missingSavedRole =
    value &&
    value !== 'auto' &&
    value !== '__disabled__' &&
    !safeRoles.some((r) => r.id === value);

  return (
    <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-2.5" onFocus={onFocus}>
      <label htmlFor="cfg-splatted-role" className="block text-sm font-semibold text-white">
        🍅 Tomato Game: Temporary Splatted Role
      </label>
      <p className="text-xs text-gray-400">
        When someone gets hit by a tomato, they wear this temporary role for 30 minutes (or until a
        friend wipes them clean with <code className="text-gray-200">/basil</code>). Cosmetic roles
        with no staff permissions only.
      </p>
      <select
        id="cfg-splatted-role"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="w-full rounded-lg bg-gray-950 border border-gray-700 px-3 py-2 text-sm text-white focus:border-indigo-500 focus:outline-none"
      >
        <option value="auto">Auto-create &quot;🍅 Splatted&quot; role (Recommended)</option>
        <option value="__disabled__">Disabled (show SPLATTED badge on bot cards only)</option>
        {missingSavedRole && (
          <option value={value}>Saved role (unavailable while bot is offline)</option>
        )}
        {safeRoles.map((role) => (
          <option key={role.id} value={role.id}>
            @{role.name}
          </option>
        ))}
      </select>
      {!botConnected && (
        <p className="text-xs text-amber-300/90">
          Bot is currently offline, so Discord roles can&apos;t be loaded or verified right now.
        </p>
      )}
    </div>
  );
}
