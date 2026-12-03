import React from 'react';
import { ExclamationTriangleIcon } from '@heroicons/react/24/solid';
import BrandLogo from './BrandLogo';

function ConfigError({ missingKeys, onRetry }) {
  return (
    <div className="min-h-screen bg-gray-900 flex flex-col items-center justify-center text-white p-4">
      <div className="bg-gray-800 border border-red-500/80 rounded-xl shadow-xl p-8 max-w-2xl w-full">
        <BrandLogo className="h-14 w-auto mb-5" />
        <div className="flex items-center mb-5">
          <ExclamationTriangleIcon className="h-11 w-11 text-red-400 mr-4 shrink-0" />
          <div>
            <h1 className="text-2xl font-bold text-red-400">Bot Startup Configuration Missing</h1>
            <p className="text-sm text-gray-400 mt-0.5">
              Set the core bot credential in your environment before connecting to Discord. Per-server channels and roles are configured right inside the dashboard once the bot is online.
            </p>
          </div>
        </div>
        <p className="text-sm text-gray-200 mb-4 leading-relaxed">
          Add the missing key(s) to your server <code className="text-yellow-200">.env</code> file (see{' '}
          <code className="text-yellow-200">.env.example</code> for examples), then restart the bot:
        </p>
        <ul className="list-disc list-inside bg-gray-900 border border-gray-700 p-4 rounded-lg space-y-1.5">
          {missingKeys.map((key) => (
            <li key={key} className="font-mono text-sm text-yellow-300">
              {key}
            </li>
          ))}
        </ul>
        <div className="mt-6 flex items-center justify-between gap-4">
          <p className="text-xs text-gray-400">
            Once the bot restarts, click Check Again to open the dashboard.
          </p>
          {onRetry && (
            <button
              type="button"
              onClick={onRetry}
              className="shrink-0 bg-indigo-600 hover:bg-indigo-500 text-white text-sm font-semibold px-4 py-2 rounded-lg transition"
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
