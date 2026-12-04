import React from 'react';
import { ExclamationTriangleIcon } from '@heroicons/react/24/outline';
import BrandLogo from './BrandLogo';
import ComfortControls from './ComfortControls';

function ConfigError({ missingKeys, onRetry }) {
  return (
    <div className="min-h-screen wlm-atelier-bg text-ink flex flex-col items-center justify-center p-4 relative">
      <div className="fixed top-4 right-4 z-30">
        <ComfortControls />
      </div>
      <div className="wlm-surface wlm-dialog-enter p-7 sm:p-8 max-w-2xl w-full space-y-5">
        <BrandLogo className="h-12 w-auto" />
        <div className="flex items-start gap-3.5">
          <div className="p-2.5 rounded-xl bg-clay-bg border border-clay-border text-clay-ink shrink-0">
            <ExclamationTriangleIcon className="h-6 w-6" aria-hidden="true" />
          </div>
          <div>
            <h1 className="font-display text-xl font-bold text-ink">Bot Startup Configuration Missing</h1>
            <p className="text-sm text-ink-muted mt-1 leading-relaxed">
              Add the core bot credentials to your server environment before connecting to Discord.
              Per-server channels and roles are configured inside the dashboard once the bot is online.
            </p>
          </div>
        </div>
        <p className="text-sm text-ink-secondary leading-relaxed">
          Add the missing keys to your <code className="px-1.5 py-0.5 rounded bg-inset text-ochre-ink">.env</code> file (see{' '}
          <code className="px-1.5 py-0.5 rounded bg-inset text-ochre-ink">.env.example</code>), then restart the bot:
        </p>
        <ul className="list-disc list-inside wlm-inset p-4 space-y-1.5">
          {missingKeys.map((key) => (
            <li key={key} className="font-mono text-sm text-ochre-ink">
              {key}
            </li>
          ))}
        </ul>
        <div className="pt-2 flex flex-wrap items-center justify-between gap-4 border-t border-line">
          <p className="text-xs text-ink-muted">
            Once the bot restarts, select Check Again to open the dashboard.
          </p>
          {onRetry && (
            <button
              type="button"
              onClick={onRetry}
              className="wlm-pressable shrink-0 bg-accent hover:bg-accent-hover text-on-accent text-sm font-semibold px-4 py-2 rounded-xl"
            >
              Check Again
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

export default ConfigError;
