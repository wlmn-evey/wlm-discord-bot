import React, { useEffect, useId, useState } from 'react';
import { PaperAirplaneIcon } from '@heroicons/react/24/outline';

const AUTO_ARCHIVE_OPTIONS = [
  { value: 60, label: '1 Hour of inactivity' },
  { value: 1440, label: '1 Day of inactivity' },
  { value: 4320, label: '3 Days of inactivity (Recommended)' },
  { value: 10080, label: '7 Days of inactivity' },
];

export default function AskModSettingsTab({
  settings,
  textChannels,
  roles,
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
        parent_channel_id: settings.parent_channel_id || '',
        staff_alert_channel_id: settings.staff_alert_channel_id || '',
        ping_role_ids: settings.ping_role_ids_list || [],
        max_open_per_user: settings.max_open_per_user ?? 2,
        cooldown_minutes: settings.cooldown_minutes ?? 5,
        auto_archive_minutes: settings.auto_archive_minutes ?? 4320,
        welcome_message: settings.welcome_message || '',
        dm_on_close: settings.dm_on_close ?? true,
      });
    }
  }, [settings]);

  if (!form) {
    return <p className="text-sm text-gray-400">Loading Ask a Mod settings…</p>;
  }

  const update = (key, val) => setForm((prev) => ({ ...prev, [key]: val }));

  const toggleRole = (roleId) => {
    setForm((prev) => {
      const exists = prev.ping_role_ids.includes(roleId);
      return {
        ...prev,
        ping_role_ids: exists
          ? prev.ping_role_ids.filter((r) => r !== roleId)
          : [...prev.ping_role_ids, roleId],
      };
    });
  };

  const handleSubmit = (e) => {
    e.preventDefault();
    onSaveSettings({
      enabled: Boolean(form.enabled),
      parent_channel_id: form.parent_channel_id || null,
      staff_alert_channel_id: form.staff_alert_channel_id || null,
      ping_role_ids: form.ping_role_ids,
      max_open_per_user: Number(form.max_open_per_user),
      cooldown_minutes: Number(form.cooldown_minutes),
      auto_archive_minutes: Number(form.auto_archive_minutes),
      welcome_message: form.welcome_message.trim() || null,
      dm_on_close: Boolean(form.dm_on_close),
    });
  };

  const selectableRoles = (roles || []).filter((r) => !r.managed);

  return (
    <div className="space-y-6">
      {/* Permanent Ask a Mod Panel Launcher */}
      <div className="bg-sky-950/30 border border-sky-500/40 rounded-xl p-5 space-y-3">
        <div>
          <h3 className="text-base font-semibold text-white">Post Permanent Ask a Mod Panel</h3>
          <p className="text-xs text-gray-300 mt-0.5">
            Posts a standing card in Discord with persistent <strong>Ask a Mod</strong> and{' '}
            <strong>My Questions</strong> buttons. Clicking <strong>Ask a Mod</strong> opens a form and launches a private thread with moderators.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <select
            aria-label="Channel for permanent Ask a Mod panel"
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
            className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-medium bg-sky-600 hover:bg-sky-500 text-white disabled:opacity-40"
          >
            <PaperAirplaneIcon className="h-4 w-4" /> Post Ask a Mod Panel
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
            <h3 className="text-base font-semibold text-white">Ask a Mod Configuration</h3>
            <p className="text-xs text-gray-400">
              Choose where private threads are hosted, which moderator roles are invited, and thread limits.
            </p>
          </div>
          <label className="inline-flex items-center gap-2 text-sm font-medium text-gray-200 cursor-pointer">
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={(e) => update('enabled', e.target.checked)}
              className="h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
            />
            Ask a Mod Enabled
          </label>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <div>
            <label htmlFor={`${fieldId}-parent-channel`} className="block text-xs font-medium text-gray-300 mb-1">
              Private Thread Host Channel <span className="text-amber-300">(Required)</span>
            </label>
            <select
              id={`${fieldId}-parent-channel`}
              value={form.parent_channel_id}
              onChange={(e) => update('parent_channel_id', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            >
              <option value="">Select a text channel…</option>
              {(textChannels || []).map((ch) => (
                <option key={ch.id} value={ch.id}>
                  #{ch.name}
                </option>
              ))}
            </select>
            <p className="text-xs text-gray-500 mt-1">
              Private threads are created under this channel (often the same channel where you post the Ask a Mod panel). Ensure the bot has <strong>Create Private Threads</strong> &amp; <strong>Manage Threads</strong> permissions.
            </p>
          </div>

          <div>
            <label htmlFor={`${fieldId}-alert-channel`} className="block text-xs font-medium text-gray-300 mb-1">
              Staff Alert Channel (Optional)
            </label>
            <select
              id={`${fieldId}-alert-channel`}
              value={form.staff_alert_channel_id}
              onChange={(e) => update('staff_alert_channel_id', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            >
              <option value="">None (thread ping + Dashboard only)</option>
              {(textChannels || []).map((ch) => (
                <option key={ch.id} value={ch.id}>
                  #{ch.name}
                </option>
              ))}
            </select>
            <p className="text-xs text-gray-500 mt-1">
              Posts a summary card with a direct Jump-to-Thread &amp; Claim button whenever a member opens a new Ask a Mod thread.
            </p>
          </div>
        </div>

        {/* Moderator roles to ping/add */}
        <div className="space-y-2 pt-4 border-t border-gray-700/70">
          <div>
            <p className="text-xs font-medium text-gray-300">
              Moderator Roles Invited into New Private Threads (Optional Override)
            </p>
            <p className="text-xs text-gray-500 mt-0.5">
              Leave unchecked to automatically use your configured moderator roles (
              {(settings.fallback_mod_role_ids || []).length} role
              {(settings.fallback_mod_role_ids || []).length === 1 ? '' : 's'} from server config).
            </p>
          </div>
          {selectableRoles.length > 0 && (
            <div className="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 gap-2 max-h-44 overflow-y-auto bg-gray-900/60 border border-gray-700/80 rounded-lg p-3">
              {selectableRoles.map((role) => (
                <label
                  key={role.id}
                  className="inline-flex items-center gap-2 text-xs text-gray-200 cursor-pointer truncate"
                >
                  <input
                    type="checkbox"
                    checked={form.ping_role_ids.includes(role.id)}
                    onChange={() => toggleRole(role.id)}
                    className="h-3.5 w-3.5 rounded border-gray-600 bg-gray-900 text-indigo-500 shrink-0"
                  />
                  <span className="truncate">@{role.name}</span>
                </label>
              ))}
            </div>
          )}
        </div>

        {/* Limits & Auto-archive */}
        <div className="grid grid-cols-1 sm:grid-cols-3 gap-4 pt-4 border-t border-gray-700/70">
          <div>
            <label htmlFor={`${fieldId}-max-open`} className="block text-xs font-medium text-gray-300 mb-1">
              Max Open Threads per Member
            </label>
            <input
              id={`${fieldId}-max-open`}
              type="number"
              min={1}
              max={10}
              value={form.max_open_per_user}
              onChange={(e) => update('max_open_per_user', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            />
          </div>
          <div>
            <label htmlFor={`${fieldId}-cooldown`} className="block text-xs font-medium text-gray-300 mb-1">
              Cooldown Between Threads (minutes)
            </label>
            <input
              id={`${fieldId}-cooldown`}
              type="number"
              min={0}
              max={1440}
              value={form.cooldown_minutes}
              onChange={(e) => update('cooldown_minutes', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            />
          </div>
          <div>
            <label htmlFor={`${fieldId}-auto-archive`} className="block text-xs font-medium text-gray-300 mb-1">
              Discord Auto-Archive Duration
            </label>
            <select
              id={`${fieldId}-auto-archive`}
              value={form.auto_archive_minutes}
              onChange={(e) => update('auto_archive_minutes', Number(e.target.value))}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
            >
              {AUTO_ARCHIVE_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>
        </div>

        {/* Welcome message & DM on close */}
        <div className="space-y-3 pt-4 border-t border-gray-700/70">
          <div>
            <label htmlFor={`${fieldId}-welcome-message`} className="block text-xs font-medium text-gray-300 mb-1">
              Custom Welcome Note Inside New Threads (Optional)
            </label>
            <textarea
              id={`${fieldId}-welcome-message`}
              rows={2}
              maxLength={1000}
              value={form.welcome_message}
              onChange={(e) => update('welcome_message', e.target.value)}
              placeholder="e.g. Thanks for reaching out! A moderator will be with you soon — feel free to drop screenshots or links here."
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
            />
          </div>
          <label className="inline-flex items-center gap-2 text-sm text-gray-200 cursor-pointer">
            <input
              type="checkbox"
              checked={form.dm_on_close}
              onChange={(e) => update('dm_on_close', e.target.checked)}
              className="h-4 w-4 rounded border-gray-600 bg-gray-900 text-indigo-500"
            />
            Send a polite best-effort DM summary to the member when a thread is closed
          </label>
        </div>

        <div className="flex justify-end pt-2">
          <button
            type="submit"
            disabled={busy}
            className="px-5 py-2 rounded-lg text-sm font-medium bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
          >
            {busy ? 'Saving…' : 'Save Ask a Mod Settings'}
          </button>
        </div>
      </form>
    </div>
  );
}
