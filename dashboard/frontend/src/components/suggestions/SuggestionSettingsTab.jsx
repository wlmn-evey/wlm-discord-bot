import React, { useEffect, useId, useState } from 'react';
import { PaperAirplaneIcon } from '@heroicons/react/24/outline';

export default function SuggestionSettingsTab({
  settings,
  textChannels,
  forumChannels,
  busy,
  onSaveSettings,
  onPostHubPanel,
}) {
  const fieldId = useId();
  const [form, setForm] = useState(null);
  const [panelChannelId, setPanelChannelId] = useState('');

  useEffect(() => {
    if (settings) {
      setForm({
        enabled: Boolean(settings.enabled),
        require_approval: settings.require_approval ?? true,
        board_channel_id: settings.board_channel_id || '',
        mod_alert_channel_id: settings.mod_alert_channel_id || '',
        auto_create_discussion_thread: Boolean(settings.auto_create_discussion_thread),
        allow_anonymous: settings.allow_anonymous ?? true,
        suggestions_per_day: settings.suggestions_per_day ?? 5,
      });
    }
  }, [settings]);

  if (!form) {
    return <p className="text-sm text-gray-400">Loading Suggestion Box settings…</p>;
  }

  const update = (key, val) => setForm((prev) => ({ ...prev, [key]: val }));

  const handleSubmit = (e) => {
    e.preventDefault();
    onSaveSettings({
      enabled: Boolean(form.enabled),
      require_approval: Boolean(form.require_approval),
      board_channel_id: form.board_channel_id || null,
      mod_alert_channel_id: form.mod_alert_channel_id || null,
      auto_create_discussion_thread: Boolean(form.auto_create_discussion_thread),
      allow_anonymous: Boolean(form.allow_anonymous),
      suggestions_per_day: Number(form.suggestions_per_day),
    });
  };

  return (
    <div className="space-y-6">
      {/* Permanent Panel Launcher */}
      <div className="bg-indigo-950/30 border border-indigo-500/40 rounded-xl p-5 space-y-3">
        <div>
          <h3 className="text-base font-semibold text-white">Post Permanent Suggestion Box Panel</h3>
          <p className="text-xs text-gray-300 mt-0.5">
            Posts a standing card in Discord with persistent <strong>Submit a Suggestion</strong>,{' '}
            <strong>Browse Suggestions</strong>, and <strong>My Suggestions</strong> buttons that stay active across bot restarts.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <select
            aria-label="Channel for permanent Suggestion Box panel"
            value={panelChannelId}
            onChange={(e) => setPanelChannelId(e.target.value)}
            className="flex-1 min-w-[220px] rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white focus-visible:ring-2 focus-visible:ring-accent"
          >
            <option value="">Choose a Discord channel…</option>
            {(textChannels || []).map((ch) => (
              <option key={ch.id} value={ch.id}>
                #{ch.name}
              </option>
            ))}
          </select>
          <button
            type="button"
            disabled={busy || !panelChannelId}
            onClick={() => onPostHubPanel(panelChannelId)}
            className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
          >
            <PaperAirplaneIcon className="h-4 w-4" /> Post Suggestion Panel
          </button>
        </div>
      </div>

      {/* Main Settings Form */}
      <form
        onSubmit={handleSubmit}
        className="bg-gray-800/60 border border-gray-700/80 rounded-xl p-5 space-y-6"
      >
        <div className="flex items-center justify-between gap-4 border-b border-gray-700 pb-4">
          <div>
            <h3 className="text-base font-semibold text-white">Suggestion Box Configuration</h3>
            <p className="text-xs text-gray-400">
              Control public board delivery, pre-moderation, anonymity defaults, and daily submission limits.
            </p>
          </div>
          <label className="inline-flex items-center gap-2 text-sm font-medium text-gray-200 cursor-pointer">
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={(e) => update('enabled', e.target.checked)}
              className="h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500 focus:ring-indigo-500"
            />
            Suggestion Box Enabled
          </label>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div>
            <label htmlFor={`${fieldId}-board-channel`} className="block text-xs font-medium text-gray-300 mb-1">
              Public Suggestion Board Channel (Text or Forum)
            </label>
            <select
              id={`${fieldId}-board-channel`}
              value={form.board_channel_id}
              onChange={(e) => update('board_channel_id', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            >
              <option value="">None (slash commands &amp; dashboard only)</option>
              {(textChannels || []).length > 0 && (
                <optgroup label="Text & Announcement Channels">
                  {textChannels.map((ch) => (
                    <option key={ch.id} value={ch.id}>
                      #{ch.name}
                    </option>
                  ))}
                </optgroup>
              )}
              {(forumChannels || []).length > 0 && (
                <optgroup label="Forum Channels">
                  {forumChannels.map((ch) => (
                    <option key={ch.id} value={ch.id}>
                      #{ch.name} (Forum)
                    </option>
                  ))}
                </optgroup>
              )}
            </select>
            <p className="text-xs text-gray-500 mt-1">
              Approved suggestions post here with live 👍 / 👎 vote buttons and synced status badges (plus Forum tags when using a Forum channel).
            </p>
          </div>

          <div>
            <label htmlFor={`${fieldId}-alert-channel`} className="block text-xs font-medium text-gray-300 mb-1">
              Staff Moderation Alert Channel
            </label>
            <select
              id={`${fieldId}-alert-channel`}
              value={form.mod_alert_channel_id}
              onChange={(e) => update('mod_alert_channel_id', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            >
              <option value="">None (Dashboard queue only)</option>
              {(textChannels || []).map((ch) => (
                <option key={ch.id} value={ch.id}>
                  #{ch.name}
                </option>
              ))}
            </select>
            <p className="text-xs text-gray-500 mt-1">
              Posts Approve &amp; Reject review cards whenever a new suggestion awaits approval.
            </p>
          </div>
        </div>

        <div className="space-y-3 pt-4 border-t border-gray-700/70">
          <label className="flex items-start gap-2.5 text-sm text-gray-200 cursor-pointer">
            <input
              type="checkbox"
              checked={form.require_approval}
              onChange={(e) => update('require_approval', e.target.checked)}
              className="mt-0.5 h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
            />
            <span>
              Require moderator approval before publishing publicly
              <span className="block text-xs text-gray-500">
                Recommended ON for public boards — keeps spam and off-topic submissions out of the voting channel.
              </span>
            </span>
          </label>

          <label className="flex items-start gap-2.5 text-sm text-gray-200 cursor-pointer">
            <input
              type="checkbox"
              checked={form.allow_anonymous}
              onChange={(e) => update('allow_anonymous', e.target.checked)}
              className="mt-0.5 h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
            />
            <span>
              Allow anonymous suggestions (anonymous publicly by default)
              <span className="block text-xs text-gray-500">
                Members can still opt in to show their name; moderators always see the author for accountability.
              </span>
            </span>
          </label>

          <label className="flex items-start gap-2.5 text-sm text-gray-200 cursor-pointer">
            <input
              type="checkbox"
              checked={form.auto_create_discussion_thread}
              onChange={(e) => update('auto_create_discussion_thread', e.target.checked)}
              className="mt-0.5 h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
            />
            <span>
              Auto-create a public discussion thread on each suggestion (Text board channels)
              <span className="block text-xs text-gray-500">
                Gives community members a tidy place to discuss each suggestion without cluttering the board channel.
              </span>
            </span>
          </label>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 pt-4 border-t border-gray-700/70">
          <div>
            <label htmlFor={`${fieldId}-suggestions-per-day`} className="block text-xs font-medium text-gray-300 mb-1">
              Max Suggestions per Member (24h)
            </label>
            <input
              id={`${fieldId}-suggestions-per-day`}
              type="number"
              min={1}
              max={100}
              value={form.suggestions_per_day}
              onChange={(e) => update('suggestions_per_day', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            />
          </div>
        </div>

        <div className="flex justify-end pt-2">
          <button
            type="submit"
            disabled={busy}
            className="px-5 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
          >
            {busy ? 'Saving…' : 'Save Suggestion Settings'}
          </button>
        </div>
      </form>
    </div>
  );
}
