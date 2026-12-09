import React, { useState } from 'react';
import {
  BeakerIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  InformationCircleIcon,
  ShieldCheckIcon,
  SparklesIcon,
} from '@heroicons/react/24/outline';
import { formatNumber } from '../../utils/format';

/**
 * Calm, plain-English step explainer card rendered inside Setup & Settings.
 * Tells staff whether a step is optional or recommended, what happens step by step
 * in Discord, tailored advice for existing vs brand-new servers, and what the step
 * will never touch.
 */
export default function StepExplainerCard({
  step,
  onboardingMode = 'existing_server',
  humanMembers = 0,
  rehearsalMode = false,
  defaultExpanded = true,
}) {
  const [expanded, setExpanded] = useState(Boolean(defaultExpanded));

  if (!step) return null;

  const isExistingServer = onboardingMode === 'existing_server' || humanMembers >= 25;
  const serverTip = isExistingServer ? step.existingServerTip : step.newServerTip;
  const serverTipHeading = isExistingServer
    ? humanMembers > 0
      ? `For your existing server (${formatNumber(humanMembers)} ${
          humanMembers === 1 ? 'member' : 'members'
        })`
      : 'For an existing server'
    : 'For a brand-new server';

  const requirementToneClass =
    step.requirementTone === 'recommended'
      ? 'bg-accent-soft text-accent-ink border-accent-border'
      : step.requirementTone === 'final'
        ? 'bg-sage-bg text-sage-ink border-sage-border'
        : 'bg-card text-ink-secondary border-line';

  return (
    <div
      aria-label={`How Step ${step.number} works`}
      className="rounded-xl border border-line bg-inset/30 overflow-hidden"
    >
      <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2 bg-inset/45">
        <div className="flex flex-wrap items-center gap-2 min-w-0">
          <InformationCircleIcon
            className="h-4 w-4 text-accent-ink shrink-0"
            aria-hidden="true"
          />
          <span className="text-xs font-semibold text-ink">How this step works</span>
          {step.requirementLabel && (
            <span
              className={`font-mono text-[10px] font-semibold px-2 py-0.5 rounded border ${requirementToneClass}`}
            >
              {step.requirementLabel}
            </span>
          )}
        </div>

        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded((v) => !v)}
          className="inline-flex items-center gap-1 text-xs font-semibold text-ink-secondary hover:text-ink px-2 py-1 rounded-md hover:bg-hover/70 transition-colors"
        >
          <span>{expanded ? 'Hide details' : 'Show details'}</span>
          {expanded ? (
            <ChevronUpIcon className="h-3.5 w-3.5" aria-hidden="true" />
          ) : (
            <ChevronDownIcon className="h-3.5 w-3.5" aria-hidden="true" />
          )}
        </button>
      </div>

      {expanded && (
        <div className="px-4 py-3.5 space-y-3 border-t border-line bg-card/65">
          {step.whatItDoes && (
            <p className="text-xs text-ink-secondary leading-relaxed">{step.whatItDoes}</p>
          )}

          {Array.isArray(step.howItWorks) && step.howItWorks.length > 0 && (
            <ol className="space-y-1.5">
              {step.howItWorks.map((line, index) => (
                <li
                  key={line}
                  className="flex items-start gap-2.5 text-xs text-ink leading-relaxed"
                >
                  <span className="font-mono text-[10px] font-bold px-1.5 py-0.5 rounded bg-inset border border-line text-ink-secondary tabular-nums shrink-0 mt-0.5">
                    {index + 1}
                  </span>
                  <span>{line}</span>
                </li>
              ))}
            </ol>
          )}

          <div className="grid grid-cols-1 md:grid-cols-2 gap-px bg-line border border-line rounded-lg overflow-hidden">
            {serverTip && (
              <div className="bg-card p-3 space-y-1">
                <p className="text-[11px] font-semibold text-accent-ink flex items-center gap-1.5">
                  <SparklesIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>{serverTipHeading}</span>
                </p>
                <p className="text-xs text-ink-secondary leading-relaxed">{serverTip}</p>
              </div>
            )}

            <div className="bg-card p-3 space-y-1">
              <p className="text-[11px] font-semibold text-sage-ink flex items-center gap-1.5">
                {rehearsalMode ? (
                  <BeakerIcon className="h-3.5 w-3.5 text-ochre-ink shrink-0" aria-hidden="true" />
                ) : (
                  <ShieldCheckIcon className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                )}
                <span className={rehearsalMode ? 'text-ochre-ink' : 'text-sage-ink'}>
                  {rehearsalMode ? 'Safe in Rehearsal Mode' : 'What this never touches'}
                </span>
              </p>
              <p className="text-xs text-ink-secondary leading-relaxed">
                {step.whatItDoesNotTouch || step.safetyNote}
                {rehearsalMode
                  ? ' Rehearsal Mode is active, so saving or staging here makes zero Discord changes until you confirm Go Live.'
                  : ''}
              </p>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
