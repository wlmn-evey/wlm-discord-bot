import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowRightOnRectangleIcon,
  ArrowUpCircleIcon,
  BeakerIcon,
  RocketLaunchIcon,
} from '@heroicons/react/24/outline';
import { getRehearsalStatus, guildPath, isAbortError } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { formatNumber, pluralize } from '../../utils/format';
import { REHEARSAL_UPDATED_EVENT, emitRehearsalUpdated } from './rehearsalUtils';

/**
 * Calm, flat 1px hairline top banner shown whenever a server is in Rehearsal
 * Mode or the user is exploring the built-in 2,500-Member Sandbox.
 */
export default function RehearsalBanner({
  guildId,
  isSandbox = false,
  isAdmin = false,
  currentSubPath = '/',
  onExitSandbox,
}) {
  const toast = useToast();
  const {
    rehearsalMode,
    stagedActionCount = 0,
    botCeilingCompressed,
    botTopPosition,
    roles = [],
  } = useGuildMetadata();
  const [shadowCount, setShadowCount] = useState(0);
  const statusGuard = useAbortableRequest();

  const shouldShow = Boolean(isSandbox || rehearsalMode);

  const rolesAboveBotCount = useMemo(() => {
    if (!isSandbox || typeof botTopPosition !== 'number' || !Array.isArray(roles)) return 0;
    return roles.filter(
      (r) =>
        !r.managed &&
        !r.is_everyone &&
        r.name !== '@everyone' &&
        String(r.id) !== String(guildId || '') &&
        typeof r.position === 'number' &&
        r.position >= botTopPosition
    ).length;
  }, [isSandbox, botTopPosition, roles, guildId]);

  const showDragBotRole = Boolean(isSandbox && (botCeilingCompressed || rolesAboveBotCount > 0));

  const fetchShadowSummary = useCallback(async () => {
    if (!guildId || !shouldShow || isSandbox || !isAdmin) return;
    const { signal, isCurrent } = statusGuard.begin();
    try {
      const data = await getRehearsalStatus(guildId, { signal });
      if (!isCurrent()) return;
      const total = Number(data?.shadow_summary?.total_events ?? 0);
      setShadowCount(Number.isFinite(total) ? total : 0);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      // Non-blocking: banner still displays staged count and Rehearsal status.
    }
  }, [guildId, shouldShow, isSandbox, isAdmin, statusGuard]);

  useEffect(() => {
    if (!shouldShow || isSandbox || !isAdmin) return undefined;
    fetchShadowSummary();
    const onUpdated = () => fetchShadowSummary();
    window.addEventListener(REHEARSAL_UPDATED_EVENT, onUpdated);
    return () => {
      window.removeEventListener(REHEARSAL_UPDATED_EVENT, onUpdated);
    };
  }, [shouldShow, isSandbox, isAdmin, fetchShadowSummary, stagedActionCount, currentSubPath]);

  if (!shouldShow) return null;

  const handleDragBotRoleUp = async () => {
    const { simulateSandboxDragBotRoleUp } = await import('../../sandbox/sandboxEngine');
    const result = simulateSandboxDragBotRoleUp();
    emitRehearsalUpdated();
    toast.success(
      `Moved @Community Bot to position #${result.bot_top_role_position} in the Sandbox. Role hierarchy checks are now green.`
    );
  };

  const handleResetSandbox = async () => {
    const { resetSandboxState } = await import('../../sandbox/sandboxEngine');
    resetSandboxState();
    emitRehearsalUpdated();
    toast.info('Reset Northwind Makers Sandbox to its 2,500-member starting state.');
  };

  return (
    <div
      role="region"
      aria-label={isSandbox ? 'Interactive sandbox mode banner' : 'Rehearsal mode status banner'}
      className="bg-ochre-bg/65 border-b border-ochre-border px-4 md:px-6 py-2 text-xs text-ink flex flex-wrap items-center justify-between gap-x-4 gap-y-2 shrink-0"
    >
      <div className="flex items-center gap-2 min-w-0">
        <BeakerIcon className="h-4 w-4 text-ochre-ink shrink-0" aria-hidden="true" />
        {isSandbox ? (
          <p className="text-ink leading-snug">
            <strong className="font-semibold text-ochre-ink">
              Interactive 2,500-Member Sandbox (Northwind Makers)
            </strong>{' '}
            <span className="text-ink-secondary">
              · nothing touches Discord
              {stagedActionCount > 0 ? ` · ${formatNumber(stagedActionCount)} staged` : ''}
            </span>
          </p>
        ) : (
          <p className="text-ink leading-snug">
            <strong className="font-semibold text-ochre-ink">Rehearsal Mode active:</strong>{' '}
            <span>automatic onboarding checks and AutoMod are simulated. Dashboard member removals, timeouts, warnings and direct role edits are paused. Slash commands and other staff tools can still act on Discord.</span>
            {isAdmin ? (
              <>
                {' '}
                <span className="font-mono text-[11px] text-ink-secondary tabular-nums">
                  · {formatNumber(stagedActionCount)} staged · {pluralize(shadowCount, 'shadow event')}
                </span>
              </>
            ) : stagedActionCount > 0 ? (
              <>
                {' '}
                <span className="font-mono text-[11px] text-ink-secondary tabular-nums">
                  · {formatNumber(stagedActionCount)} staged
                </span>
              </>
            ) : null}
          </p>
        )}
      </div>

      {(isSandbox || isAdmin) && (
        <div className="flex min-w-0 max-w-full flex-wrap items-center gap-1.5">
          {isSandbox ? (
            <>
              {showDragBotRole && (
                <button
                  type="button"
                  onClick={handleDragBotRoleUp}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent"
                >
                  <ArrowUpCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>Simulate Drag Bot Role Up</span>
                </button>
              )}
              <Link
                to={guildPath(guildId, '/rehearsal')}
                className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
              >
                <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Open Rehearsal Studio</span>
              </Link>
              <button
                type="button"
                onClick={handleResetSandbox}
                className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line"
              >
                <ArrowPathIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Reset Sandbox</span>
              </button>
              <button
                type="button"
                onClick={onExitSandbox}
                className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink-secondary hover:text-ink border border-line"
              >
                <ArrowRightOnRectangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Exit Sandbox</span>
              </button>
            </>
          ) : (
            <>
              <Link
                to={guildPath(guildId, '/rehearsal')}
                className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line"
              >
                <BeakerIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Open Rehearsal Studio</span>
              </Link>
              <Link
                to={guildPath(guildId, '/rehearsal?tab=go-live')}
                className="wlm-pressable inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent"
              >
                <RocketLaunchIcon className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Review &amp; Go Live</span>
              </Link>
            </>
          )}
        </div>
      )}
    </div>
  );
}
