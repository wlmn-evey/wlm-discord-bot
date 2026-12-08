import React, { useMemo } from 'react';
import { Link } from 'react-router-dom';
import { guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { RolePicker } from '../pickers';

const SPLATTED_EXTRA_OPTIONS = [
  {
    value: 'auto',
    label: 'Auto-create temporary Splatted role on first hit',
    group: 'Automatic Modes',
  },
  {
    value: '__disabled__',
    label: 'Disabled (show badge on bot cards only)',
    group: 'Automatic Modes',
  },
];

export default function SplattedRolePicker({
  value,
  onChange,
  onFocus,
  onBeforeNavigate,
  suggestedId = null,
  suggestedReason = '',
}) {
  const { roles, botConnected, guildId } = useGuildMetadata();
  const rolesPermTarget = guildPath(guildId, '/roles-permissions');

  const isCustomSaved = Boolean(value && value !== 'auto' && value !== '__disabled__');
  const savedRoleMeta = useMemo(
    () => (isCustomSaved ? roles.find((r) => String(r.id) === String(value)) || null : null),
    [isCustomSaved, roles, value]
  );
  const savedRoleDeleted = Boolean(botConnected && isCustomSaved && !savedRoleMeta);

  return (
    <div className="rounded-xl bg-inset/35 border border-line p-4 space-y-2.5" onFocus={onFocus}>
      <RolePicker
        id="cfg-splatted-role"
        label="Tomato Game: Temporary Splatted Role"
        value={value || 'auto'}
        onChange={(nextVal) => onChange(nextVal || '__disabled__')}
        filterMode="cosmetic"
        mustBeManageable
        showColorShadowWarning
        allowClear={false}
        allowCreate
        preset="tomato_splatted"
        extraOptions={SPLATTED_EXTRA_OPTIONS}
        suggestedId={suggestedId}
        suggestedReason={suggestedReason}
        onFocusField={onFocus}
        helperText="When someone gets hit by a tomato, they wear this temporary role for 30 minutes (or until wiped clean with /basil). Pick an existing cosmetic role, let the bot create one now, or disable role assignment."
      />

      {savedRoleDeleted && (
        <p className="text-xs text-ochre-ink leading-relaxed">
          The previously saved Discord role was deleted. Pick another cosmetic role above, let the
          bot create a new one, or switch to Disabled.
        </p>
      )}

      {isCustomSaved && savedRoleMeta && (
        <p className="text-xs text-ink-muted leading-relaxed">
          Need to adjust its color priority relative to other cosmetic roles? Open{' '}
          <Link
            to={rolesPermTarget}
            onClick={(e) => {
              if (onBeforeNavigate && !onBeforeNavigate(rolesPermTarget)) {
                e.preventDefault();
              }
            }}
            className="underline font-semibold text-accent-ink hover:text-ink"
          >
            Roles &amp; Permissions
          </Link>
          .
        </p>
      )}
    </div>
  );
}
