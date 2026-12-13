import React from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowTopRightOnSquareIcon,
  BeakerIcon,
  BuildingLibraryIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  ShieldCheckIcon,
  SparklesIcon,
} from '@heroicons/react/24/outline';
import { guildPath } from '../../api';
import { formatNumber, safeHttpsUrl } from '../../utils/format';

/**
 * Stage 0 onboarding preflight card:
 * 1. Existing-server vs brand-new-server mode selection.
 * 2. Live 8-permission Discord readiness strip + Re-check & Re-invite actions.
 * 3. Explicit Bot Role Hierarchy check before admins map any roles.
 */
export default function OnboardingPreflightCard({
  mode,
  onChangeMode,
  preflight,
  botConnected,
  rechecking = false,
  recheckIncomplete = false,
  onRecheck,
  guildId = null,
  rehearsalMode = false,
  stagedActionCount = 0,
  rehearsalBusy = false,
  onToggleRehearsalMode = null,
}) {
  const safeReinviteUrl = safeHttpsUrl(preflight?.reinviteUrl);
  const extraMissing = preflight?.extraMissingPermissions || [];
  const missingCount = preflight?.missingPermissions?.length || 0;
  const unchecked = recheckIncomplete || preflight?.permissionChecks?.some((p) => p.granted === null);
  const hasHierarchyIssue = Boolean(
    botConnected &&
      (preflight?.botCeilingCompressed || (preflight?.rolesAboveBotCount || 0) > 0)
  );
  const humanCount = preflight?.humanMembers || 0;

  return (
    <section
      aria-label="Server mode and Discord readiness preflight"
      className="bg-card divide-y divide-line"
    >
      {/* Mode Selection (2 flat hairline cards) */}
      <div className="px-5 sm:px-6 py-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h2 className="font-display text-sm font-bold text-ink">
              How are you setting up this server?
            </h2>
            <p className="text-xs text-ink-secondary mt-0.5">
              Choose whether to map existing channels and roles safely or let the bot create fresh ones.
            </p>
          </div>
          {humanCount > 0 && (
            <span className="font-mono text-[11px] px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary tabular-nums">
              {formatNumber(humanCount)} {humanCount === 1 ? 'member' : 'members'} detected
            </span>
          )}
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-px bg-line border border-line rounded-xl overflow-hidden">
          <button
            type="button"
            aria-pressed={mode === 'existing_server'}
            onClick={() => onChangeMode('existing_server')}
            className={`text-left p-4 transition-colors flex items-start gap-3 ${
              mode === 'existing_server'
                ? 'bg-accent-soft text-ink'
                : 'bg-card hover:bg-hover/65 text-ink-secondary'
            }`}
          >
            <BuildingLibraryIcon
              className={`h-5 w-5 shrink-0 mt-0.5 ${
                mode === 'existing_server' ? 'text-accent-ink' : 'text-ink-muted'
              }`}
              aria-hidden="true"
            />
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span
                  className={`text-sm font-semibold ${
                    mode === 'existing_server' ? 'text-accent-ink' : 'text-ink'
                  }`}
                >
                  Connect an existing server
                </span>
                {preflight?.recommendedMode === 'existing_server' && (
                  <span className="font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border shrink-0">
                    Recommended
                  </span>
                )}
              </div>
              <p className="text-xs text-ink-secondary leading-relaxed">
                Maps your existing channels and roles first, defaults approval to new joins only so
                current members stay undisturbed, and offers inline bot creation only for missing slots.
              </p>
            </div>
          </button>

          <button
            type="button"
            aria-pressed={mode === 'new_server'}
            onClick={() => onChangeMode('new_server')}
            className={`text-left p-4 transition-colors flex items-start gap-3 ${
              mode === 'new_server'
                ? 'bg-accent-soft text-ink'
                : 'bg-card hover:bg-hover/65 text-ink-secondary'
            }`}
          >
            <SparklesIcon
              className={`h-5 w-5 shrink-0 mt-0.5 ${
                mode === 'new_server' ? 'text-accent-ink' : 'text-ink-muted'
              }`}
              aria-hidden="true"
            />
            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span
                  className={`text-sm font-semibold ${
                    mode === 'new_server' ? 'text-accent-ink' : 'text-ink'
                  }`}
                >
                  Set up a brand-new server
                </span>
                {preflight?.recommendedMode === 'new_server' && (
                  <span className="font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border shrink-0">
                    Recommended
                  </span>
                )}
              </div>
              <p className="text-xs text-ink-secondary leading-relaxed">
                Use &quot;Let the bot set up...&quot; inside any channel or role picker below to
                create clean channels, categories, and roles with safe permissions in one click.
              </p>
            </div>
          </button>
        </div>
      </div>

      {/* Stage 0 Rehearsal Mode Card */}
      {onToggleRehearsalMode && (
        <div
          className={`px-5 sm:px-6 py-4 transition-colors ${
            rehearsalMode ? 'bg-ochre-bg/45' : 'bg-card'
          }`}
        >
          <div className="flex flex-col sm:flex-row sm:items-start justify-between gap-3">
            <label className="flex items-start gap-3 cursor-pointer min-w-0 flex-1">
              <input
                type="checkbox"
                checked={Boolean(rehearsalMode)}
                disabled={rehearsalBusy}
                onChange={(e) => onToggleRehearsalMode(e.target.checked)}
                className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-accent disabled:opacity-50"
              />
              <div className="min-w-0 space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <BeakerIcon
                    className={`h-4 w-4 shrink-0 ${
                      rehearsalMode ? 'text-ochre-ink' : 'text-accent-ink'
                    }`}
                    aria-hidden="true"
                  />
                  <span className="font-display text-sm font-bold text-ink">
                    Start in Rehearsal Mode (recommended for existing servers)
                  </span>
                  <span
                    className={`font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded border ${
                      rehearsalMode
                        ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                        : 'bg-inset text-ink-muted border-line'
                    }`}
                  >
                    {rehearsalBusy ? 'Updating...' : rehearsalMode ? 'Active' : 'Off'}
                  </span>
                  {rehearsalMode && stagedActionCount > 0 && (
                    <span className="font-mono text-[10px] font-semibold px-1.5 py-0.5 rounded bg-card text-ink-secondary border border-line tabular-nums">
                      {formatNumber(stagedActionCount)} staged
                    </span>
                  )}
                </div>
                <p className="text-xs text-ink-secondary leading-relaxed">
                  {rehearsalMode
                    ? 'New channels and roles go into your plan. Onboarding checks and AutoMod are simulated. Manual staff actions can still reach Discord.'
                    : 'Stage missing channels and roles with zero Discord writes, run 2,500-member sweep dry-runs, and inspect quiet shadow logs before going live.'}
                </p>
              </div>
            </label>

            {guildId && (
              <Link
                to={guildPath(guildId, '/rehearsal')}
                className={`wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold shrink-0 self-start ${
                  rehearsalMode
                    ? 'bg-accent hover:bg-accent-hover text-on-accent'
                    : 'bg-canvas hover:bg-hover text-ink border border-line'
                }`}
              >
                <span>Open Rehearsal Studio</span>
                <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
              </Link>
            )}
          </div>
        </div>
      )}

      {/* Live Bot Permission Preflight */}
      <div
        id="setup-discord-check"
        tabIndex={-1}
        className="scroll-mt-24 px-5 sm:px-6 py-4 bg-inset/20 space-y-3"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <ShieldCheckIcon
              className={`h-4 w-4 shrink-0 ${
                !botConnected
                  ? 'text-clay-ink'
                  : missingCount > 0 || unchecked
                    ? 'text-ochre-ink'
                    : 'text-sage-ink'
              }`}
              aria-hidden="true"
            />
            <h3 className="font-display text-sm font-bold text-ink">
              Discord Bot Permission Check
            </h3>
            <span
              className={`font-mono text-[11px] font-semibold px-2 py-0.5 rounded border ${
                !botConnected
                  ? 'bg-clay-bg text-clay-ink border-clay-border'
                  : missingCount > 0 || unchecked
                    ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                    : 'bg-sage-bg text-sage-ink border-sage-border'
              }`}
            >
              {!botConnected
                ? 'Bot offline'
                : missingCount > 0
                  ? `${missingCount} missing`
                  : unchecked ? 'Check incomplete' : 'All permissions ready'}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {missingCount > 0 && safeReinviteUrl && (
              <a
                href={safeReinviteUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
              >
                Update Bot Permissions
                <ArrowTopRightOnSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
              </a>
            )}
            <button
              type="button"
              disabled={rechecking}
              onClick={onRecheck}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-50"
            >
              <ArrowPathIcon
                className={`h-3.5 w-3.5 ${rechecking ? 'animate-spin' : ''}`}
                aria-hidden="true"
              />
              {rechecking ? 'Checking Discord...' : 'Re-check Discord'}
            </button>
          </div>
        </div>

        <div className="flex flex-wrap gap-1.5">
          {recheckIncomplete && (
            <p role="alert" className="w-full text-sm text-ochre-ink">
              The Discord check was incomplete. Some permissions or suggestions may be out of date.
              Re-check Discord before applying changes.
            </p>
          )}
          {(preflight?.permissionChecks || []).map((perm) => {
            const isMissing = perm.granted === false;
            const isGranted = perm.granted === true;
            return (
              <span
                key={perm.key}
                title={perm.requiredFor}
                className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-xs font-medium border ${
                  isMissing
                    ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                    : isGranted
                      ? 'bg-sage-bg text-sage-ink border-sage-border'
                      : 'bg-card text-ink-muted border-line'
                }`}
              >
                {isMissing ? (
                  <ExclamationTriangleIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                ) : isGranted ? (
                  <CheckCircleIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                ) : null}
                {perm.label}
                {isMissing ? ' (missing)' : !isGranted ? ' (unchecked)' : null}
              </span>
            );
          })}
        </div>

        {extraMissing.length > 0 && (
          <div className="pt-1 space-y-1.5">
            <p className="text-[11px] font-medium text-ochre-ink">
              Additional recommended permissions missing:
            </p>
            <div className="flex flex-wrap gap-1.5">
              {extraMissing.map((perm) => (
                <span
                  key={perm.key}
                  title={perm.requiredFor}
                  className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-xs font-medium border bg-ochre-bg text-ochre-ink border-ochre-border"
                >
                  <ExclamationTriangleIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {perm.label}
                </span>
              ))}
            </div>
          </div>
        )}

        {/* Bot Role Hierarchy Warning */}
        {hasHierarchyIssue && (
          <div
            role="alert"
            className="rounded-xl bg-ochre-bg border border-ochre-border p-4 space-y-2.5 text-xs text-ochre-ink"
          >
            <div className="flex items-start gap-2.5">
              <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
              <div className="space-y-1.5 min-w-0">
                <p className="font-display text-sm font-bold text-ochre-ink">
                  {preflight.botCeilingCompressed
                    ? 'Bot role is too low in Discord to assign or reorder roles'
                    : `${formatNumber(preflight.rolesAboveBotCount)} server ${
                        preflight.rolesAboveBotCount === 1 ? 'role sits' : 'roles sit'
                      } above the bot role`}
                </p>
                <p className="text-ink-secondary leading-relaxed">
                  Discord only allows bots to assign or remove roles positioned below{' '}
                  <strong className="text-ink">@{preflight.botTopRoleName}</strong>
                  {typeof preflight.botTopPosition === 'number'
                    ? ` (currently position #${preflight.botTopPosition})`
                    : ''}
                  .
                  {preflight.rolesAboveBotSample?.length > 0 && (
                    <>
                      {' '}
                      Roles currently above the bot include:{' '}
                      <span className="font-mono text-ink">
                        {preflight.rolesAboveBotSample.map((n) => `@${n}`).join(', ')}
                      </span>
                      .
                    </>
                  )}
                </p>
                <ol className="list-decimal list-inside space-y-0.5 text-ink-secondary bg-card rounded-lg border border-ochre-border px-3 py-2">
                  <li>
                    Open Discord <strong className="text-ink">Server Settings &gt; Roles</strong>{' '}
                    and drag <strong className="text-ink">@{preflight.botTopRoleName}</strong> above
                    every role you want the bot to assign (such as Member, Newcomer, and self-roles).
                  </li>
                  <li>
                    Click <strong className="text-ink">Save Changes</strong> in Discord, then click{' '}
                    <strong className="text-ink">Re-check Discord</strong> above.
                  </li>
                </ol>
              </div>
            </div>
          </div>
        )}
      </div>
    </section>
  );
}
