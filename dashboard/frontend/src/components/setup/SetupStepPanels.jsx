import React, { useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowRightIcon,
  BeakerIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  PaperAirplaneIcon,
  PlusIcon,
  ShieldExclamationIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, guildPath } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { pluralize, roleColorHex } from '../../utils/format';
import BusyAwarenessPanel from './BusyAwarenessPanel';
import ChannelPicker from './ChannelPicker';
import SplattedRolePicker from './SplattedRolePicker';
import { PRONOUN_PRESETS } from './setupSteps';

function RolePickerField({ id, label, value, onChange, onFocusField, emptyLabel, helperText }) {
  const { roles, botConnected } = useGuildMetadata();
  const selectable = roles.filter((r) => !r.managed || r.id === value);
  const currentKnown = !value || selectable.some((r) => r.id === value);

  return (
    <div className="space-y-1.5" onFocus={onFocusField}>
      <label htmlFor={id} className="block text-sm font-semibold text-ink">
        {label}
      </label>
      <select
        id={id}
        value={value || ''}
        onChange={(e) => onChange(e.target.value)}
        className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink focus:border-accent"
      >
        <option value="">{emptyLabel || 'Not assigned'}</option>
        {!currentKnown && value && (
          <option value={value}>
            {botConnected ? `Missing role (${value})` : `Role ${value}`}
          </option>
        )}
        {selectable.map((r) => (
          <option key={r.id} value={r.id}>
            @{r.name}
          </option>
        ))}
      </select>
      {helperText && <p className="text-xs text-ink-muted leading-relaxed">{helperText}</p>}
    </div>
  );
}

export function OnboardingStepPanel({
  form,
  config,
  isDirty,
  updateField,
  sampleNick,
  onSampleNickChange,
  onFocusStep,
}) {
  const toast = useToast();
  const { getChannel } = useGuildMetadata();
  const [showAdvancedRegex, setShowAdvancedRegex] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState(null);
  const [postingPanel, setPostingPanel] = useState(false);

  const waitingChannelId = form.approval_waiting_room_channel_id ?? '';
  const waitingChannel = getChannel(waitingChannelId);
  const activePreset =
    PRONOUN_PRESETS.find(
      (p) => p.regex === form.pronoun_regex || p.legacyRegex === form.pronoun_regex
    )?.id || 'custom';

  const handleTestRegex = async () => {
    try {
      setTesting(true);
      const samples = [
        sampleNick.trim() || 'Alex (she/her)',
        'Sam [they/them]',
        'Kai (she/her, they/them)',
        'Riley (he/him) (they/them)',
        'Morgan (any)',
        'Jo (none)',
        'PlainNameWithoutPronouns',
      ];
      const res = await apiFetch('/api/config/test-pronoun-regex', {
        method: 'POST',
        body: JSON.stringify({
          pattern: form.pronoun_regex,
          sample_nicknames: samples,
          dry_run_guild: true,
        }),
      });
      setTestResult(res);
      if (!res.valid) {
        toast.error(res.error || 'That pattern is not valid yet.');
      }
    } catch (err) {
      toast.error(err.message);
    } finally {
      setTesting(false);
    }
  };

  const handlePostPanel = async () => {
    try {
      setPostingPanel(true);
      const res = await apiFetch('/api/actions/setup-waiting-room', {
        method: 'POST',
        body: JSON.stringify({}),
      });
      toast.success(res.message || 'Posted the pronoun panel in the waiting room!');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setPostingPanel(false);
    }
  };

  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <label className="flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-4 cursor-pointer">
        <input
          type="checkbox"
          checked={Boolean(form.approval_enabled)}
          onChange={(e) => updateField('approval_enabled', e.target.checked)}
          className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-accent"
        />
        <div>
          <span className="text-sm font-semibold text-ink block">
            Enable Pronoun Approval &amp; Waiting Room
          </span>
          <span className="text-xs text-ink-secondary leading-relaxed">
            Opt-in module. When enabled, newcomers are held in the Waiting Room until their
            nickname includes pronouns, then automatically granted the Member role.
          </span>
        </div>
      </label>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
        <div className="md:col-span-2">
          <ChannelPicker
            id="cfg-waiting-room-channel"
            label="Waiting Room Channel"
            value={form.approval_waiting_room_channel_id}
            onChange={(v) => updateField('approval_waiting_room_channel_id', v)}
            onFocusField={onFocusStep}
            emptyLabel="Not assigned"
            helperText="Channel where new joins are greeted and the pronoun picker card is posted."
          />
        </div>
        <RolePickerField
          id="cfg-unapproved-role"
          label="Waiting Room / Unapproved Role"
          value={form.approval_unapproved_role_id}
          onChange={(v) => updateField('approval_unapproved_role_id', v)}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Assigned to newcomers while they wait to set pronouns."
        />
        <RolePickerField
          id="cfg-member-role"
          label="Approved Member Role"
          value={form.approval_member_role_id}
          onChange={(v) => updateField('approval_member_role_id', v)}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Granted automatically once a newcomer sets valid pronouns."
        />
      </div>

      <div className="rounded-xl bg-inset/35 border border-line p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          <p className="text-sm font-semibold text-ink">Waiting Room Pronoun Panel</p>
          <p className="text-xs text-ink-secondary mt-0.5">
            {waitingChannel
              ? `Configured channel: #${waitingChannel.name}`
              : 'Pick a Waiting Room channel above and save before posting the panel.'}
          </p>
          {isDirty && (
            <p className="text-[11px] font-medium text-ochre-ink mt-1">
              Tip: Save your settings first so the posted panel uses your updated channel and format tip.
            </p>
          )}
        </div>
        <button
          type="button"
          disabled={postingPanel || !config?.approval_waiting_room_channel_id}
          onClick={handlePostPanel}
          className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
        >
          <PaperAirplaneIcon className="h-4 w-4" aria-hidden="true" />
          {postingPanel ? 'Posting Panel...' : 'Post Pronoun Panel Now'}
        </button>
      </div>

      <div className="space-y-2.5">
        <p className="text-sm font-semibold text-ink">Pick a pronoun format style</p>
        <div className="rounded-xl border border-line divide-y divide-line overflow-hidden bg-card">
          {PRONOUN_PRESETS.map((preset) => {
            const selected = activePreset === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                aria-pressed={selected}
                onClick={() => {
                  updateField('pronoun_regex', preset.regex);
                  updateField('pronoun_format_hint', preset.hint);
                  setTestResult(null);
                }}
                className={`w-full text-left px-4 py-3 transition-colors ${
                  selected
                    ? 'bg-accent-soft text-ink'
                    : 'bg-card hover:bg-hover/60 text-ink-secondary hover:text-ink'
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className={`text-sm font-semibold ${selected ? 'text-accent-ink' : 'text-ink'}`}>
                    {preset.label}
                  </span>
                  {selected && (
                    <CheckCircleIcon className="h-4 w-4 text-accent-ink shrink-0" aria-hidden="true" />
                  )}
                </div>
                <p className="text-xs text-ink-muted mt-0.5">Example: {preset.example}</p>
              </button>
            );
          })}
        </div>
        <p className="text-xs text-ink-muted leading-relaxed">
          Multiple pronoun sets (like <code className="font-mono text-ink">Alex (she/her, they/them)</code>,{' '}
          <code className="font-mono text-ink">Sam (he/him &amp; they/them)</code>, or{' '}
          <code className="font-mono text-ink">Riley (she/her) (they/them)</code>) as well as{' '}
          <code className="font-mono text-ink">(any)</code> and{' '}
          <code className="font-mono text-ink">(none)</code> are automatically recognized as compliant.
        </p>
      </div>

      <div className="space-y-1.5">
        <label htmlFor="cfg-format-hint" className="block text-sm font-semibold text-ink">
          Friendly Format Tip Shown to New Members
        </label>
        <input
          id="cfg-format-hint"
          type="text"
          maxLength={140}
          value={form.pronoun_format_hint}
          onChange={(e) => updateField('pronoun_format_hint', e.target.value)}
          placeholder="Name (pronoun/pronoun) or Name (she/her, they/them)"
          className="w-full rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
        />
        <p className="text-xs text-ink-muted">
          Shown directly on the waiting room card and inside the custom pronoun modal.
        </p>
      </div>

      <div className="rounded-xl bg-inset/35 border border-line p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <p className="text-sm font-semibold text-ink">Test Pattern Before Saving</p>
            <p className="text-xs text-ink-secondary">
              Try a sample nickname or test against every approved member currently in the server.
            </p>
          </div>
          <button
            type="button"
            onClick={() => setShowAdvancedRegex((v) => !v)}
            className="text-xs text-accent-ink hover:underline font-semibold"
          >
            {showAdvancedRegex ? 'Hide advanced pattern' : 'Customize pattern'}
          </button>
        </div>

        {showAdvancedRegex && (
          <div className="space-y-1">
            <label htmlFor="cfg-regex" className="block text-xs font-semibold text-ink-secondary">
              Advanced Nickname Pattern
            </label>
            <input
              id="cfg-regex"
              type="text"
              value={form.pronoun_regex}
              onChange={(e) => {
                updateField('pronoun_regex', e.target.value);
                setTestResult(null);
              }}
              className="w-full rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-xs font-mono text-accent-ink"
            />
          </div>
        )}

        <div className="flex flex-wrap gap-2">
          <input
            type="text"
            value={sampleNick}
            onChange={(e) => onSampleNickChange(e.target.value)}
            placeholder="Try a nickname, e.g. Alex (she/her)"
            aria-label="Sample nickname to preview"
            className="flex-1 min-w-[200px] rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
          />
          <button
            type="button"
            disabled={testing}
            onClick={handleTestRegex}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
          >
            <BeakerIcon className="h-4 w-4" aria-hidden="true" />
            {testing ? 'Checking Members...' : 'Test Against Real Members'}
          </button>
        </div>

        {testResult && (
          <div
            className={`rounded-lg border p-3 text-xs space-y-2 ${
              !testResult.valid
                ? 'bg-clay-bg border-clay-border text-clay-ink'
                : testResult.guild_would_fail_count > 0
                  ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                  : 'bg-sage-bg border-sage-border text-sage-ink'
            }`}
          >
            {!testResult.valid ? (
              <p className="font-medium">Pattern error: {testResult.error}</p>
            ) : (
              <>
                <div className="flex items-center gap-2 font-semibold">
                  {testResult.guild_would_fail_count > 0 ? (
                    <ExclamationTriangleIcon className="h-4 w-4 text-ochre-ink shrink-0" aria-hidden="true" />
                  ) : (
                    <CheckCircleIcon className="h-4 w-4 text-sage-ink shrink-0" aria-hidden="true" />
                  )}
                  Checked {pluralize(testResult.guild_checked, 'live member')}:{' '}
                  {testResult.guild_would_fail_count === 0
                    ? 'everyone passes!'
                    : `${testResult.guild_would_fail_count} would not match this pattern`}
                </div>
                {testResult.sample_results?.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 pt-0.5">
                    {testResult.sample_results.map((sr) => (
                      <span
                        key={sr.input}
                        className={`px-2 py-0.5 rounded font-mono text-[11px] border ${
                          sr.matches
                            ? 'bg-sage-bg border-sage-border text-sage-ink'
                            : 'bg-clay-bg border-clay-border text-clay-ink'
                        }`}
                      >
                        {sr.matches ? '✓' : '✗'} {sr.input}
                      </span>
                    ))}
                  </div>
                )}
                {testResult.sample_failing_members?.length > 0 && (
                  <p className="text-ochre-ink">
                    Examples that would fail: {testResult.sample_failing_members.join(', ')}
                  </p>
                )}
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

export function WelcomeWagonStepPanel({ form, updateField, onFocusStep }) {
  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <label className="flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-4 cursor-pointer">
        <input
          type="checkbox"
          checked={Boolean(form.welcome_wagon_enabled)}
          onChange={(e) => updateField('welcome_wagon_enabled', e.target.checked)}
          className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-accent"
        />
        <div>
          <span className="text-sm font-semibold text-ink block">
            Enable Welcome Wagon &amp; Newcomer Graduations
          </span>
          <span className="text-xs text-ink-secondary leading-relaxed">
            Opt-in module. Tracks message milestones for New In Town members and powers daily
            graduation suggestions and Welcome Wagon dashboard access.
          </span>
        </div>
      </label>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
        <RolePickerField
          id="cfg-ww-role"
          label="Welcome Wagon Staff Role"
          value={form.welcome_wagon_role_id}
          onChange={(v) => updateField('welcome_wagon_role_id', v)}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Members with this role can manage newcomer graduations in Discord and this dashboard."
        />
        <RolePickerField
          id="cfg-nit-role"
          label="New In Town Role"
          value={form.welcome_new_in_town_role_id}
          onChange={(v) => updateField('welcome_new_in_town_role_id', v)}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Role given to recently approved newcomers until staff graduate them."
        />
      </div>

      <div className="space-y-2">
        <div className="flex items-center justify-between gap-2">
          <label htmlFor="cfg-grad-threshold" className="text-sm font-semibold text-ink">
            Messages Needed to Suggest Graduation
          </label>
          <span className="px-2.5 py-0.5 rounded-md font-mono tabular-nums text-xs font-semibold bg-accent-soft text-accent-ink border border-accent-border">
            {pluralize(Number(form.welcome_graduation_threshold) || 0, 'message')}
          </span>
        </div>
        <div className="flex items-center gap-3">
          <input
            type="range"
            min={5}
            max={250}
            step={5}
            value={Math.min(250, Math.max(5, Number(form.welcome_graduation_threshold) || 50))}
            onChange={(e) => updateField('welcome_graduation_threshold', e.target.value)}
            aria-label="Graduation message threshold slider"
            className="flex-1 accent-accent"
          />
          <input
            id="cfg-grad-threshold"
            type="number"
            min={1}
            max={10000}
            value={form.welcome_graduation_threshold}
            onChange={(e) => updateField('welcome_graduation_threshold', e.target.value)}
            className="w-24 rounded-lg bg-card border border-line focus:border-accent px-3 py-1.5 text-sm font-mono tabular-nums text-ink"
          />
        </div>
        <p className="text-xs text-ink-muted">
          Most welcoming communities use 30 to 75 messages. You can still graduate anyone early or wait longer manually.
        </p>
      </div>

      <ChannelPicker
        id="cfg-ww-channel"
        label="Daily Graduation Suggestions Channel"
        value={form.welcome_wagon_report_channel_id}
        onChange={(v) => updateField('welcome_wagon_report_channel_id', v)}
        onFocusField={onFocusStep}
        emptyLabel="Paused (don't post daily suggestions)"
        helperText="Pick the private Welcome Wagon staff channel where daily graduation suggestions should be posted."
      />

      <ChannelPicker
        id="cfg-ww-celeb-channel"
        label="Default Graduation Celebration Channel (Optional)"
        value={form.welcome_celebration_channel_id}
        onChange={(v) => updateField('welcome_celebration_channel_id', v)}
        onFocusField={onFocusStep}
        emptyLabel="Post in the channel where staff run /graduate"
        helperText="Optional public channel where congrats cards post by default when staff celebrate a graduation."
      />
    </div>
  );
}

export function ModerationStepPanel({ form, updateField, onFocusStep }) {
  const { roles, getRole, botConnected, guildId } = useGuildMetadata();
  const toast = useToast();
  const [pickModRole, setPickModRole] = useState('');
  const [notifyUserInput, setNotifyUserInput] = useState('');

  const modRoles = form.flag_moderator_role_ids || [];
  const notifyUsers = form.flag_notify_user_ids || [];

  const addModRole = () => {
    if (!pickModRole || modRoles.includes(pickModRole)) return;
    updateField('flag_moderator_role_ids', [...modRoles, pickModRole]);
    setPickModRole('');
  };

  const removeModRole = (rid) => {
    updateField(
      'flag_moderator_role_ids',
      modRoles.filter((id) => id !== rid)
    );
  };

  const addNotifyUser = () => {
    const cleaned = notifyUserInput.trim();
    if (!/^\d{15,22}$/.test(cleaned)) {
      toast.error('Enter a valid numeric Discord User ID (15 to 22 digits).');
      return;
    }
    if (!notifyUsers.includes(cleaned)) {
      updateField('flag_notify_user_ids', [...notifyUsers, cleaned]);
    }
    setNotifyUserInput('');
  };

  const removeNotifyUser = (uid) => {
    updateField(
      'flag_notify_user_ids',
      notifyUsers.filter((id) => id !== uid)
    );
  };

  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <ChannelPicker
        id="cfg-mod-log"
        label="Moderation Log Channel"
        value={form.mod_log_channel_id}
        onChange={(v) => updateField('mod_log_channel_id', v)}
        onFocusField={onFocusStep}
        emptyLabel="Not assigned (mod-log cards disabled)"
        helperText="Receives tidy audit cards for warnings, timeouts, kicks, bans, locks, manual approvals, and deleted staff notes."
      />

      <ChannelPicker
        id="cfg-flag-alerts"
        label="Channel Flag Alerts Channel"
        value={form.flag_alert_channel_id}
        onChange={(v) => updateField('flag_alert_channel_id', v)}
        onFocusField={onFocusStep}
        emptyLabel="Not assigned (flag alerts disabled)"
        helperText="Receives live Yellow and Red alerts when members or staff flag a channel with /yellow or /red."
      />

      <div className="space-y-2.5">
        <label htmlFor="cfg-mod-roles" className="block text-sm font-semibold text-ink">
          Moderator Roles (Dashboard, Flag Pings &amp; Triage)
        </label>
        <p className="text-xs text-ink-secondary leading-relaxed">
          Server Administrators always have full access. Any approved member can raise /yellow and
          /red safety flags; add Moderator roles here to receive /red pings, resolve /flags, and
          unlock Moderator dashboard tabs.
        </p>
        <div className="flex gap-2">
          <select
            id="cfg-mod-roles"
            value={pickModRole}
            onChange={(e) => setPickModRole(e.target.value)}
            className="flex-1 rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink"
          >
            <option value="">Choose a Moderator role to add...</option>
            {roles
              .filter((r) => !r.managed && !modRoles.includes(r.id))
              .map((r) => (
                <option key={r.id} value={r.id}>
                  @{r.name}
                </option>
              ))}
          </select>
          <button
            type="button"
            disabled={!pickModRole}
            onClick={addModRole}
            className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" aria-hidden="true" />
            Add
          </button>
        </div>
        <div className="flex flex-wrap gap-1.5">
          {modRoles.length === 0 ? (
            <span className="text-xs text-ink-muted">Server Administrators only.</span>
          ) : (
            modRoles.map((rid) => {
              const role = getRole(rid);
              return (
                <span
                  key={rid}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-inset border border-line text-ink"
                >
                  <span
                    className="h-2 w-2 rounded-full shrink-0"
                    style={{ backgroundColor: roleColorHex(role?.color) }}
                  />
                  @{role ? role.name : botConnected ? 'Removed role' : `Role ${rid}`}
                  <button
                    type="button"
                    onClick={() => removeModRole(rid)}
                    className="text-ink-muted hover:text-clay-ink transition-colors"
                    aria-label={`Remove moderator role ${role ? role.name : rid}`}
                  >
                    <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </span>
              );
            })
          )}
        </div>
      </div>

      <div className="space-y-2.5">
        <label htmlFor="cfg-flag-notify-uid" className="block text-sm font-semibold text-ink">
          Direct-Message Flag Alert Recipients (Optional User IDs)
        </label>
        <div className="flex gap-2">
          <input
            id="cfg-flag-notify-uid"
            type="text"
            value={notifyUserInput}
            onChange={(e) => setNotifyUserInput(e.target.value)}
            placeholder="Discord User ID (e.g. 123456789012345678)"
            className="flex-1 rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink font-mono placeholder:text-ink-muted"
          />
          <button
            type="button"
            disabled={!notifyUserInput.trim()}
            onClick={addNotifyUser}
            className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" aria-hidden="true" />
            Add
          </button>
        </div>
        {notifyUsers.length > 0 && (
          <div className="flex flex-wrap gap-1.5">
            {notifyUsers.map((uid) => (
              <span
                key={uid}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs font-mono bg-inset border border-line text-ink"
              >
                {uid}
                <button
                  type="button"
                  onClick={() => removeNotifyUser(uid)}
                  className="text-ink-muted hover:text-clay-ink transition-colors"
                  aria-label={`Remove user ${uid}`}
                >
                  <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              </span>
            ))}
          </div>
        )}
      </div>

      <div className="rounded-xl bg-inset/35 border border-line p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-start gap-2.5 min-w-0 flex-1">
          <ShieldExclamationIcon
            className="h-5 w-5 text-accent-ink shrink-0 mt-0.5"
            aria-hidden="true"
          />
          <div className="min-w-0">
            <p className="text-sm font-semibold text-ink">
              Safety Flag Abuse Controls &amp; Auto-Escalation
            </p>
            <p className="text-xs text-ink-secondary leading-relaxed mt-0.5">
              Configure daily member flag caps, channel velocity auto-escalation, repeat-pattern alerts, and temporary flag restrictions in Flags &amp; Moderation.
            </p>
          </div>
        </div>
        <Link
          to={guildPath(guildId, '/moderation?tab=flag_controls')}
          className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-accent-ink border border-accent-border shrink-0"
        >
          Open Flag Controls
          <ArrowRightIcon className="h-3.5 w-3.5" aria-hidden="true" />
        </Link>
      </div>
    </div>
  );
}

export function LevelingStepPanel({ form, updateField, onFocusStep, onBeforeNavigate }) {
  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <label className="flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-4 cursor-pointer">
        <input
          type="checkbox"
          checked={Boolean(form.level_up_announcements)}
          onChange={(e) => updateField('level_up_announcements', e.target.checked)}
          className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-accent"
        />
        <div>
          <span className="text-sm font-semibold text-ink block">
            Celebrate when members level up
          </span>
          <span className="text-xs text-ink-secondary leading-relaxed">
            Turn this off if you want XP and leaderboards to stay completely quiet in chat.
          </span>
        </div>
      </label>

      {form.level_up_announcements && (
        <ChannelPicker
          id="cfg-level-channel"
          label="Level-Up Celebration Channel (Optional)"
          value={form.level_up_channel_id}
          onChange={(v) => updateField('level_up_channel_id', v)}
          onFocusField={onFocusStep}
          emptyLabel="Post in the same channel where they leveled up"
          helperText="Leave on the default option to celebrate inline, or choose a dedicated #bot-commands or #level-ups channel."
        />
      )}

      <label className="flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-4 cursor-pointer">
        <input
          type="checkbox"
          checked={Boolean(form.tomato_chat_drops_enabled)}
          onChange={(e) => updateField('tomato_chat_drops_enabled', e.target.checked)}
          className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-clay-fill"
        />
        <div>
          <span className="text-sm font-semibold text-ink block">
            Enable random Tomato Game chat drops
          </span>
          <span className="text-xs text-ink-secondary leading-relaxed">
            Occasionally spawn interactive bonus Tomato drops in active channels. Newly added servers
            start with chat drops off until enabled here.
          </span>
        </div>
      </label>

      <BusyAwarenessPanel form={form} updateField={updateField} onFocus={onFocusStep} />

      <SplattedRolePicker
        value={form.tomato_splatted_role_id}
        onChange={(v) => updateField('tomato_splatted_role_id', v)}
        onFocus={onFocusStep}
        onBeforeNavigate={onBeforeNavigate}
      />
    </div>
  );
}

export function SamSkipListStepPanel({ form, updateField, onFocusStep }) {
  const { textChannels, categories, getChannel, botConnected } = useGuildMetadata();
  const [pickChannel, setPickChannel] = useState('');
  const [pickCategory, setPickCategory] = useState('');

  const excludedChs = form.sam_excluded_channel_ids || [];
  const excludedCats = form.sam_excluded_category_ids || [];

  const addChannel = () => {
    if (!pickChannel || excludedChs.includes(pickChannel)) return;
    updateField('sam_excluded_channel_ids', [...excludedChs, pickChannel]);
    setPickChannel('');
  };

  const removeChannel = (id) => {
    updateField(
      'sam_excluded_channel_ids',
      excludedChs.filter((c) => c !== id)
    );
  };

  const addCategory = () => {
    if (!pickCategory || excludedCats.includes(pickCategory)) return;
    updateField('sam_excluded_category_ids', [...excludedCats, pickCategory]);
    setPickCategory('');
  };

  const removeCategory = (id) => {
    updateField(
      'sam_excluded_category_ids',
      excludedCats.filter((c) => c !== id)
    );
  };

  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <div className="rounded-xl bg-inset/35 border border-line p-4 space-y-3">
        <div>
          <p className="text-sm font-semibold text-ink">Automated SAM Digest</p>
          <p className="text-xs text-ink-secondary">
            Post a tidy channel health summary to a staff channel after scheduled SAM checks.
          </p>
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div className="space-y-1.5">
            <label htmlFor="cfg-sam-cadence" className="block text-sm font-semibold text-ink">
              Digest Schedule
            </label>
            <select
              id="cfg-sam-cadence"
              value={form.sam_digest_cadence || 'off'}
              onChange={(e) => updateField('sam_digest_cadence', e.target.value)}
              className="w-full rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink"
            >
              <option value="off">Off (manual only)</option>
              <option value="daily">Daily (every scheduled check)</option>
              <option value="weekly">Weekly (every 7 days)</option>
              <option value="alerts_only">Alerts only (score &lt; 50 or 7d drop &gt;= 15)</option>
            </select>
          </div>
          <ChannelPicker
            id="cfg-sam-digest-ch"
            label="Digest Channel"
            value={form.sam_report_channel_id || ''}
            onChange={(v) => updateField('sam_report_channel_id', v)}
            onFocusField={onFocusStep}
            emptyLabel="Not assigned"
          />
        </div>
      </div>

      <div className="space-y-2.5">
        <label htmlFor="cfg-skip-ch" className="block text-sm font-semibold text-ink">
          Skip Individual Channels
        </label>
        <div className="flex gap-2">
          <select
            id="cfg-skip-ch"
            value={pickChannel}
            onChange={(e) => setPickChannel(e.target.value)}
            className="flex-1 rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink"
          >
            <option value="">Choose a channel to skip...</option>
            {textChannels
              .filter((c) => !excludedChs.includes(c.id))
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
            className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" aria-hidden="true" />
            Skip
          </button>
        </div>
        <div className="flex flex-wrap gap-1.5">
          {excludedChs.length === 0 ? (
            <span className="text-xs text-ink-muted">No individual channels skipped.</span>
          ) : (
            excludedChs.map((cid) => {
              const ch = getChannel(cid);
              return (
                <span
                  key={cid}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-inset border border-line text-ink"
                >
                  #{ch ? ch.name : botConnected ? 'Removed channel' : `Channel ${cid}`}
                  <button
                    type="button"
                    onClick={() => removeChannel(cid)}
                    className="text-ink-muted hover:text-clay-ink transition-colors"
                    aria-label={`Stop skipping ${ch ? ch.name : cid}`}
                  >
                    <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </span>
              );
            })
          )}
        </div>
      </div>

      <div className="space-y-2.5">
        <label htmlFor="cfg-skip-cat" className="block text-sm font-semibold text-ink">
          Skip Whole Categories (e.g. Archives or Staff)
        </label>
        <div className="flex gap-2">
          <select
            id="cfg-skip-cat"
            value={pickCategory}
            onChange={(e) => setPickCategory(e.target.value)}
            className="flex-1 rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink"
          >
            <option value="">Choose a category to skip...</option>
            {categories
              .filter((c) => !excludedCats.includes(c.id))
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
            className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" aria-hidden="true" />
            Skip
          </button>
        </div>
        <div className="flex flex-wrap gap-1.5">
          {excludedCats.length === 0 ? (
            <span className="text-xs text-ink-muted">No categories skipped.</span>
          ) : (
            excludedCats.map((cid) => {
              const cat = getChannel(cid);
              return (
                <span
                  key={cid}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-inset border border-line text-ink"
                >
                  {cat ? cat.name : botConnected ? 'Removed category' : `Category ${cid}`}
                  <button
                    type="button"
                    onClick={() => removeCategory(cid)}
                    className="text-ink-muted hover:text-clay-ink transition-colors"
                    aria-label={`Stop skipping category ${cat ? cat.name : cid}`}
                  >
                    <XMarkIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </span>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
