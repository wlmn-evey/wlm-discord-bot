import React from 'react';
import { Link } from 'react-router-dom';
import { guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';

export default function SplattedRolePicker({ value, onChange, onFocus, onBeforeNavigate }) {
  const { roles, botConnected, guildId } = useGuildMetadata();
  const rolesPermTarget = guildPath(guildId, '/roles-permissions');
  const safeRoles = roles.filter((r) =>
    typeof r.cosmetic_eligible === 'boolean' ? r.cosmetic_eligible : !r.managed
  );
  const isCustomSaved = Boolean(value && value !== 'auto' && value !== '__disabled__');
  const savedRoleMeta = isCustomSaved ? roles.find((r) => r.id === value) || null : null;
  const savedRoleIneligible = Boolean(
    botConnected && savedRoleMeta && !safeRoles.some((r) => r.id === value)
  );
  const savedRoleDeleted = Boolean(botConnected && isCustomSaved && !savedRoleMeta);
  const savedRoleOffline = Boolean(!botConnected && isCustomSaved);
  const savedRoleEligibleMeta =
    botConnected && savedRoleMeta && !savedRoleIneligible ? savedRoleMeta : null;
  const higherColoredCosmeticRoles = savedRoleEligibleMeta
    ? safeRoles.filter(
        (r) =>
          r.id !== savedRoleEligibleMeta.id &&
          r.color !== 0 &&
          (r.position > savedRoleEligibleMeta.position ||
            (r.position === savedRoleEligibleMeta.position && BigInt(r.id) < BigInt(savedRoleEligibleMeta.id)))
      )
    : [];
  const savedRoleHasNoColor = Boolean(savedRoleEligibleMeta && savedRoleEligibleMeta.color === 0);

  return (
    <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-2.5" onFocus={onFocus}>
      <label htmlFor="cfg-splatted-role" className="block text-sm font-semibold text-white">
        🍅 Tomato Game: Temporary Splatted Role
      </label>
      <p className="text-xs text-gray-400">
        When someone gets hit by a tomato, they wear this temporary role for 30 minutes (or until a
        friend wipes them clean with <code className="text-gray-200">/basil</code>). Auto-created
        &quot;🍅 Splatted&quot; is placed above other cosmetic roles (below the bot &amp; staff) so
        its tomato-red color briefly overrides theirs.
      </p>
      <select
        id="cfg-splatted-role"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="w-full rounded-lg bg-gray-950 border border-gray-700 px-3 py-2 text-sm text-white focus:border-indigo-500 focus-visible:ring-2 focus-visible:ring-accent"
      >
        <option value="auto">Auto-create &quot;🍅 Splatted&quot; role (Recommended)</option>
        <option value="__disabled__">Disabled (show SPLATTED badge on bot cards only)</option>
        {savedRoleOffline && (
          <option value={value}>Saved role (unavailable while bot is offline)</option>
        )}
        {savedRoleDeleted && (
          <option value={value}>
            Saved role (deleted in Discord — will auto-recreate on next splat)
          </option>
        )}
        {savedRoleIneligible && (
          <option value={value}>
            @{savedRoleMeta.name} (not currently assignable)
          </option>
        )}
        {safeRoles.map((role) => (
          <option key={role.id} value={role.id}>
            @{role.name}
          </option>
        ))}
      </select>
      {savedRoleIneligible && (
        <p className="text-xs text-amber-300/90">
          {savedRoleMeta.cosmetic_ineligible_reason ||
            'This saved role is no longer eligible as a cosmetic Splatted role. Pick another cosmetic role or switch to Auto-create.'}
        </p>
      )}
      {savedRoleDeleted && (
        <p className="text-xs text-amber-300/90">
          The previously saved Discord role was deleted. On the next tomato hit the bot will
          automatically re-bind or recreate &quot;🍅 Splatted&quot;, or you can pick a new role now.
        </p>
      )}
      {savedRoleHasNoColor && (
        <p className="text-xs text-amber-300/90">
          @{savedRoleEligibleMeta.name} has no role color set in Discord, so it won&apos;t change
          splatted members&apos; username color.
        </p>
      )}
      {!savedRoleHasNoColor && higherColoredCosmeticRoles.length > 0 && (
        <p className="text-xs text-amber-300/90">
          @{savedRoleEligibleMeta.name} currently sits below {higherColoredCosmeticRoles.length}{' '}
          higher colored cosmetic {higherColoredCosmeticRoles.length === 1 ? 'role' : 'roles'}{' '}
          (e.g. @{higherColoredCosmeticRoles[0].name}). Move it higher in{' '}
          <Link
            to={rolesPermTarget}
            onClick={(e) => {
              if (onBeforeNavigate && !onBeforeNavigate(rolesPermTarget)) {
                e.preventDefault();
              }
            }}
            className="underline text-amber-200 hover:text-white"
          >
            Roles &amp; Permissions
          </Link>{' '}
          (still below the bot &amp; staff) if you want its color to briefly override them.
        </p>
      )}
      {!botConnected && (
        <p className="text-xs text-amber-300/90">
          Bot is currently offline, so Discord roles can&apos;t be loaded or verified right now.
        </p>
      )}
    </div>
  );
}
