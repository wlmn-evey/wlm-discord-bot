import React, { useId, useState } from 'react';
import { ExclamationTriangleIcon, PaperAirplaneIcon } from '@heroicons/react/24/outline';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { ChannelPicker, RolePicker } from '../pickers';

const AUTO_ARCHIVE_OPTIONS = [
  { value: 60, label: '1 Hour of inactivity' },
  { value: 1440, label: '1 Day of inactivity' },
  { value: 4320, label: '3 Days of inactivity (Recommended)' },
  { value: 10080, label: '7 Days of inactivity' },
];

export default function AskModSettingsTab({
  settings,
  edits,
  onEdit,
  busy,
  onSaveSettings,
  onPostHubPanel,
}) {
  const fieldId = useId();
  const { textChannels } = useGuildMetadata();
  const [panelChannelId, setPanelChannelId] = useState('');

  if (!settings) {
    return <p role="status" className="text-sm text-ink-muted py-4">Loading Ask a Mod settings...</p>;
  }

  // Keep only local edits across tab changes so a refresh still updates untouched settings.
  const saved = {
    enabled: Boolean(settings.enabled),
    parent_channel_id: settings.parent_channel_id || '',
    staff_alert_channel_id: settings.staff_alert_channel_id || '',
    ping_role_ids: settings.ping_role_ids_list || [],
    max_open_per_user: settings.max_open_per_user ?? 2,
    cooldown_minutes: settings.cooldown_minutes ?? 5,
    auto_archive_minutes: settings.auto_archive_minutes ?? 4320,
    welcome_message: settings.welcome_message || '',
    dm_on_close: settings.dm_on_close ?? true,
    sla_reminder_enabled: Boolean(settings.sla_reminder_enabled),
    sla_minutes: settings.sla_minutes ?? 60,
    sla_alert_channel_id: settings.sla_alert_channel_id || '',
    sla_alert_role_id: settings.sla_alert_role_id || '',
  };
  const form = { ...saved, ...edits };
  const update = (key, value) => {
    onEdit((previous) => {
      const next = { ...previous, [key]: value };
      if (JSON.stringify(value) === JSON.stringify(saved[key])) delete next[key];
      return next;
    });
  };
  const dirty = Object.keys(edits).length > 0;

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
      sla_reminder_enabled: Boolean(form.sla_reminder_enabled),
      sla_minutes: Number(form.sla_minutes),
      sla_alert_channel_id: form.sla_alert_channel_id || null,
      sla_alert_role_id: form.sla_alert_role_id || null,
    });
  };

  const fallbackModLogChannel = settings?.fallback_mod_log_channel_id
    ? (textChannels || []).find(
        (ch) => String(ch.id) === String(settings.fallback_mod_log_channel_id)
      )
    : null;
  const slaFallbackLabel = fallbackModLogChannel
    ? `Use Mod Log channel (#${fallbackModLogChannel.name})`
    : settings?.fallback_mod_log_channel_id
      ? 'Use configured Mod Log channel'
      : 'Use Mod Log channel (none configured)';
  const missingSlaTargetChannel =
    form.sla_reminder_enabled &&
    !form.sla_alert_channel_id &&
    !settings?.fallback_mod_log_channel_id;

  // Discord private threads are only supported in standard text channels, never Announcement (`news`) channels (`QA-05`).
  const legacyNonTextHost = form.parent_channel_id
    ? (textChannels || []).find(
        (ch) => ch.id === form.parent_channel_id && ch.kind && ch.kind !== 'text'
      )
    : null;

  return (
    <div className="space-y-6">
      {/* Permanent Ask a Mod Panel Launcher */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-sky-bg/55 px-5 py-4">
          <h2 className="font-display text-base font-bold text-ink">
            Post Permanent Ask a Mod Panel
          </h2>
          <p className="text-xs text-ink-secondary mt-0.5">
            Posts a standing card in Discord with persistent <strong>Ask a Mod</strong> and{' '}
            <strong>My Questions</strong> buttons. Clicking <strong>Ask a Mod</strong> opens a form and launches a private thread with moderators.
          </p>
        </div>
        <div className="bg-card px-5 py-4 flex flex-wrap items-center gap-3">
          <div className="flex-1 min-w-0 basis-60">
            <ChannelPicker
              ariaLabel="Channel for permanent Ask a Mod panel"
              value={panelChannelId}
              onChange={setPanelChannelId}
              kind="text"
              preset="ask_mod_panel"
              emptyLabel="Choose a Discord channel..."
            />
          </div>
          <button
            type="button"
            disabled={busy || !panelChannelId}
            onClick={() => onPostHubPanel(panelChannelId)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            <PaperAirplaneIcon className="h-4 w-4" aria-hidden="true" /> Post Ask a Mod Panel
          </button>
        </div>
        {(!settings.enabled || !settings.parent_channel_id || dirty) && (
          <p className="bg-inset px-5 py-3 text-xs text-ink-secondary">
            {!settings.enabled || !settings.parent_channel_id
              ? 'Members can use the panel once you enable Ask a Mod and save a private thread host channel.'
              : 'Posting uses saved settings. Save your edits first to include them.'}
          </p>
        )}
      </section>

      {/* Main Settings Form */}
      <form onSubmit={handleSubmit}>
        <fieldset disabled={busy} className="wlm-ledger min-w-0 rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4 flex flex-wrap items-center justify-between gap-4">
          <div>
            <h2 className="font-display text-base font-bold text-ink">Ask a Mod Configuration</h2>
            <p className="text-xs text-ink-muted mt-0.5">
              Choose where private threads are hosted, which moderator roles are invited, and thread limits.
            </p>
          </div>
          <label className="inline-flex items-center gap-2 text-sm font-semibold text-ink cursor-pointer select-none">
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={(e) => update('enabled', e.target.checked)}
              className="h-4 w-4 rounded border-line bg-card accent-accent"
            />
            Ask a Mod Enabled
          </label>
        </div>

        <div className="bg-card p-5 grid grid-cols-1 md:grid-cols-2 gap-4">
          <div className="space-y-1">
            <ChannelPicker
              id={`${fieldId}-parent-channel`}
              label="Private Thread Host Channel (Required)"
              value={form.parent_channel_id}
              onChange={(val) => update('parent_channel_id', val)}
              kind="text_only"
              requiredPermissions={['view', 'send', 'create_private_threads', 'manage_threads']}
              preset="ask_mod_parent"
              provisionContext={{ staff_role_ids: form.ping_role_ids }}
              emptyLabel="Select a standard text channel..."
              helperText="Private threads are created under this standard text channel (Announcement channels are excluded). If you do not have one yet, let the bot set up #ask-a-mod with thread permissions."
            />
            {legacyNonTextHost && (
              <p className="text-xs text-clay-ink font-medium mt-1">
                #{legacyNonTextHost.name} is an Announcement channel and cannot host Discord private threads. Please select a standard text channel above.
              </p>
            )}
          </div>

          <ChannelPicker
            id={`${fieldId}-alert-channel`}
            label="Staff Alert Channel (Optional)"
            value={form.staff_alert_channel_id}
            onChange={(val) => update('staff_alert_channel_id', val)}
            kind="text"
            preset="ask_mod_alert"
            provisionContext={{ staff_role_ids: form.ping_role_ids }}
            emptyLabel="None (thread ping + Dashboard only)"
            helperText="Posts a summary card with a direct Jump-to-Thread & Claim button whenever a member opens a new Ask a Mod thread."
          />
        </div>

        {/* Moderator roles to ping/add */}
        <div className="bg-card p-5">
          <RolePicker
            id={`${fieldId}-ping-roles`}
            label="Moderator Roles Invited into New Private Threads (Optional Override)"
            value={form.ping_role_ids}
            onChange={(vals) => update('ping_role_ids', vals)}
            multiple
            filterMode="staff"
            preset="ask_mod_ping"
            emptyLabel={`Use configured moderator roles (${(settings.fallback_mod_role_ids || []).length})`}
            helperText={`Leave empty to automatically use your configured moderator roles (${(settings.fallback_mod_role_ids || []).length} ${(settings.fallback_mod_role_ids || []).length === 1 ? 'role' : 'roles'} from server config).`}
          />
        </div>

        {/* Limits & Auto-archive */}
        <div className="bg-card p-5 grid grid-cols-1 sm:grid-cols-3 gap-4">
          <div>
            <label htmlFor={`${fieldId}-max-open`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Max Open Threads per Member
            </label>
            <input
              id={`${fieldId}-max-open`}
              type="number" required
              min={1}
              max={10}
              value={form.max_open_per_user}
              onChange={(e) => update('max_open_per_user', e.target.value)}
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
          <div>
            <label htmlFor={`${fieldId}-cooldown`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Cooldown Between Threads (minutes)
            </label>
            <input
              id={`${fieldId}-cooldown`}
              type="number" required
              min={0}
              max={1440}
              value={form.cooldown_minutes}
              onChange={(e) => update('cooldown_minutes', e.target.value)}
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
          <div>
            <label htmlFor={`${fieldId}-auto-archive`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Discord Auto-Archive Duration
            </label>
            <select
              id={`${fieldId}-auto-archive`}
              value={form.auto_archive_minutes}
              onChange={(e) => update('auto_archive_minutes', Number(e.target.value))}
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink"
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
        <div className="bg-card p-5 space-y-3">
          <div>
            <label htmlFor={`${fieldId}-welcome-message`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Custom Welcome Note Inside New Threads (Optional)
            </label>
            <textarea
              id={`${fieldId}-welcome-message`}
              rows={2}
              maxLength={1000}
              value={form.welcome_message}
              onChange={(e) => update('welcome_message', e.target.value)}
              placeholder="e.g. Thanks for reaching out! A moderator will be with you soon. Feel free to drop screenshots or links here."
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
          <label className="inline-flex items-center gap-2 text-sm text-ink cursor-pointer select-none">
            <input
              type="checkbox"
              checked={form.dm_on_close}
              onChange={(e) => update('dm_on_close', e.target.checked)}
              className="h-4 w-4 rounded border-line bg-card accent-accent"
            />
            Send a polite best-effort DM summary to the member when a thread is closed
          </label>
        </div>

        {/* Unclaimed Thread SLA Reminders */}
        <div className="bg-card p-5 space-y-4">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div>
              <h3 className="font-display text-sm font-bold text-ink">
                Unclaimed Thread SLA Reminders
              </h3>
              <p className="text-xs text-ink-muted mt-0.5 leading-relaxed">
                Alert moderators when an open Ask a Mod thread stays unclaimed past your response target. Each thread sends one reminder unless it is closed and reopened.
              </p>
            </div>
            <label className="inline-flex items-center gap-2 text-sm font-semibold text-ink cursor-pointer select-none">
              <input
                id={`${fieldId}-sla-enabled`}
                type="checkbox"
                checked={form.sla_reminder_enabled}
                onChange={(e) => update('sla_reminder_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Enable SLA breach reminders
            </label>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
            <div>
              <label
                htmlFor={`${fieldId}-sla-minutes`}
                className="block text-xs font-semibold text-ink-secondary mb-1.5"
              >
                SLA Response Target (minutes)
              </label>
              <input
                id={`${fieldId}-sla-minutes`}
                type="number" required
                min={5}
                max={10080}
                step={1}
                value={form.sla_minutes}
                onChange={(e) => update('sla_minutes', e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
              <p className="text-xs text-ink-muted mt-1 leading-relaxed">
                Between 5 and 10,080 minutes (7 days). Default is 60 minutes.
              </p>
            </div>

            <ChannelPicker
              id={`${fieldId}-sla-alert-channel`}
              label="SLA Alert Channel (Optional)"
              value={form.sla_alert_channel_id}
              onChange={(val) => update('sla_alert_channel_id', val)}
              kind="text"
              preset="custom"
              allowCreate={false}
              emptyLabel={slaFallbackLabel}
              helperText="Where overdue unclaimed thread alerts are posted. Leave empty to fall back to your Server Mod Log channel."
            />

            <RolePicker
              id={`${fieldId}-sla-alert-role`}
              label="SLA Alert Role Ping (Optional)"
              value={form.sla_alert_role_id}
              onChange={(val) => update('sla_alert_role_id', val)}
              filterMode="staff"
              preset="custom"
              allowCreate={false}
              emptyLabel="No role ping (card only)"
              helperText="Optional moderator role mentioned in the SLA reminder card. Only this role is allowed to ping."
            />
          </div>

          {missingSlaTargetChannel && (
            <p
              role="status"
              className="flex items-start gap-2 rounded-lg bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-xs text-ochre-ink leading-relaxed"
            >
              <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
              <span>
                No SLA Alert Channel or Server Mod Log channel is configured yet. Select an SLA Alert Channel above or set a Mod Log channel in Setup &amp; Settings so reminders can be delivered.
              </span>
            </p>
          )}
        </div>

        <div className="bg-inset/35 px-5 py-3.5 flex flex-wrap items-center gap-4 justify-end">
          {dirty && (
            <button type="button" className="text-sm font-semibold text-accent-ink underline" onClick={() => onEdit({})}>
              Discard changes
            </button>
          )}
          <button
            type="submit"
            disabled={busy || !dirty}
            className="wlm-pressable px-5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            {busy ? 'Saving...' : 'Save Ask a Mod Settings'}
          </button>
        </div>
        </fieldset>
      </form>
    </div>
  );
}
