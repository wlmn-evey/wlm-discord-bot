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
          className={`flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-4 ${
            busyMode === 'off' ? 'opacity-60 cursor-not-allowed' : 'cursor-pointer'
          }`}
        >
          <input
            type="checkbox"
            disabled={busyMode === 'off'}
            checked={Boolean(form.level_up_overflow_only) && busyMode !== 'off'}
            onChange={(e) => updateField('level_up_overflow_only', e.target.checked)}
            className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-accent disabled:opacity-50"
          />
          <div>
            <span className="text-sm font-semibold text-ink block">
              Only use that channel when chat is busy (Adaptive Overflow)
            </span>
            <span className="text-xs text-ink-secondary leading-relaxed">
              {busyMode === 'off'
                ? 'Turn Busy-Awareness Mode on below to use Adaptive Overflow. Right now all level-ups go directly to the selected channel.'
                : 'When checked, level-ups celebrate right in chat while rooms are calm and only route to your level-up channel when a conversation is moving fast.'}
            </span>
          </div>
        </label>
      )}

      <div className="rounded-xl bg-inset/35 border border-line p-4 space-y-3.5">
        <div>
          <p className="text-sm font-semibold text-ink">🌊 Busy-Awareness Mode</p>
          <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
            Automatically keeps lively channels readable without hiding celebrations away in a quiet
            side channel. Moderation alerts and flags always post normally.
          </p>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-px bg-line border border-line rounded-lg overflow-hidden">
          {BUSY_MODES.map((preset) => {
            const selected = busyMode === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                aria-pressed={selected}
                onClick={() => updateField('busy_mode', preset.id)}
                className={`text-left px-3.5 py-2.5 transition-colors ${
                  selected
                    ? 'bg-accent-soft text-ink'
                    : 'bg-card hover:bg-hover/70 text-ink-secondary hover:text-ink'
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className={`text-xs font-semibold ${selected ? 'text-accent-ink' : 'text-ink'}`}>
                    {preset.label}
                  </span>
                  {selected && (
                    <CheckCircleIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                  )}
                </div>
                <p className="text-[11px] text-ink-muted mt-1 leading-snug">{preset.summary}</p>
              </button>
            );
          })}
        </div>

        {busyMode !== 'off' && (
          <div className="pt-3 border-t border-line space-y-3">
            <p className="text-xs font-semibold text-ink">
              Always-Full Channels &amp; Categories (Optional, e.g. #bot-games)
            </p>
            <p className="text-[11px] text-ink-muted -mt-2">
              Busy-awareness will never shrink or throttle games and celebrations in these channels.
            </p>
            {!botConnected && (
              <p className="text-xs text-ochre-ink">
                Bot is currently offline, so Discord channels and categories can&apos;t be loaded right now.
              </p>
            )}

            <div className="flex gap-2">
              <select
                aria-label="Choose an always-full channel"
                value={pickChannel}
                onChange={(e) => setPickChannel(e.target.value)}
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink focus:border-accent"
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
                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
                      className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-card border border-line text-ink"
                    >
                      {label}
                      <button
                        type="button"
                        onClick={() => removeChannel(cid)}
                        className="text-ink-muted hover:text-clay-ink transition-colors"
                        aria-label={`Remove ${label}`}
                      >
                        <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink focus:border-accent"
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
                className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                <PlusIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
                      className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-card border border-line text-ink"
                    >
                      {label}
                      <button
                        type="button"
                        onClick={() => removeCategory(cid)}
                        className="text-ink-muted hover:text-clay-ink transition-colors"
                        aria-label={`Remove ${label}`}
                      >
                        <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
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
