import React, { useState } from 'react';
import {
  BeakerIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  PaperAirplaneIcon,
  PlusIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { pluralize } from '../../utils/format';
import BusyAwarenessPanel from './BusyAwarenessPanel';
import ChannelPicker from './ChannelPicker';
import SplattedRolePicker from './SplattedRolePicker';
import { PRONOUN_PRESETS } from './setupSteps';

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

  const waitingChannel = getChannel(config?.approval_waiting_room_channel_id);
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
      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          <p className="text-sm font-semibold text-white">Waiting Room Pronoun Panel</p>
          <p className="text-xs text-gray-400 mt-0.5">
            {waitingChannel
              ? `Configured channel: #${waitingChannel.name}`
              : 'Waiting room channel is set in your server .env file.'}
          </p>
          {isDirty && (
            <p className="text-[11px] text-amber-300 mt-1">
              Tip: Save your settings first if you want the posted panel to include your updated format tip.
            </p>
          )}
        </div>
        <button
          type="button"
          disabled={postingPanel || !config?.approval_waiting_room_channel_id}
          onClick={handlePostPanel}
          className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
        >
          <PaperAirplaneIcon className="h-4 w-4" />
          {postingPanel ? 'Posting Panel...' : 'Post Pronoun Panel Now'}
        </button>
      </div>

      <div className="space-y-2.5">
        <p className="text-sm font-medium text-gray-200">Pick a pronoun format style</p>
        <div className="grid grid-cols-1 gap-2">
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
                className={`text-left rounded-lg border px-3.5 py-2.5 transition ${
                  selected
                    ? 'bg-indigo-600/20 border-indigo-500 text-white'
                    : 'bg-gray-900/60 border-gray-700 text-gray-300 hover:border-gray-600'
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm font-medium">{preset.label}</span>
                  {selected && (
                    <CheckCircleIcon className="h-4 w-4 text-indigo-400 shrink-0" />
                  )}
                </div>
                <p className="text-xs text-gray-400 mt-0.5">Example: {preset.example}</p>
              </button>
            );
          })}
        </div>
        <p className="text-xs text-gray-400">
          Multiple pronoun sets (like <code className="text-gray-300">Alex (she/her, they/them)</code>,{' '}
          <code className="text-gray-300">Sam (he/him &amp; they/them)</code>, or{' '}
          <code className="text-gray-300">Riley (she/her) (they/them)</code>) as well as{' '}
          <code className="text-gray-300">(any)</code> and{' '}
          <code className="text-gray-300">(none)</code> are automatically recognized as compliant.
        </p>
      </div>

      <div className="space-y-1.5">
        <label htmlFor="cfg-format-hint" className="block text-sm font-medium text-gray-200">
          Friendly Format Tip Shown to New Members
        </label>
        <input
          id="cfg-format-hint"
          type="text"
          maxLength={140}
          value={form.pronoun_format_hint}
          onChange={(e) => updateField('pronoun_format_hint', e.target.value)}
          placeholder="Name (pronoun/pronoun) or Name (she/her, they/them)"
          className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
        />
        <p className="text-xs text-gray-400">
          Shown directly on the waiting room card and inside the custom pronoun modal.
        </p>
      </div>

      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <p className="text-sm font-semibold text-white">Test Pattern Before Saving</p>
            <p className="text-xs text-gray-400">
              Try a sample nickname or test against every approved member currently in the server.
            </p>
          </div>
          <button
            type="button"
            onClick={() => setShowAdvancedRegex((v) => !v)}
            className="text-xs text-indigo-300 hover:text-indigo-200 font-medium"
          >
            {showAdvancedRegex ? 'Hide advanced pattern' : 'Customize pattern'}
          </button>
        </div>

        {showAdvancedRegex && (
          <div className="space-y-1">
            <label htmlFor="cfg-regex" className="block text-xs font-medium text-gray-300">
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
              className="w-full rounded-lg bg-gray-950 border border-gray-700 px-3 py-2 text-xs font-mono text-indigo-200"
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
            className="flex-1 min-w-[200px] rounded-lg bg-gray-800 border border-gray-700 px-3 py-2 text-sm text-white"
          />
          <button
            type="button"
            disabled={testing}
            onClick={handleTestRegex}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-50"
          >
            <BeakerIcon className="h-4 w-4" />
            {testing ? 'Checking Members...' : 'Test Against Real Members'}
          </button>
        </div>

        {testResult && (
          <div
            className={`rounded-lg border p-3 text-xs space-y-2 ${
              !testResult.valid
                ? 'bg-red-950/60 border-red-700 text-red-200'
                : testResult.guild_would_fail_count > 0
                  ? 'bg-amber-950/50 border-amber-600 text-amber-100'
                  : 'bg-emerald-950/50 border-emerald-700 text-emerald-100'
            }`}
          >
            {!testResult.valid ? (
              <p className="font-medium">Pattern error: {testResult.error}</p>
            ) : (
              <>
                <div className="flex items-center gap-2 font-semibold">
                  {testResult.guild_would_fail_count > 0 ? (
                    <ExclamationTriangleIcon className="h-4 w-4 text-amber-400 shrink-0" />
                  ) : (
                    <CheckCircleIcon className="h-4 w-4 text-emerald-400 shrink-0" />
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
                        className={`px-2 py-0.5 rounded text-[11px] border ${
                          sr.matches
                            ? 'bg-emerald-950/60 border-emerald-700 text-emerald-200'
                            : 'bg-red-950/60 border-red-700 text-red-200'
                        }`}
                      >
                        {sr.matches ? '✓' : '✗'} {sr.input}
                      </span>
                    ))}
                  </div>
                )}
                {testResult.sample_failing_members?.length > 0 && (
                  <p className="text-amber-200/90">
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
      <div className="space-y-2">
        <div className="flex items-center justify-between">
          <label htmlFor="cfg-grad-threshold" className="text-sm font-medium text-gray-200">
            Messages Needed to Suggest Graduation
          </label>
          <span className="px-2.5 py-0.5 rounded-full text-xs font-semibold bg-indigo-900/70 text-indigo-200 border border-indigo-600/60">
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
            className="flex-1 accent-indigo-500"
          />
          <input
            id="cfg-grad-threshold"
            type="number"
            min={1}
            max={10000}
            value={form.welcome_graduation_threshold}
            onChange={(e) => updateField('welcome_graduation_threshold', e.target.value)}
            className="w-24 rounded-lg bg-gray-900 border border-gray-700 px-3 py-1.5 text-sm text-white"
          />
        </div>
        <p className="text-xs text-gray-400">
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
        helperText="Receives live Yellow and Red alerts when staff flag a heated channel with /yellow or /red."
      />
    </div>
  );
}

export function LevelingStepPanel({ form, updateField, onFocusStep }) {
  return (
    <div className="space-y-5" onFocus={onFocusStep}>
      <label className="flex items-start gap-3 rounded-xl bg-gray-900/70 border border-gray-700 p-4 cursor-pointer">
        <input
          type="checkbox"
          checked={Boolean(form.level_up_announcements)}
          onChange={(e) => updateField('level_up_announcements', e.target.checked)}
          className="mt-1 h-4 w-4 rounded border-gray-600 bg-gray-800 accent-indigo-500"
        />
        <div>
          <span className="text-sm font-semibold text-white block">
            Celebrate when members level up
          </span>
          <span className="text-xs text-gray-400">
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

      <BusyAwarenessPanel form={form} updateField={updateField} onFocus={onFocusStep} />

      <SplattedRolePicker
        value={form.tomato_splatted_role_id}
        onChange={(v) => updateField('tomato_splatted_role_id', v)}
        onFocus={onFocusStep}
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
      <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3">
        <div>
          <p className="text-sm font-semibold text-white">Automated SAM Digest</p>
          <p className="text-xs text-gray-400">
            Post a tidy channel health summary to a staff channel after scheduled SAM checks.
          </p>
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          <div className="space-y-1">
            <label htmlFor="cfg-sam-cadence" className="block text-xs font-medium text-gray-300">
              Digest Schedule
            </label>
            <select
              id="cfg-sam-cadence"
              value={form.sam_digest_cadence || 'off'}
              onChange={(e) => updateField('sam_digest_cadence', e.target.value)}
              className="w-full rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
        <label htmlFor="cfg-skip-ch" className="block text-sm font-medium text-gray-200">
          Skip Individual Channels
        </label>
        <div className="flex gap-2">
          <select
            id="cfg-skip-ch"
            value={pickChannel}
            onChange={(e) => setPickChannel(e.target.value)}
            className="flex-1 rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
            className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" />
            Skip
          </button>
        </div>
        <div className="flex flex-wrap gap-1.5">
          {excludedChs.length === 0 ? (
            <span className="text-xs text-gray-500">No individual channels skipped.</span>
          ) : (
            excludedChs.map((cid) => {
              const ch = getChannel(cid);
              return (
                <span
                  key={cid}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200"
                >
                  #{ch ? ch.name : botConnected ? 'Removed channel' : `Channel ${cid}`}
                  <button
                    type="button"
                    onClick={() => removeChannel(cid)}
                    className="text-gray-400 hover:text-red-300"
                    aria-label={`Stop skipping ${ch ? ch.name : cid}`}
                  >
                    <XMarkIcon className="h-3.5 w-3.5" />
                  </button>
                </span>
              );
            })
          )}
        </div>
      </div>

      <div className="space-y-2.5">
        <label htmlFor="cfg-skip-cat" className="block text-sm font-medium text-gray-200">
          Skip Whole Categories (e.g. Archives or Staff)
        </label>
        <div className="flex gap-2">
          <select
            id="cfg-skip-cat"
            value={pickCategory}
            onChange={(e) => setPickCategory(e.target.value)}
            className="flex-1 rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
            className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40"
          >
            <PlusIcon className="h-4 w-4" />
            Skip
          </button>
        </div>
        <div className="flex flex-wrap gap-1.5">
          {excludedCats.length === 0 ? (
            <span className="text-xs text-gray-500">No categories skipped.</span>
          ) : (
            excludedCats.map((cid) => {
              const cat = getChannel(cid);
              return (
                <span
                  key={cid}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200"
                >
                  {cat ? cat.name : botConnected ? 'Removed category' : `Category ${cid}`}
                  <button
                    type="button"
                    onClick={() => removeCategory(cid)}
                    className="text-gray-400 hover:text-red-300"
                    aria-label={`Stop skipping category ${cat ? cat.name : cid}`}
                  >
                    <XMarkIcon className="h-3.5 w-3.5" />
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
