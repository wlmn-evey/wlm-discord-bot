import React from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowRightIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  Squares2X2Icon,
} from '@heroicons/react/24/outline';

/**
 * Stage 3 Optional Feature Modules Hub:
 * Surfaces every optional module configured outside core Setup & Settings so
 * admins can see readiness at a glance and jump directly to each module's tab.
 */
export default function ModulesHubPanel({ modules = [], onBeforeNavigate, onFocusStep }) {
  const configuredCount = modules.filter((m) => m.status === 'configured').length;
  const needsSetupCount = modules.filter((m) => m.status === 'needs_setup').length;

  return (
    <div className="space-y-4" onFocus={onFocusStep}>
      <div className="rounded-xl bg-inset/35 border border-line p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-start gap-2.5 min-w-0">
          <Squares2X2Icon className="h-5 w-5 text-accent-ink shrink-0 mt-0.5" aria-hidden="true" />
          <div className="min-w-0">
            <p className="text-sm font-semibold text-ink">Optional Community Modules</p>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Every module below is optional and has its own searchable channel and role pickers
              with inline bot setup. Enable only the modules your community uses.
            </p>
          </div>
        </div>
        <div className="flex items-center gap-2 shrink-0 font-mono text-[11px]">
          <span className="px-2 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border">
            {configuredCount} configured
          </span>
          {needsSetupCount > 0 && (
            <span className="px-2 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border">
              {needsSetupCount} need setup
            </span>
          )}
        </div>
      </div>

      <div className="rounded-xl border border-line overflow-hidden grid grid-cols-1 md:grid-cols-2 gap-px bg-line">
        {modules.map((mod) => {
          const isReady = mod.status === 'configured';
          const needsSetup = mod.status === 'needs_setup';
          return (
            <div
              key={mod.id}
              className="bg-card p-4 flex flex-col justify-between gap-3 hover:bg-hover/35 transition-colors"
            >
              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <h4 className="font-display text-sm font-bold text-ink">{mod.name}</h4>
                  <span
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded font-mono text-[10px] font-semibold border shrink-0 ${
                      isReady
                        ? 'bg-sage-bg text-sage-ink border-sage-border'
                        : needsSetup
                          ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                          : 'bg-inset text-ink-muted border-line'
                    }`}
                  >
                    {isReady ? (
                      <CheckCircleIcon className="h-3 w-3" aria-hidden="true" />
                    ) : needsSetup ? (
                      <ExclamationTriangleIcon className="h-3 w-3" aria-hidden="true" />
                    ) : null}
                    {isReady ? 'Configured' : needsSetup ? 'Needs setup' : 'Off'}
                  </span>
                </div>
                <p className="text-xs text-ink-secondary leading-relaxed">{mod.description}</p>
                {mod.missingSummary && (
                  <p
                    className={`text-[11px] leading-snug ${
                      needsSetup ? 'text-ochre-ink font-medium' : 'text-ink-muted'
                    }`}
                  >
                    {mod.missingSummary}
                  </p>
                )}
              </div>

              <div className="pt-2 border-t border-line flex justify-end">
                <Link
                  to={mod.href}
                  onClick={(e) => {
                    if (onBeforeNavigate && !onBeforeNavigate(mod.href)) {
                      e.preventDefault();
                    }
                  }}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-accent-ink border border-line"
                >
                  {isReady ? 'Manage Module' : 'Configure Module'}
                  <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
                </Link>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
