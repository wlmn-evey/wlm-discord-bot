import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  ArrowLeftIcon,
  ArrowRightIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  ListBulletIcon,
  Squares2X2Icon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuilds } from '../context/GuildContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { usePreferences } from '../context/PreferencesContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import BotIdentityCard from '../components/setup/BotIdentityCard';
import DiscordPreviewCard from '../components/setup/DiscordPreviewCard';
import AdminOpsPanel from '../components/setup/AdminOpsPanel';
import {
  LevelingStepPanel,
  ModerationStepPanel,
  OnboardingStepPanel,
  SamSkipListStepPanel,
  WelcomeWagonStepPanel,
} from '../components/setup/SetupStepPanels';
import { SETUP_STEPS, evaluateStepReadiness } from '../components/setup/setupSteps';
import TimeDisplay from '../components/TimeDisplay';

function formFromConfig(cfg) {
  return {
    approval_enabled: Boolean(cfg.approval_enabled),
    approval_waiting_room_channel_id: cfg.approval_waiting_room_channel_id || '',
    approval_unapproved_role_id: cfg.approval_unapproved_role_id || '',
    approval_member_role_id: cfg.approval_member_role_id || '',
    welcome_wagon_enabled: Boolean(cfg.welcome_wagon_enabled),
    welcome_wagon_role_id: cfg.welcome_wagon_role_id || '',
    welcome_new_in_town_role_id: cfg.welcome_new_in_town_role_id || '',
    flag_moderator_role_ids: cfg.flag_moderator_role_ids || [],
    flag_notify_user_ids: cfg.flag_notify_user_ids || [],
    welcome_graduation_threshold: String(cfg.welcome_graduation_threshold ?? 50),
    welcome_wagon_report_channel_id: cfg.welcome_wagon_report_channel_id || '',
    welcome_celebration_channel_id: cfg.welcome_celebration_channel_id || '',
    pronoun_regex: cfg.pronoun_regex || '',
    pronoun_format_hint: cfg.pronoun_format_hint || '',
    mod_log_channel_id: cfg.mod_log_channel_id || '',
    flag_alert_channel_id: cfg.flag_alert_channel_id || '',
    level_up_channel_id: cfg.level_up_channel_id || '',
    level_up_announcements: Boolean(cfg.level_up_announcements),
    level_up_overflow_only: Boolean(cfg.level_up_overflow_only),
    sam_excluded_channel_ids: cfg.sam_excluded_channel_ids || [],
    sam_excluded_category_ids: cfg.sam_excluded_category_ids || [],
    sam_report_channel_id: cfg.sam_report_channel_id || '',
    sam_digest_cadence: cfg.sam_digest_cadence || 'off',
    tomato_splatted_role_id: cfg.tomato_splatted_role_disabled
      ? '__disabled__'
      : cfg.tomato_splatted_role_id || 'auto',
    tomato_chat_drops_enabled: Boolean(cfg.tomato_chat_drops_enabled),
    busy_mode: cfg.busy_mode || 'balanced',
    busy_exempt_channel_ids: cfg.busy_exempt_channel_ids || [],
    busy_exempt_category_ids: cfg.busy_exempt_category_ids || [],
  };
}

function Configuration({ user, onDirtyChange, onBeforeNavigate }) {
  const toast = useToast();
  const { refreshGuilds } = useGuilds();
  const guildMeta = useGuildMetadata();
  const { isCalmMotion } = usePreferences();
  const [searchParams] = useSearchParams();

  const [config, setConfig] = useState(null);
  const [form, setForm] = useState(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(null);

  const urlStep = searchParams.get('step');
  const [activeStepId, setActiveStepId] = useState(() =>
    SETUP_STEPS.some((s) => s.id === urlStep) ? urlStep : 'onboarding'
  );
  const [showAllSettings, setShowAllSettings] = useState(false);
  const [sampleNick, setSampleNick] = useState('Alex (she/her)');
  const [botNamePreview, setBotNamePreview] = useState('');
  const configGuard = useAbortableRequest();

  useEffect(() => {
    if (urlStep && SETUP_STEPS.some((s) => s.id === urlStep)) {
      setActiveStepId(urlStep);
    }
  }, [urlStep]);

  const loadConfig = useCallback(async () => {
    const { signal, isCurrent } = configGuard.begin();
    try {
      setLoading(true);
      setError(null);
      const data = await apiFetch('/api/config', { signal });
      if (!isCurrent()) return;
      setConfig(data);
      setForm(formFromConfig(data));
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setError(err.message);
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [configGuard]);

  useEffect(() => {
    loadConfig();
  }, [loadConfig]);

  const initialFormJson = useMemo(() => (config ? JSON.stringify(formFromConfig(config)) : ''), [config]);
  const isDirty = Boolean(form && initialFormJson && JSON.stringify(form) !== initialFormJson);

  useEffect(() => {
    onDirtyChange?.(isDirty);
    return () => onDirtyChange?.(false);
  }, [isDirty, onDirtyChange]);

  useEffect(() => {
    if (!isDirty) return undefined;
    const onBeforeUnload = (e) => {
      e.preventDefault();
      e.returnValue = '';
    };
    window.addEventListener('beforeunload', onBeforeUnload);
    return () => window.removeEventListener('beforeunload', onBeforeUnload);
  }, [isDirty]);

  const updateField = (key, value) => {
    setForm((prev) => ({ ...prev, [key]: value }));
  };

  const handleReset = () => {
    if (config) {
      setForm(formFromConfig(config));
      toast.info('Reverted unsaved changes.');
    }
  };

  const handleSave = async () => {
    if (!form) return;
    const thresholdNum = Number(form.welcome_graduation_threshold);
    if (!Number.isInteger(thresholdNum) || thresholdNum < 1 || thresholdNum > 10000) {
      toast.error('Graduation message goal must be a whole number between 1 and 10,000.');
      setActiveStepId('welcome');
      return;
    }
    try {
      setSaving(true);
      const payload = {
        approval_enabled: Boolean(form.approval_enabled),
        approval_waiting_room_channel_id: form.approval_waiting_room_channel_id || null,
        approval_unapproved_role_id: form.approval_unapproved_role_id || null,
        approval_member_role_id: form.approval_member_role_id || null,
        welcome_wagon_enabled: Boolean(form.welcome_wagon_enabled),
        welcome_wagon_role_id: form.welcome_wagon_role_id || null,
        welcome_new_in_town_role_id: form.welcome_new_in_town_role_id || null,
        flag_moderator_role_ids: form.flag_moderator_role_ids || [],
        flag_notify_user_ids: form.flag_notify_user_ids || [],
        welcome_graduation_threshold: thresholdNum,
        welcome_wagon_report_channel_id: form.welcome_wagon_report_channel_id || null,
        welcome_celebration_channel_id: form.welcome_celebration_channel_id || null,
        pronoun_regex: form.pronoun_regex,
        pronoun_format_hint: form.pronoun_format_hint.trim() || null,
        mod_log_channel_id: form.mod_log_channel_id || null,
        flag_alert_channel_id: form.flag_alert_channel_id || null,
        level_up_channel_id: form.level_up_channel_id || null,
        level_up_announcements: Boolean(form.level_up_announcements),
        level_up_overflow_only: Boolean(form.level_up_overflow_only),
        sam_excluded_channel_ids: form.sam_excluded_channel_ids,
        sam_excluded_category_ids: form.sam_excluded_category_ids,
        sam_report_channel_id: form.sam_report_channel_id || null,
        sam_digest_cadence: form.sam_digest_cadence || 'off',
        tomato_splatted_role_id:
          form.tomato_splatted_role_id === '__disabled__'
            ? null
            : form.tomato_splatted_role_id || 'auto',
        tomato_chat_drops_enabled: Boolean(form.tomato_chat_drops_enabled),
        busy_mode: form.busy_mode || 'balanced',
        busy_exempt_channel_ids: form.busy_exempt_channel_ids || [],
        busy_exempt_category_ids: form.busy_exempt_category_ids || [],
      };
      const updated = await apiFetch('/api/config', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setConfig(updated);
      setForm(formFromConfig(updated));
      refreshGuilds();
      toast.success('Settings saved! Changes are live in Discord right away.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSaving(false);
    }
  };

  const stepIndex = SETUP_STEPS.findIndex((s) => s.id === activeStepId);
  const currentStep = SETUP_STEPS[stepIndex] || SETUP_STEPS[0];

  const renderStepBody = (stepId) => {
    const focus = () => setActiveStepId(stepId);
    if (stepId === 'onboarding') {
      return (
        <OnboardingStepPanel
          form={form}
          config={config}
          isDirty={isDirty}
          updateField={updateField}
          sampleNick={sampleNick}
          onSampleNickChange={setSampleNick}
          onFocusStep={focus}
        />
      );
    }
    if (stepId === 'welcome') {
      return <WelcomeWagonStepPanel form={form} updateField={updateField} onFocusStep={focus} />;
    }
    if (stepId === 'moderation') {
      return <ModerationStepPanel form={form} updateField={updateField} onFocusStep={focus} />;
    }
    if (stepId === 'leveling') {
      return (
        <LevelingStepPanel
          form={form}
          updateField={updateField}
          onFocusStep={focus}
          onBeforeNavigate={onBeforeNavigate}
        />
      );
    }
    if (stepId === 'sam') {
      return <SamSkipListStepPanel form={form} updateField={updateField} onFocusStep={focus} />;
    }
    return (
      <AdminOpsPanel
        config={config}
        currentUserId={user?.user_id}
        isBotOwner={Boolean(user?.is_bot_owner)}
      />
    );
  };

  const handleSelectStep = (stepId) => {
    setActiveStepId(stepId);
    if (showAllSettings) {
      window.setTimeout(() => {
        document.getElementById(`setup-step-${stepId}`)?.scrollIntoView({
          behavior: isCalmMotion ? 'auto' : 'smooth',
          block: 'start',
        });
      }, 30);
    }
  };

  if (loading && !form) {
    return (
      <div className="p-6 text-sm text-gray-400">Loading your server setup configurator...</div>
    );
  }

  if (error && !form) {
    return (
      <div className="p-6">
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink max-w-xl flex flex-wrap items-center justify-between gap-3"
        >
          <span>Couldn&apos;t load server settings: {error}</span>
          <button
            type="button"
            onClick={loadConfig}
            className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      </div>
    );
  }

  return (
    <PageGuideLayout
      pageKey="configuration"
      title="Setup & Settings Configurator"
      subtitle={
        config?.updated_at
          ? 'Step through each feature with live Discord previews and permission checks.'
          : 'Walk through each step below to get your bot configured safely.'
      }
      rightPaneTitle="Live Setup Guide & Discord Preview"
      actions={
        <button
          type="button"
          onClick={() => setShowAllSettings((v) => !v)}
          className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-sm font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 transition"
        >
          {showAllSettings ? (
            <>
              <Squares2X2Icon className="h-4 w-4" />
              Guided Wizard View
            </>
          ) : (
            <>
              <ListBulletIcon className="h-4 w-4" />
              Show All Settings
            </>
          )}
        </button>
      }
      customRightPane={
        form ? (
          <DiscordPreviewCard
            activeStepId={activeStepId}
            form={form}
            config={config}
            sampleNick={sampleNick}
            botName={botNamePreview}
          />
        ) : null
      }
    >
      <div className="space-y-6">
        {/* Per-Server Bot Identity (Immediate Discord Nickname Control) */}
        <BotIdentityCard
          config={config}
          onDraftChange={setBotNamePreview}
          onUpdated={(res) => {
            setConfig((prev) =>
              prev
                ? {
                    ...prev,
                    bot_nickname: res.bot_nickname,
                    bot_display_name: res.bot_display_name,
                    bot_global_name: res.bot_global_name,
                  }
                : prev
            );
            refreshGuilds();
          }}
        />

        {/* Step Progress Strip */}
        <div className="bg-gray-800 border border-gray-700 rounded-xl p-4 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-gray-400">
            <span>
              {showAllSettings
                ? 'Showing all 6 setup sections (click any card to update the live Discord preview)'
                : `Step ${currentStep.number} of ${SETUP_STEPS.length}: ${currentStep.title}`}
            </span>
            {config?.updated_at && (
              <span>
                Last saved <TimeDisplay value={config.updated_at} />
              </span>
            )}
          </div>

          {!showAllSettings && (
            <div className="h-1.5 rounded-full bg-gray-900 overflow-hidden">
              <div
                className="h-full bg-indigo-500 transition-all duration-300"
                style={{ width: `${((stepIndex + 1) / SETUP_STEPS.length) * 100}%` }}
              />
            </div>
          )}

          <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2">
            {SETUP_STEPS.map((step) => {
              const readiness = evaluateStepReadiness(step.id, form, config, guildMeta);
              const active = activeStepId === step.id;
              return (
                <button
                  key={step.id}
                  type="button"
                  aria-current={active ? 'step' : undefined}
                  onClick={() => handleSelectStep(step.id)}
                  className={`text-left rounded-lg border px-2.5 py-2 transition ${
                    active
                      ? 'bg-indigo-600/20 border-indigo-500 text-white'
                      : 'bg-gray-900/60 border-gray-700/80 text-gray-300 hover:border-gray-600'
                  }`}
                >
                  <div className="flex items-center justify-between gap-1">
                    <span className="text-[11px] font-semibold truncate">
                      {step.number}. {step.shortTitle}
                    </span>
                    {readiness.status === 'ready' ? (
                      <CheckCircleIcon className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                    ) : readiness.status === 'attention' ? (
                      <ExclamationTriangleIcon className="h-3.5 w-3.5 text-amber-400 shrink-0" />
                    ) : null}
                  </div>
                  <span className="block text-[10px] text-gray-400 truncate mt-0.5">
                    {readiness.label}
                  </span>
                </button>
              );
            })}
          </div>
        </div>

        {/* Either single guided step card OR all 6 cards stacked for power users */}
        {showAllSettings ? (
          <div className="space-y-5">
            {SETUP_STEPS.map((step) => {
              const active = activeStepId === step.id;
              return (
                <section
                  id={`setup-step-${step.id}`}
                  key={step.id}
                  onClick={() => setActiveStepId(step.id)}
                  onFocus={() => setActiveStepId(step.id)}
                  className={`scroll-mt-6 bg-gray-800 rounded-xl border p-5 md:p-6 transition ${
                    active ? 'border-indigo-500/70 shadow-lg' : 'border-gray-700 hover:border-gray-600'
                  }`}
                >
                  <div className="mb-4">
                    <p className="text-xs font-semibold uppercase tracking-wider text-indigo-300">
                      Step {step.number}
                    </p>
                    <h3 className="text-lg font-bold text-white">{step.title}</h3>
                    <p className="text-xs text-gray-400 mt-0.5">{step.subtitle}</p>
                  </div>
                  {renderStepBody(step.id)}
                </section>
              );
            })}
          </div>
        ) : (
          <section className="bg-gray-800 rounded-xl border border-gray-700 p-5 md:p-6 shadow-lg">
            <div className="mb-5 pb-4 border-b border-gray-700/80">
              <p className="text-xs font-semibold uppercase tracking-wider text-indigo-300">
                Step {currentStep.number} of {SETUP_STEPS.length}
              </p>
              <h3 className="text-xl font-bold text-white mt-0.5">{currentStep.title}</h3>
              <p className="text-sm text-gray-400 mt-1">{currentStep.subtitle}</p>
            </div>

            {renderStepBody(currentStep.id)}

            <div className="mt-6 pt-4 border-t border-gray-700/80 flex items-center justify-between gap-3">
              <button
                type="button"
                disabled={stepIndex <= 0}
                onClick={() => setActiveStepId(SETUP_STEPS[stepIndex - 1].id)}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-medium bg-gray-700 hover:bg-gray-600 text-white disabled:opacity-40"
              >
                <ArrowLeftIcon className="h-4 w-4" />
                Back
              </button>
              <div className="flex items-center gap-2">
                {stepIndex < SETUP_STEPS.length - 1 ? (
                  <button
                    type="button"
                    onClick={() => setActiveStepId(SETUP_STEPS[stepIndex + 1].id)}
                    className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-indigo-600 hover:bg-indigo-500 text-white"
                  >
                    Next: {SETUP_STEPS[stepIndex + 1].shortTitle}
                    <ArrowRightIcon className="h-4 w-4" />
                  </button>
                ) : (
                  <button
                    type="button"
                    disabled={!isDirty || saving}
                    onClick={handleSave}
                    className="px-4 py-2 rounded-lg text-sm font-semibold bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-40"
                  >
                    {saving ? 'Saving...' : isDirty ? 'Save All Settings' : 'All Changes Saved'}
                  </button>
                )}
              </div>
            </div>
          </section>
        )}
        {/* Sticky Unsaved Changes Bar */}
        {isDirty && (
          <div className="sticky bottom-4 z-30 rounded-xl bg-elevated/95 border border-accent-border shadow-xl px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 backdrop-blur">
            <div className="text-sm">
              <p className="font-semibold text-ink">You have unsaved setting changes</p>
              <p className="text-xs text-ink-muted">
                Changes take effect in Discord as soon as you save.
              </p>
            </div>
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={saving}
                onClick={handleReset}
                className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-medium bg-inset hover:bg-hover text-ink-secondary border border-line"
              >
                Reset
              </button>
              <button
                type="button"
                disabled={saving}
                onClick={handleSave}
                className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {saving ? 'Saving...' : 'Save Changes'}
              </button>
            </div>
          </div>
        )}
      </div>
    </PageGuideLayout>
  );
}

export default Configuration;
