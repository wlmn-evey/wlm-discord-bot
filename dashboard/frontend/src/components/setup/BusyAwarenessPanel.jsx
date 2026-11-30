import React, { useState } from 'react';
import { CheckCircleIcon, PlusIcon, XMarkIcon } from '@heroicons/react/24/outline';
import { useGuildMetadata } from '../../context/GuildMetadataContext';

const BUSY_MODES = [
  {
    id: 'off',
    label: 'Off',
    summary: 'Always post full cards in chat (solo menus like /rank and leaderboards still stay private with a Share button).',
  },
  {
    id: 'gentle',
    label: 'Gentle',
    summary: 'Only steps in during big crowds (10+ messages/min across 3+ people).',
  },
  {
    id: 'balanced',
    label: 'Balanced (Recommended)',
    summary: 'Full cards when calm · compact auto-tidying toasts when lively · emoji reactions when roaring.',
  },
  {
    id: 'strict',
    label: 'Strict',
    summary: 'Keeps active chats ultra-quiet, shrinking celebrations as soon as 2+ people pick up speed.',
  },
];

export default function BusyAwarenessPanel({ form, updateField, onFocus }) {
  const { textChannels, categories, getChannel, botConnected } = useGuildMetadata();
  const [pickChannel, setPickChannel] = useState('');
  const [pickCategory, setPickCategory] = useState('');

  const busyMode = form.busy_mode || 'balanced';
  const exemptChannels = form.busy_exempt_channel_ids || [];
  const exemptCategories = form.busy_exempt_category_ids || [];

  const addChannel = () => {
    if (!pickChannel || exemptChannels.includes(pickChannel)) return;
    updateField('busy_exempt_channel_ids', [...exemptChannels, pickChannel]);
    setPickChannel('');
  };

  const removeChannel = (id) => {
    updateField(
      'busy_exempt_channel_ids',
      exemptChannels.filter((c) => c !== id)
    );
  };

  const addCategory = () => {
    if (!pickCategory || exemptCategories.includes(pickCategory)) return;
    updateField('busy_exempt_category_ids', [...exemptCategories, pickCategory]);
    setPickCategory('');
  };

  const removeCategory = (id) => {
    updateField(
      'busy_exempt_category_ids',
      exemptCategories.filter((c) => c !== id)
    );
  };

  return (
    <div className="space-y-4" onFocus={onFocus}>
      {form.level_up_announcements && form.level_up_channel_id && (
        <label
          className={`flex items-start gap-3 rounded-xl bg-gray-900/70 border border-gray-700 p-4 ${
            busyMode === 'off' ? 'opacity-60 cursor-not-allowed' : 'cursor-pointer'
          }`}
        >
          <input
            type="checkbox"
            disabled={busyMode === 'off'}
            checked={Boolean(form.level_up_overflow_only) && busyMode !== 'off'}
            onChange={(e) => updateField('level_up_overflow_only', e.target.checked)}
            className="mt-1 h-4 w-4 rounded border-gray-600 bg-gray-800 accent-indigo-500 disabled:opacity-50"
          />
          <div>
            <span className="text-sm font-semibold text-white block">
              Only use that channel when chat is busy (Adaptive Overflow)
            </span>
            <span className="text-xs text-gray-400">
              {busyMode === 'off'
                ? 'Turn Busy-Awareness Mode on below to use Adaptive Overflow. Right now all level-ups go directly to the selected channel.'
                : 'When checked, level-ups celebrate right in chat while rooms are calm and only route to your level-up channel when a conversation is moving fast.'}
            </span>
          </div>
        </label>
      )}

      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3.5">
        <div>
          <p className="text-sm font-semibold text-white">🌊 Busy-Awareness Mode</p>
          <p className="text-xs text-gray-400 mt-0.5">
            Automatically keeps lively channels readable without hiding celebrations away in a quiet
            side channel. Moderation alerts and flags always post normally.
          </p>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
          {BUSY_MODES.map((preset) => {
            const selected = busyMode === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                aria-pressed={selected}
                onClick={() => updateField('busy_mode', preset.id)}
                className={`text-left rounded-lg border px-3 py-2.5 transition ${
                  selected
                    ? 'bg-indigo-600/20 border-indigo-500 text-white'
                    : 'bg-gray-950/70 border-gray-700 text-gray-300 hover:border-gray-600'
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-semibold">{preset.label}</span>
                  {selected && <CheckCircleIcon className="h-4 w-4 text-indigo-400 shrink-0" />}
                </div>
                <p className="text-[11px] text-gray-400 mt-1 leading-snug">{preset.summary}</p>
              </button>
            );
          })}
        </div>

        {busyMode !== 'off' && (
          <div className="pt-2 border-t border-gray-800 space-y-3">
            <p className="text-xs font-medium text-gray-200">
              Always-Full Channels &amp; Categories (Optional — e.g. #bot-games)
            </p>
            <p className="text-[11px] text-gray-400 -mt-2">
              Busy-awareness will never shrink or throttle games and celebrations in these channels.
            </p>
            {!botConnected && (
              <p className="text-xs text-amber-300/90">
                Bot is currently offline, so Discord channels and categories can&apos;t be loaded right now.
              </p>
            )}

            <div className="flex gap-2">
              <select
                aria-label="Choose an always-full channel"
                value={pickChannel}
                onChange={(e) => setPickChannel(e.target.value)}
                className="flex-1 rounded-lg bg-gray-950 border border-gray-700 px-3 py-1.5 text-xs text-white"
              >
                <option value="">Add a channel to keep in Full Mode...</option>
                {textChannels
                  .filter((c) => !exemptChannels.includes(c.id))
                  .map((c) => (
                    <option key={c.id} value={c.id}>
                      #{c.name} {c.parent_name ? `(${c.parent_name})` : ''}
                    </option>
                  ))}
              </select>
              <button
                type="button"
                disabled={!pickChannel}
                onClick={addChannel}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
              >
                <PlusIcon className="h-3.5 w-3.5" />
                Add
              </button>
            </div>

            {exemptChannels.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {exemptChannels.map((cid) => {
                  const ch = getChannel(cid);
                  const label = ch
                    ? `#${ch.name}`
                    : botConnected
                      ? '#Removed channel'
                      : 'Saved channel (bot offline)';
                  return (
                    <span
                      key={cid}
                      className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-950 border border-gray-700 text-gray-200"
                    >
                      {label}
                      <button
                        type="button"
                        onClick={() => removeChannel(cid)}
                        className="text-gray-400 hover:text-red-300"
                        aria-label={`Remove ${label}`}
                      >
                        <XMarkIcon className="h-3.5 w-3.5" />
                      </button>
                    </span>
                  );
                })}
              </div>
            )}

            <div className="flex gap-2">
              <select
                aria-label="Choose an always-full category"
                value={pickCategory}
                onChange={(e) => setPickCategory(e.target.value)}
                className="flex-1 rounded-lg bg-gray-950 border border-gray-700 px-3 py-1.5 text-xs text-white"
              >
                <option value="">Add a whole category to keep in Full Mode...</option>
                {categories
                  .filter((c) => !exemptCategories.includes(c.id))
                  .map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.name}
                    </option>
                  ))}
              </select>
              <button
                type="button"
                disabled={!pickCategory}
                onClick={addCategory}
                className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
              >
                <PlusIcon className="h-3.5 w-3.5" />
                Add
              </button>
            </div>

            {exemptCategories.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {exemptCategories.map((cid) => {
                  const cat = getChannel(cid);
                  const label = cat
                    ? cat.name
                    : botConnected
                      ? 'Removed category'
                      : 'Saved category (bot offline)';
                  return (
                    <span
                      key={cid}
                      className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-950 border border-gray-700 text-gray-200"
                    >
                      {label}
                      <button
                        type="button"
                        onClick={() => removeCategory(cid)}
                        className="text-gray-400 hover:text-red-300"
                        aria-label={`Remove ${label}`}
                      >
                        <XMarkIcon className="h-3.5 w-3.5" />
                      </button>
                    </span>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
