import React, { useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowRightIcon,
  BeakerIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  PaperAirplaneIcon,
  ShieldExclamationIcon,
} from '@heroicons/react/24/outline';
import { guildPath, testPronounRegex } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { pluralize, resolveServerLabels } from '../../utils/format';
import { CategoryPicker, ChannelPicker, MemberPicker, RolePicker } from '../pickers';
import BusyAwarenessPanel from './BusyAwarenessPanel';
import ExistingMemberSafetyCard from './ExistingMemberSafetyCard';
import SplattedRolePicker from './SplattedRolePicker';
import { extractSuggestion } from './discoveryUtils';
import { PRONOUN_PRESETS } from './setupSteps';
import { isStagedSyntheticId } from '../rehearsal/rehearsalUtils';

function buildProvisionContext(form) {
  return {
    staff_role_ids: Array.isArray(form?.flag_moderator_role_ids)
      ? form.flag_moderator_role_ids
      : [],
    unapproved_role_id: form?.approval_unapproved_role_id || null,
    member_role_id: form?.approval_member_role_id || null,
  };
}

export function OnboardingStepPanel({
  form,
  isDirty,
  updateField,
  sampleNick,
  onSampleNickChange,
  onFocusStep,
  discovery = null,
  humanMembers = 0,
  onSaveAndPostPanel,
  onGrandfathered,
}) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const [showAdvancedRegex, setShowAdvancedRegex] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState(null);
  const [postingPanel, setPostingPanel] = useState(false);

  const suggestions = discovery?.suggestions || null;
  const waitingRoomSug = useMemo(
    () => extractSuggestion(suggestions, 'approval_waiting_room_channel_id'),
    [suggestions]
  );
  const unapprovedSug = useMemo(
    () => extractSuggestion(suggestions, 'approval_unapproved_role_id'),
    [suggestions]
  );
  const memberRoleSug = useMemo(
    () => extractSuggestion(suggestions, 'approval_member_role_id'),
    [suggestions]
  );

  const provisionContext = useMemo(() => buildProvisionContext(form), [form]);
  const labels = useMemo(
    () => resolveServerLabels({ guildMeta, config: form }),
    [guildMeta, form]
  );

  const waitingChannelId = form.approval_waiting_room_channel_id ?? '';
  const waitingChannel = guildMeta.getChannel(waitingChannelId);
  const stagePanel = guildMeta.rehearsalMode || isStagedSyntheticId(waitingChannelId);
  const roleCollision = Boolean(
    form.approval_unapproved_role_id &&
      form.approval_member_role_id &&
      form.approval_unapproved_role_id === form.approval_member_role_id
  );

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
      const res = await testPronounRegex(
        {
          pattern: form.pronoun_regex,
          sample_nicknames: samples,
          dry_run_guild: true,
          candidate_member_role_id:
            form.approval_member_role_id && !isStagedSyntheticId(form.approval_member_role_id)
              ? form.approval_member_role_id
              : null,
          scope: 'member_role',
        },
        guildMeta.guildId
      );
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
    if (!onSaveAndPostPanel) return;
    try {
      setPostingPanel(true);
      await onSaveAndPostPanel();
    } finally {
      setPostingPanel(false);
    }
  };

  const showSafetyGate = Boolean(
    form.approval_enabled && (humanMembers > 0 || form.onboarding_mode === 'existing_server')
  );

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
            Opt-in module. When enabled, newcomers are greeted in your waiting room until their
            nickname includes pronouns, then automatically granted @{labels.memberRole}.
          </span>
        </div>
      </label>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
        <div className="md:col-span-2">
          <ChannelPicker
            id="cfg-waiting-room-channel"
            label="Waiting Room Channel"
            kind="text"
            requiredPermissions={['view', 'send', 'embed_links']}
            preset="waiting_room"
            provisionContext={provisionContext}
            value={form.approval_waiting_room_channel_id}
            onChange={(v) => updateField('approval_waiting_room_channel_id', v)}
            suggestedId={waitingRoomSug?.id || null}
            suggestedReason={waitingRoomSug?.reason || ''}
            onFocusField={onFocusStep}
            emptyLabel="Not assigned"
            helperText="Channel where new joins are greeted and the pronoun picker card is posted."
          />
        </div>
        <RolePicker
          id="cfg-unapproved-role"
          label="Waiting Room / Unapproved Role"
          mustBeManageable
          preset="approval_unapproved"
          value={form.approval_unapproved_role_id}
          onChange={(v) => updateField('approval_unapproved_role_id', v)}
          suggestedId={unapprovedSug?.id || null}
          suggestedReason={unapprovedSug?.reason || ''}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Assigned to newcomers while they wait to set pronouns."
        />
        <RolePicker
          id="cfg-member-role"
          label="Approved Member Role"
          mustBeManageable
          preset="approval_member"
          value={form.approval_member_role_id}
          onChange={(v) => updateField('approval_member_role_id', v)}
          suggestedId={memberRoleSug?.id || null}
          suggestedReason={memberRoleSug?.reason || ''}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Granted automatically once a newcomer sets valid pronouns."
        />
      </div>

      {roleCollision && (
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-xs text-clay-ink flex items-start gap-2"
        >
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <span>
            The Waiting Room role and Approved Member role cannot be the same Discord role. Pick two
            distinct roles (or let the bot create one inline).
          </span>
        </div>
      )}

      {showSafetyGate && (
        <ExistingMemberSafetyCard
          form={form}
          updateField={updateField}
          discovery={discovery}
          humanMembers={humanMembers}
          onGrandfathered={onGrandfathered}
        />
      )}

      <div className="rounded-xl bg-inset/35 border border-line p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          <p className="text-sm font-semibold text-ink">Waiting Room Pronoun Panel</p>
          <p className="text-xs text-ink-secondary mt-0.5">
            {waitingChannel
              ? `Target channel: #${waitingChannel.name}`
              : 'Pick or create a Waiting Room channel above to post the interactive pronoun panel.'}
          </p>
          {isDirty && waitingChannelId && (
            <p className="text-[11px] font-medium text-ochre-ink mt-1">
              {stagePanel
                ? 'This saves your settings and adds the panel to the plan. Nothing is posted to Discord yet.'
                : 'This saves your settings and immediately posts the panel in Discord.'}
            </p>
          )}
        </div>
        <button
          type="button"
          disabled={postingPanel || !waitingChannelId || roleCollision}
          onClick={handlePostPanel}
          className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
        >
          <PaperAirplaneIcon className="h-4 w-4" aria-hidden="true" />
          {postingPanel
            ? stagePanel ? 'Staging Panel...' : 'Posting Panel...'
            : stagePanel
              ? isDirty ? 'Save & Stage Pronoun Panel' : 'Stage Pronoun Panel'
              : isDirty ? 'Save & Post Pronoun Panel' : 'Post Pronoun Panel Now'}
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
              Try a sample nickname or dry-run against members holding @{labels.memberRole}.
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

export function WelcomeWagonStepPanel({ form, updateField, onFocusStep, discovery = null }) {
  const guildMeta = useGuildMetadata();
  const suggestions = discovery?.suggestions || null;
  const wwRoleSug = useMemo(
    () => extractSuggestion(suggestions, 'welcome_wagon_role_id'),
    [suggestions]
  );
  const newcomerRoleSug = useMemo(
    () => extractSuggestion(suggestions, 'welcome_new_in_town_role_id'),
    [suggestions]
  );
  const reportChSug = useMemo(
    () => extractSuggestion(suggestions, 'welcome_wagon_report_channel_id'),
    [suggestions]
  );
  const celebChSug = useMemo(
    () => extractSuggestion(suggestions, 'welcome_celebration_channel_id'),
    [suggestions]
  );

  const provisionContext = useMemo(() => buildProvisionContext(form), [form]);
  const labels = useMemo(
    () => resolveServerLabels({ guildMeta, config: form }),
    [guildMeta, form]
  );

  const roleCollision = Boolean(
    form.welcome_wagon_role_id &&
      form.welcome_new_in_town_role_id &&
      form.welcome_wagon_role_id === form.welcome_new_in_town_role_id
  );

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
            Enable Welcome Team &amp; Newcomer Graduations
          </span>
          <span className="text-xs text-ink-secondary leading-relaxed">
            Opt-in module. Tracks message milestones for members holding @{labels.newcomerRole} and
            powers daily graduation suggestions for @{labels.welcomeTeamRole}.
          </span>
        </div>
      </label>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
        <RolePicker
          id="cfg-ww-role"
          label="Welcome Team Staff Role"
          preset="welcome_wagon"
          value={form.welcome_wagon_role_id}
          onChange={(v) => updateField('welcome_wagon_role_id', v)}
          suggestedId={wwRoleSug?.id || null}
          suggestedReason={wwRoleSug?.reason || ''}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Members with this role can manage newcomer graduations in Discord and this dashboard."
        />
        <RolePicker
          id="cfg-nit-role"
          label="Newcomer Role"
          mustBeManageable
          preset="welcome_new_in_town"
          value={form.welcome_new_in_town_role_id}
          onChange={(v) => updateField('welcome_new_in_town_role_id', v)}
          suggestedId={newcomerRoleSug?.id || null}
          suggestedReason={newcomerRoleSug?.reason || ''}
          onFocusField={onFocusStep}
          emptyLabel="Not assigned"
          helperText="Temporary role given to newly approved members until welcome staff graduate them."
        />
      </div>

      {roleCollision && (
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border px-4 py-3 text-xs text-clay-ink flex items-start gap-2"
        >
          <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
          <span>
            The Welcome Team role and Newcomer role cannot be the same Discord role. Pick two
            distinct roles.
          </span>
        </div>
      )}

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
        kind="text"
        requiredPermissions={['view', 'send']}
        preset="welcome_report"
        provisionContext={provisionContext}
        value={form.welcome_wagon_report_channel_id}
        onChange={(v) => updateField('welcome_wagon_report_channel_id', v)}
        suggestedId={reportChSug?.id || null}
        suggestedReason={reportChSug?.reason || ''}
        onFocusField={onFocusStep}
        emptyLabel="Paused (do not post daily suggestions)"
        helperText="Pick the private welcome-helper channel where daily graduation suggestions should be posted."
      />

      <ChannelPicker
        id="cfg-ww-celeb-channel"
        label="Default Graduation Celebration Channel (Optional)"
        kind="text"
        requiredPermissions={['view', 'send']}
        preset="welcome_celebration"
        provisionContext={provisionContext}
        value={form.welcome_celebration_channel_id}
        onChange={(v) => updateField('welcome_celebration_channel_id', v)}
        suggestedId={celebChSug?.id || null}
        suggestedReason={celebChSug?.reason || ''}
        onFocusField={onFocusStep}
        emptyLabel="Post in the channel where staff run /graduate"
        helperText="Optional public channel where congrats cards post by default when staff celebrate a graduation."
      />
    </div>
  );
}

export function ModerationStepPanel({ form, updateField, onFocusStep, discovery = null }) {
  const { guildId } = useGuildMetadata();
  const suggestions = discovery?.suggestions || null;

  const modLogSug = useMemo(
    () => extractSuggestion(suggestions, 'mod_log_channel_id'),
    [suggestions]
  );
  const flagAlertSug = useMemo(
    () => extractSuggestion(suggestions, 'flag_alert_channel_id'),
    [suggestions]
  );
  const modRolesSug = useMemo(
    () => extractSuggestion(suggestions, 'flag_moderator_role_ids'),
    [suggestions]
  );
  const restrictedSug = useMemo(
    () => extractSuggestion(suggestions, 'restricted_role_ids'),
    [suggestions]
  );

  const provisionContext = useMemo(() => buildProvisionContext(form), [form]);

  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <ChannelPicker
        id="cfg-mod-log"
        label="Moderation Log Channel"
        kind="text"
        requiredPermissions={['view', 'send', 'embed_links']}
        preset="mod_log"
        provisionContext={provisionContext}
        value={form.mod_log_channel_id}
        onChange={(v) => updateField('mod_log_channel_id', v)}
        suggestedId={modLogSug?.id || null}
        suggestedReason={modLogSug?.reason || ''}
        onFocusField={onFocusStep}
        emptyLabel="Not assigned (mod-log cards disabled)"
        helperText="Receives tidy audit cards for warnings, timeouts, kicks, bans, locks, manual approvals, and deleted staff notes."
      />

      <ChannelPicker
        id="cfg-flag-alerts"
        label="Channel Flag Alerts Channel"
        kind="text"
        requiredPermissions={['view', 'send', 'embed_links']}
        preset="flag_alert"
        provisionContext={provisionContext}
        value={form.flag_alert_channel_id}
        onChange={(v) => updateField('flag_alert_channel_id', v)}
        suggestedId={flagAlertSug?.id || null}
        suggestedReason={flagAlertSug?.reason || ''}
        onFocusField={onFocusStep}
        emptyLabel="Not assigned (flag alerts disabled)"
        helperText="Receives live Yellow and Red alerts when members or staff flag a channel with /yellow or /red."
      />

      <RolePicker
        id="cfg-mod-roles"
        label="Moderator Roles (Dashboard, Flag Pings & Triage)"
        multiple
        filterMode="staff"
        preset="flag_moderator"
        value={form.flag_moderator_role_ids || []}
        onChange={(ids) => updateField('flag_moderator_role_ids', ids)}
        suggestedId={modRolesSug?.id || null}
        suggestedReason={modRolesSug?.reason || ''}
        placeholder="Search or create Moderator roles..."
        onFocusField={onFocusStep}
        helperText="Server Administrators always have full access. Add Moderator roles here to receive /red pings, resolve /flags, and unlock Moderator dashboard tabs."
      />

      <RolePicker
        id="cfg-restricted-roles"
        label="Restricted / Mute / Quarantine Roles (Optional)"
        multiple
        preset={{
          purpose: 'custom',
          name: 'Restricted',
          color: 0x64748b,
          description: 'Restriction or quarantine role excluded from auto-approval.',
        }}
        value={form.restricted_role_ids || []}
        onChange={(ids) => updateField('restricted_role_ids', ids)}
        suggestedId={restrictedSug?.id || null}
        suggestedReason={restrictedSug?.reason || ''}
        placeholder="Search mute, timeout, or quarantine roles..."
        onFocusField={onFocusStep}
        helperText="Members holding any role listed here are excluded from automatic waiting-room approval and treated as restricted. Replaces fragile role-name guessing."
      />

      <MemberPicker
        id="cfg-flag-notify-users"
        label="Direct-Message Flag Alert Recipients (Optional Staff)"
        multiple
        value={form.flag_notify_user_ids || []}
        onChange={(ids) => updateField('flag_notify_user_ids', ids)}
        placeholder="Search staff by name, @username, or Discord User ID..."
        onFocusField={onFocusStep}
        helperText="Selected staff members also receive a direct message when a channel flag is raised."
      />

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

export function LevelingStepPanel({
  form,
  updateField,
  onFocusStep,
  onBeforeNavigate,
  discovery = null,
}) {
  const suggestions = discovery?.suggestions || null;
  const levelUpSug = useMemo(
    () => extractSuggestion(suggestions, 'level_up_channel_id'),
    [suggestions]
  );
  const splattedSug = useMemo(
    () => extractSuggestion(suggestions, 'tomato_splatted_role_id'),
    [suggestions]
  );
  const provisionContext = useMemo(() => buildProvisionContext(form), [form]);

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
          kind="text"
          requiredPermissions={['view', 'send']}
          preset="level_up"
          provisionContext={provisionContext}
          value={form.level_up_channel_id}
          onChange={(v) => updateField('level_up_channel_id', v)}
          suggestedId={levelUpSug?.id || null}
          suggestedReason={levelUpSug?.reason || ''}
          onFocusField={onFocusStep}
          emptyLabel="Post in the same channel where they leveled up"
          helperText="Leave on the default option to celebrate inline, or pick or create a dedicated level-ups channel."
        />
      )}

      <div className="rounded-xl border border-line bg-card divide-y divide-line overflow-hidden">
        <label className="flex items-start gap-3 p-4 cursor-pointer bg-inset/30">
          <input
            type="checkbox"
            checked={Boolean(form.tomato_enabled)}
            onChange={(e) => updateField('tomato_enabled', e.target.checked)}
            className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-clay-fill"
          />
          <div>
            <span className="text-sm font-semibold text-ink block">
              Enable Tomato Game (Opt-In)
            </span>
            <span className="text-xs text-ink-secondary leading-relaxed">
              Allows members to play /tomato, /basil, and /caprese in this server. Newly connected
              servers start with the Tomato Game turned off until you opt in.
            </span>
          </div>
        </label>

        {form.tomato_enabled && (
          <div className="p-4 space-y-4">
            <label className="flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-3.5 cursor-pointer">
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
                  Occasionally spawn interactive bonus Tomato drops in active channels.
                </span>
              </div>
            </label>

            <SplattedRolePicker
              value={form.tomato_splatted_role_id}
              onChange={(v) => updateField('tomato_splatted_role_id', v)}
              suggestedId={splattedSug?.id || null}
              suggestedReason={splattedSug?.reason || ''}
              onFocus={onFocusStep}
              onBeforeNavigate={onBeforeNavigate}
            />
          </div>
        )}
      </div>

      <BusyAwarenessPanel form={form} updateField={updateField} onFocus={onFocusStep} />
    </div>
  );
}

export function SamSkipListStepPanel({ form, updateField, onFocusStep, discovery = null }) {
  const suggestions = discovery?.suggestions || null;
  const samDigestSug = useMemo(
    () => extractSuggestion(suggestions, 'sam_report_channel_id'),
    [suggestions]
  );
  const provisionContext = useMemo(() => buildProvisionContext(form), [form]);

  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <label className="flex items-start gap-3 rounded-xl bg-inset/35 border border-line p-4 cursor-pointer">
        <input
          type="checkbox"
          checked={Boolean(form.sam_enabled)}
          onChange={(e) => updateField('sam_enabled', e.target.checked)}
          className="mt-1 h-4 w-4 rounded border-line-strong bg-card accent-accent"
        />
        <div>
          <span className="text-sm font-semibold text-ink block">
            Enable Channel Health (SAM) Daily Appraisals
          </span>
          <span className="text-xs text-ink-secondary leading-relaxed">
            Opt-in module. Periodically evaluates non-excluded text channels for topics, pins,
            naming, and activity. Newly added servers stay quiet until enabled here.
          </span>
        </div>
      </label>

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
            kind="text"
            requiredPermissions={['view', 'send']}
            preset="sam_digest"
            provisionContext={provisionContext}
            value={form.sam_report_channel_id || ''}
            onChange={(v) => updateField('sam_report_channel_id', v)}
            suggestedId={samDigestSug?.id || null}
            suggestedReason={samDigestSug?.reason || ''}
            onFocusField={onFocusStep}
            emptyLabel="Not assigned"
          />
        </div>
      </div>

      <ChannelPicker
        id="cfg-skip-ch"
        label="Skip Individual Channels"
        multiple
        kind="text"
        requiredPermissions={['view']}
        allowCreate={false}
        value={form.sam_excluded_channel_ids || []}
        onChange={(ids) => updateField('sam_excluded_channel_ids', ids)}
        placeholder="Search channels to exclude from health scoring..."
        onFocusField={onFocusStep}
        helperText="Excluded channels stay untouched in Discord and are simply omitted from Channel Health scores."
      />

      <CategoryPicker
        id="cfg-skip-cat"
        label="Skip Whole Categories (e.g. Archives or Staff)"
        multiple
        allowCreate={false}
        value={form.sam_excluded_category_ids || []}
        onChange={(ids) => updateField('sam_excluded_category_ids', ids)}
        placeholder="Search categories to exclude from health scoring..."
        onFocusField={onFocusStep}
        helperText="Every channel inside a skipped category is excluded from daily SAM appraisals."
      />
    </div>
  );
}
