import React from 'react';
import { CheckCircleIcon } from '@heroicons/react/24/outline';
import { CategoryPicker, ChannelPicker } from '../pickers';

const BUSY_MODES = [
  {
    id: 'off',
    label: 'Off',
    summary:
      'Always post full cards in chat (solo menus like /rank and leaderboards still stay private with a Share button).',
  },
  {
    id: 'gentle',
    label: 'Gentle',
    summary: 'Only steps in during big crowds (10+ messages/min across 3+ people).',
  },
  {
    id: 'balanced',
    label: 'Balanced (Recommended)',
    summary:
      'Full cards when calm · compact auto-tidying toasts when lively · emoji reactions when roaring.',
  },
  {
    id: 'strict',
    label: 'Strict',
    summary: 'Keeps active chats ultra-quiet, shrinking celebrations as soon as 2+ people pick up speed.',
  },
];

export default function BusyAwarenessPanel({ form, updateField, onFocus }) {
  const busyMode = form.busy_mode || 'balanced';
  const exemptChannels = form.busy_exempt_channel_ids || [];
  const exemptCategories = form.busy_exempt_category_ids || [];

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
          <p className="text-sm font-semibold text-ink">Busy-Awareness Mode</p>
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
            <div>
              <p className="text-xs font-semibold text-ink">
                Always-Full Channels &amp; Categories (Optional)
              </p>
              <p className="text-[11px] text-ink-muted mt-0.5">
                Busy-awareness will never shrink or throttle games and celebrations in these
                channels (such as dedicated game or trivia rooms).
              </p>
            </div>

            <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
              <ChannelPicker
                id="cfg-busy-exempt-channels"
                label="Always-Full Channels"
                multiple
                kind="text"
                requiredPermissions={['view']}
                allowCreate={false}
                value={exemptChannels}
                onChange={(ids) => updateField('busy_exempt_channel_ids', ids)}
                placeholder="Search channels to keep in Full Mode..."
                onFocusField={onFocus}
                compact
              />
              <CategoryPicker
                id="cfg-busy-exempt-categories"
                label="Always-Full Categories"
                multiple
                allowCreate={false}
                value={exemptCategories}
                onChange={(ids) => updateField('busy_exempt_category_ids', ids)}
                placeholder="Search categories to keep in Full Mode..."
                onFocusField={onFocus}
                compact
              />
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
