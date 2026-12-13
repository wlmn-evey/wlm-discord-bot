import React, { useMemo } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  SparklesIcon,
} from '@heroicons/react/24/outline';
import {
  CORE_SETUP_SUGGESTION_META,
  buildAutoFillPatch,
  extractSuggestion,
} from './discoveryUtils';

/**
 * Stage 1 Smart Auto-Discovery Bar:
 * Surfaces existing channels and roles automatically matched in the guild,
 * provides a safe one-click "Apply Suggested Matches" (filling only empty
 * fields), and explains how to create missing slots inline inside any picker.
 */
export default function SmartDiscoveryBar({
  guildName,
  form,
  discovery,
  guildMeta,
  onApplyMatches,
}) {
  const summary = useMemo(() => {
    if (!form || !discovery?.suggestions) {
      return { matchedItems: [], applicable: { patch: {}, appliedFields: [], skippedWarnings: [] } };
    }
    const matchedItems = [];
    for (const meta of CORE_SETUP_SUGGESTION_META) {
      const sug = extractSuggestion(discovery.suggestions, meta.key);
      if (!sug || sug.confidence === 'low') continue;
      const isAlreadySet =
        meta.kind === 'role_multi'
          ? Array.isArray(form[meta.key]) && form[meta.key].length > 0
          : meta.key === 'tomato_splatted_role_id'
            ? Boolean(form[meta.key] && form[meta.key] !== 'auto')
            : Boolean(form[meta.key]);
      matchedItems.push({
        ...meta,
        suggestion: sug,
        isAlreadySet,
        targetLabel:
          meta.kind === 'channel'
            ? `#${sug.name || sug.id}`
            : meta.kind === 'role_multi'
              ? sug.candidates.slice(0, 2).map((c) => `@${c.name || c.id}`).join(', ')
              : `@${sug.name || sug.id}`,
      });
    }
    const applicable = buildAutoFillPatch(form, discovery, guildMeta);
    return { matchedItems, applicable };
  }, [form, discovery, guildMeta]);

  const totalMatches = summary.matchedItems.length;
  const pendingApplyCount = summary.applicable.appliedFields.length;

  if (totalMatches === 0) {
    return (
      <div className="px-5 sm:px-6 py-3.5 bg-inset/25 flex flex-wrap items-center justify-between gap-2 text-xs text-ink-secondary">
        <span>
          Map any existing Discord channels and roles below, or open any picker and choose{' '}
          <strong className="text-ink">Let the bot set up...</strong> to create missing ones inline.
        </span>
      </div>
    );
  }

  return (
    <section
      aria-label="Detected existing channels and roles"
      className="px-5 sm:px-6 py-4 bg-accent-soft/40 space-y-3"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-2.5 min-w-0">
          <SparklesIcon className="h-5 w-5 text-accent-ink shrink-0 mt-0.5" aria-hidden="true" />
          <div className="min-w-0">
            <h3 className="font-display text-sm font-bold text-ink">
              Detected {totalMatches} existing{' '}
              {totalMatches === 1 ? 'channel or role' : 'channels and roles'} in{' '}
              {guildName || 'your server'}
            </h3>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Review the matches below or apply them to empty fields in one click. Existing choices
              are never overwritten, and any missing slot can be created inline inside its picker.
            </p>
          </div>
        </div>

        {pendingApplyCount > 0 ? (
          <button
            type="button"
            onClick={() => onApplyMatches(summary.applicable)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent shrink-0"
          >
            <SparklesIcon className="h-4 w-4" aria-hidden="true" />
            Apply {pendingApplyCount} Suggested {pendingApplyCount === 1 ? 'Match' : 'Matches'}
          </button>
        ) : summary.applicable.skippedWarnings.length > 0 ? (
          <span className="text-sm font-semibold text-ochre-ink">Some matches need review</span>
        ) : (
          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-xs font-semibold bg-sage-bg text-sage-ink border border-sage-border shrink-0">
            <CheckCircleIcon className="h-4 w-4" aria-hidden="true" />
            Matched slots filled
          </span>
        )}
      </div>

      {summary.applicable.skippedWarnings.length > 0 && (
        <ul className="list-disc pl-5 text-xs text-ochre-ink">
          {summary.applicable.skippedWarnings.map((warning) => <li key={warning}>{warning}</li>)}
        </ul>
      )}
      <div className="flex flex-wrap gap-1.5">
        {summary.matchedItems.map((item) => {
          const warnAboveBot = Boolean(item.mustBeManageable && !item.suggestion.manageable);
          return (
            <span
              key={item.key}
              title={item.suggestion.reason || `${item.label}: ${item.targetLabel}`}
              className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-xs border ${
                warnAboveBot
                  ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                  : item.isAlreadySet
                    ? 'bg-sage-bg text-sage-ink border-sage-border'
                    : 'bg-card text-ink border-line'
              }`}
            >
              <span className="text-ink-muted">{item.label}:</span>
              <span className="font-semibold">{item.targetLabel}</span>
              {warnAboveBot && (
                <ExclamationTriangleIcon
                  className="h-3.5 w-3.5 text-ochre-ink shrink-0"
                  aria-label="Role sits above bot role"
                />
              )}
              {!warnAboveBot && item.isAlreadySet && (
                <CheckCircleIcon className="h-3.5 w-3.5 text-sage-ink shrink-0" aria-hidden="true" />
              )}
            </span>
          );
        })}
      </div>
    </section>
  );
}
