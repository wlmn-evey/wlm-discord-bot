import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  ArrowLeftIcon,
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowUturnLeftIcon,
  CheckCircleIcon,
  CheckIcon,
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
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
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
  const configRef = useRef(null);
  const [form, setForm] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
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
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const stepIds = useMemo(() => SETUP_STEPS.map((s) => s.id), []);

  useEffect(() => {
    if (urlStep && SETUP_STEPS.some((s) => s.id === urlStep)) {
      setActiveStepId(urlStep);
    }
  }, [urlStep]);

  const loadConfig = useCallback(
    async ({ silent = false } = {}) => {
      const { signal, isCurrent } = configGuard.begin();
      const hasConfig = Boolean(configRef.current);
      try {
        if (silent && hasConfig) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const data = await apiFetch('/api/config', { signal });
        if (!isCurrent()) return;
        configRef.current = data;
        setConfig(data);
        setForm(formFromConfig(data));
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (silent && hasConfig) {
          toast.error(err.message || 'Could not refresh server settings.');
        } else {
          setError(err.message);
        }
      } finally {
        if (isCurrent()) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    [configGuard, toast]
  );

  useEffect(() => {
    loadConfig();
  }, [loadConfig]);

  const initialFormJson = useMemo(
    () => (config ? JSON.stringify(formFromConfig(config)) : ''),
    [config]
  );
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

  const handleReset = useCallback(() => {
    if (config) {
      setForm(formFromConfig(config));
      toast.info('Reverted unsaved changes.');
    }
  }, [config, toast]);

  const handleRefresh = useCallback(async () => {
    try {
      setRefreshing(true);
      if (isDirty) {
        await guildMeta.refreshMetadata?.();
        toast.info('Refreshed live Discord channels and roles. Unsaved edits were kept.');
      } else {
        await Promise.all([loadConfig({ silent: true }), guildMeta.refreshMetadata?.()]);
      }
    } catch (err) {
      toast.error(err?.message || 'Could not refresh server settings.');
    } finally {
      setRefreshing(false);
    }
  }, [isDirty, guildMeta, loadConfig, toast]);

  const handleSave = useCallback(async () => {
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
      configRef.current = updated;
      setConfig(updated);
      setForm(formFromConfig(updated));
      refreshGuilds();
      toast.success('Settings saved! Changes are live in Discord right away.');
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSaving(false);
    }
  }, [form, refreshGuilds, toast]);

  const stepIndex = SETUP_STEPS.findIndex((s) => s.id === activeStepId);
  const currentStep = SETUP_STEPS[stepIndex] || SETUP_STEPS[0];

  const stepStates = useMemo(() => {
    if (!form) return [];
    return SETUP_STEPS.map((step) => ({
      step,
      readiness: evaluateStepReadiness(step.id, form, config, guildMeta),
    }));
  }, [form, config, guildMeta]);

  const setupStats = useMemo(() => {
    let readyCount = 0;
    let attentionCount = 0;
    let optionalCount = 0;
    let firstAttentionStepId = null;
    for (const item of stepStates) {
      if (item.readiness.status === 'ready') readyCount += 1;
      else if (item.readiness.status === 'attention') {
        attentionCount += 1;
        if (!firstAttentionStepId) firstAttentionStepId = item.step.id;
      } else {
        optionalCount += 1;
      }
    }
    return { readyCount, attentionCount, optionalCount, firstAttentionStepId };
  }, [stepStates]);

  const currentReadiness =
    stepStates.find((item) => item.step.id === currentStep.id)?.readiness || null;

  const ribbonMetrics = useMemo(() => {
    if (!form) {
      return [
        {
          id: 'bot',
          label: 'Discord',
          value: guildMeta.botConnected ? 'Connected' : 'Offline',
          tone: guildMeta.botConnected ? 'success' : 'danger',
        },
      ];
    }
    const items = [
      {
        id: 'progress',
        label: 'Steps Ready',
        value: `${setupStats.readyCount}/${SETUP_STEPS.length}`,
        tone:
          setupStats.attentionCount > 0
            ? 'warning'
            : setupStats.readyCount === SETUP_STEPS.length
              ? 'success'
              : 'accent',
      },
      {
        id: 'changes',
        label: 'Status',
        value: isDirty ? 'Unsaved' : 'Saved',
        tone: isDirty ? 'warning' : 'success',
      },
      {
        id: 'bot',
        label: 'Discord',
        value: guildMeta.botConnected ? 'Connected' : 'Offline',
        tone: guildMeta.botConnected ? 'success' : 'danger',
      },
    ];
    if (setupStats.attentionCount > 0) {
      items.splice(1, 0, {
        id: 'attention',
        label: 'Attention',
        value: String(setupStats.attentionCount),
        tone: 'warning',
      });
    }
    return items;
  }, [form, setupStats, isDirty, guildMeta.botConnected]);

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

  const handleSelectStep = useCallback(
    (stepId) => {
      setActiveStepId(stepId);
      if (showAllSettings) {
        window.setTimeout(() => {
          document.getElementById(`setup-step-${stepId}`)?.scrollIntoView({
            behavior: isCalmMotion ? 'auto' : 'smooth',
            block: 'start',
          });
        }, 30);
      }
    },
    [showAllSettings, isCalmMotion]
  );

  return (
    <PageGuideLayout
      pageKey="configuration"
      rightPaneTitle="Live Setup Guide & Discord Preview"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Setup & Settings"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {form && (
                <>
                  <button
                    type="button"
                    disabled={!isDirty || saving}
                    onClick={handleReset}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-45"
                  >
                    <ArrowUturnLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    Reset
                  </button>
                  <button
                    type="button"
                    disabled={!isDirty || saving}
                    onClick={handleSave}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-45"
                  >
                    <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    {saving ? 'Saving...' : 'Save Changes'}
                  </button>
                </>
              )}
              <button
                type="button"
                disabled={loading || refreshing}
                onClick={handleRefresh}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              {guideButton}
            </div>
          }
        />
      )}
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
      {loading && !form ? (
        <div className="wlm-ledger rounded-xl p-10 text-center text-sm text-ink-muted">
          Loading your server setup configurator...
        </div>
      ) : error && !form ? (
        <div
          role="alert"
          className="rounded-xl bg-clay-bg border border-clay-border p-5 text-sm text-clay-ink max-w-xl flex flex-wrap items-center justify-between gap-3"
        >
          <span>Couldn&apos;t load server settings: {error}</span>
          <button
            type="button"
            onClick={() => loadConfig()}
            className="wlm-pressable px-3.5 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
          >
            Try Again
          </button>
        </div>
      ) : (
        <div className="space-y-5">
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            {/* Asymmetric Synthesis Dispatch Header */}
            <section
              aria-label="Configuration setup summary"
              className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card"
            >
              <div className="lg:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-3">
                <div>
                  <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.14em] text-accent-ink">
                    STAFF OPERATIONS / SERVER CONFIGURATION
                  </p>
                  <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink mt-1">
                    Setup &amp; Settings Configurator
                  </h1>
                  <p className="text-sm text-ink-secondary mt-1 max-w-md leading-relaxed">
                    {config?.updated_at
                      ? 'Step through each feature with live Discord previews and permission checks.'
                      : 'Walk through each step below to get your bot configured safely.'}
                  </p>
                </div>

                <div className="flex flex-wrap items-center gap-3 pt-1">
                  <button
                    type="button"
                    onClick={() => setShowAllSettings((v) => !v)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                  >
                    {showAllSettings ? (
                      <>
                        <Squares2X2Icon className="h-3.5 w-3.5" aria-hidden="true" />
                        Guided Wizard View
                      </>
                    ) : (
                      <>
                        <ListBulletIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Show All Settings
                      </>
                    )}
                  </button>
                  {config?.updated_at && (
                    <span className="text-xs text-ink-muted">
                      Last saved <TimeDisplay value={config.updated_at} />
                    </span>
                  )}
                </div>
              </div>

              <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                <button
                  type="button"
                  onClick={() =>
                    handleSelectStep(setupStats.firstAttentionStepId || SETUP_STEPS[0].id)
                  }
                  className="text-left px-4 py-4 hover:bg-hover/70 transition-colors flex flex-col justify-between gap-1.5"
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Steps Ready
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {setupStats.readyCount}/{SETUP_STEPS.length}
                  </span>
                  <span
                    className={`text-xs font-medium ${
                      setupStats.attentionCount > 0 ? 'text-ochre-ink' : 'text-sage-ink'
                    }`}
                  >
                    {setupStats.attentionCount > 0
                      ? `${setupStats.attentionCount} need review`
                      : setupStats.optionalCount > 0
                        ? `${setupStats.optionalCount} optional`
                        : 'All configured'}
                  </span>
                </button>

                <button
                  type="button"
                  onClick={() =>
                    handleSelectStep(setupStats.firstAttentionStepId || activeStepId)
                  }
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                    setupStats.attentionCount > 0
                      ? 'bg-ochre-bg/55 hover:bg-ochre-bg/80'
                      : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Setup Checks
                  </span>
                  <span
                    className={`font-mono text-2xl font-bold tabular-nums ${
                      setupStats.attentionCount > 0 ? 'text-ochre-ink' : 'text-sage-ink'
                    }`}
                  >
                    {setupStats.attentionCount === 0 ? 'Clear' : setupStats.attentionCount}
                  </span>
                  <span className="text-xs font-medium text-ink-secondary">
                    {setupStats.attentionCount > 0 ? 'Jump to issue' : 'Permissions healthy'}
                  </span>
                </button>

                <div
                  className={`px-4 py-4 flex flex-col justify-between gap-1.5 ${
                    isDirty ? 'bg-ochre-bg/45' : ''
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Config State
                  </span>
                  <span
                    className={`font-mono text-2xl font-bold ${
                      isDirty ? 'text-ochre-ink' : 'text-ink'
                    }`}
                  >
                    {isDirty ? 'Unsaved' : 'Saved'}
                  </span>
                  <span
                    className={`text-xs font-medium ${
                      isDirty ? 'text-ochre-ink' : 'text-sage-ink'
                    }`}
                  >
                    {isDirty
                      ? 'Save to apply live'
                      : config?.updated_at
                        ? 'Synced with Discord'
                        : 'Server defaults'}
                  </span>
                </div>

                <div className="px-4 py-4 flex flex-col justify-between gap-1.5">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Discord Link
                  </span>
                  <span
                    className={`font-mono text-2xl font-bold ${
                      guildMeta.botConnected ? 'text-sage-ink' : 'text-clay-ink'
                    }`}
                  >
                    {guildMeta.botConnected ? 'Online' : 'Offline'}
                  </span>
                  <span className="text-xs text-ink-muted tabular-nums">
                    {guildMeta.botConnected
                      ? `${guildMeta.textChannels.length} ch · ${guildMeta.roles.length} roles`
                      : 'Waiting for gateway'}
                  </span>
                </div>
              </div>
            </section>

            {/* Per-Server Bot Identity (Immediate Discord Nickname Control) */}
            <BotIdentityCard
              embedded
              config={config}
              onDraftChange={setBotNamePreview}
              onUpdated={(res) => {
                setConfig((prev) => {
                  const next = prev
                    ? {
                        ...prev,
                        bot_nickname: res.bot_nickname,
                        bot_display_name: res.bot_display_name,
                        bot_global_name: res.bot_global_name,
                      }
                    : prev;
                  configRef.current = next;
                  return next;
                });
                refreshGuilds();
              }}
            />

            {/* Architectural Hairline Step/Tab Strip */}
            <div className="bg-card">
              <div
                className="px-4 sm:px-5 flex items-center gap-1 overflow-x-auto wlm-no-scrollbar"
                role="tablist"
                aria-label="Setup configuration steps"
              >
                {stepStates.map(({ step, readiness }, idx) => {
                  const active = activeStepId === step.id;
                  return (
                    <button
                      key={step.id}
                      id={`${tabPrefix}-tab-${step.id}`}
                      ref={(el) => {
                        tabRefs.current[idx] = el;
                      }}
                      type="button"
                      role="tab"
                      aria-selected={active}
                      aria-current={active ? 'step' : undefined}
                      aria-controls={
                        showAllSettings ? `setup-step-${step.id}` : `${tabPrefix}-panel-${step.id}`
                      }
                      tabIndex={active ? 0 : -1}
                      onKeyDown={(e) =>
                        handleRovingKeyDown(e, stepIds, idx, handleSelectStep, tabRefs)
                      }
                      onClick={() => handleSelectStep(step.id)}
                      className={`inline-flex items-center gap-2 px-3 py-3 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                        active
                          ? 'border-accent text-accent-ink'
                          : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                      }`}
                    >
                      <span className="font-mono text-[11px] tabular-nums opacity-75">
                        0{step.number}
                      </span>
                      <span>{step.shortTitle}</span>
                      {readiness.status === 'ready' ? (
                        <CheckCircleIcon
                          className="h-3.5 w-3.5 text-sage-ink shrink-0"
                          aria-label={`${step.shortTitle}: ${readiness.label}`}
                        />
                      ) : readiness.status === 'attention' ? (
                        <span className="inline-flex items-center gap-1 font-mono text-[10px] px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border">
                          <ExclamationTriangleIcon className="h-3 w-3 shrink-0" aria-hidden="true" />
                          FIX
                        </span>
                      ) : (
                        <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-inset text-ink-muted">
                          OPT
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>

              {!showAllSettings && (
                <div aria-hidden="true" className="h-[2px] w-full bg-line/60 overflow-hidden">
                  <div
                    className={`h-full bg-accent ${
                      isCalmMotion ? '' : 'transition-all duration-300'
                    }`}
                    style={{ width: `${((stepIndex + 1) / SETUP_STEPS.length) * 100}%` }}
                  />
                </div>
              )}
            </div>

            {/* Either single guided step panel OR all 6 steps separated by hairlines */}
            {showAllSettings ? (
              <div className="divide-y divide-line bg-card">
                <div className="px-5 sm:px-6 py-2.5 bg-inset/35 text-xs text-ink-muted flex flex-wrap items-center justify-between gap-2">
                  <span>
                    Showing all {SETUP_STEPS.length} setup sections. Click any section to update the
                    live Discord preview.
                  </span>
                  <span className="font-mono text-[11px] text-accent-ink">
                    Previewing Step {currentStep.number}: {currentStep.shortTitle}
                  </span>
                </div>
                {stepStates.map(({ step, readiness }) => {
                  const active = activeStepId === step.id;
                  return (
                    <section
                      id={`setup-step-${step.id}`}
                      key={step.id}
                      onClick={() => setActiveStepId(step.id)}
                      onFocus={() => setActiveStepId(step.id)}
                      className={`scroll-mt-20 px-5 sm:px-6 py-6 transition-colors ${
                        active ? 'bg-card' : 'bg-card hover:bg-inset/15'
                      }`}
                    >
                      <div className="flex flex-wrap items-start justify-between gap-3 mb-5 pb-4 border-b border-line">
                        <div>
                          <div className="flex items-center gap-2">
                            <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-accent-ink">
                              Step 0{step.number} of 0{SETUP_STEPS.length}
                            </p>
                            {active && (
                              <span className="font-mono text-[10px] font-semibold uppercase px-1.5 py-0.5 rounded bg-accent-soft text-accent-ink border border-accent-border">
                                Active Preview
                              </span>
                            )}
                          </div>
                          <h2 className="font-display text-lg font-bold text-ink mt-0.5">
                            {step.title}
                          </h2>
                          <p className="text-xs text-ink-secondary mt-0.5">{step.subtitle}</p>
                        </div>
                        <span
                          className={`shrink-0 inline-flex items-center gap-1 px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold border ${
                            readiness.status === 'ready'
                              ? 'bg-sage-bg text-sage-ink border-sage-border'
                              : readiness.status === 'attention'
                                ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                                : 'bg-inset text-ink-secondary border-line'
                          }`}
                        >
                          {readiness.label}
                        </span>
                      </div>
                      {renderStepBody(step.id)}
                    </section>
                  );
                })}
              </div>
            ) : (
              <div
                id={`${tabPrefix}-panel-${currentStep.id}`}
                role="tabpanel"
                aria-labelledby={`${tabPrefix}-tab-${currentStep.id}`}
                className="divide-y divide-line bg-card"
              >
                <div className="px-5 sm:px-6 py-4 bg-inset/30 flex flex-wrap items-start justify-between gap-3">
                  <div>
                    <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-accent-ink">
                      Step 0{currentStep.number} of 0{SETUP_STEPS.length}
                    </p>
                    <h2 className="font-display text-xl font-bold text-ink mt-0.5">
                      {currentStep.title}
                    </h2>
                    <p className="text-sm text-ink-secondary mt-1">{currentStep.subtitle}</p>
                  </div>
                  {currentReadiness && (
                    <span
                      className={`shrink-0 inline-flex items-center gap-1 px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold border ${
                        currentReadiness.status === 'ready'
                          ? 'bg-sage-bg text-sage-ink border-sage-border'
                          : currentReadiness.status === 'attention'
                            ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                            : 'bg-inset text-ink-secondary border-line'
                      }`}
                    >
                      {currentReadiness.status === 'ready' ? (
                        <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : currentReadiness.status === 'attention' ? (
                        <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : null}
                      {currentReadiness.label}
                    </span>
                  )}
                </div>

                <div className="px-5 sm:px-6 py-5 bg-card">{renderStepBody(currentStep.id)}</div>

                <div className="px-5 sm:px-6 py-3.5 bg-inset/30 flex items-center justify-between gap-3">
                  <button
                    type="button"
                    disabled={stepIndex <= 0}
                    onClick={() => setActiveStepId(SETUP_STEPS[stepIndex - 1].id)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    <ArrowLeftIcon className="h-4 w-4" aria-hidden="true" />
                    Back
                  </button>
                  <div className="flex items-center gap-2">
                    {stepIndex < SETUP_STEPS.length - 1 ? (
                      <button
                        type="button"
                        onClick={() => setActiveStepId(SETUP_STEPS[stepIndex + 1].id)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                      >
                        Next: {SETUP_STEPS[stepIndex + 1].shortTitle}
                        <ArrowRightIcon className="h-4 w-4" aria-hidden="true" />
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={!isDirty || saving}
                        onClick={handleSave}
                        className="wlm-pressable px-4 py-2 rounded-lg text-sm font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                      >
                        {saving ? 'Saving...' : isDirty ? 'Save All Settings' : 'All Changes Saved'}
                      </button>
                    )}
                  </div>
                </div>
              </div>
            )}
          </div>

          {/* Sticky Unsaved Changes Bar */}
          {isDirty && (
            <div
              role="status"
              className="sticky bottom-4 z-30 rounded-xl bg-elevated border border-accent-border px-5 py-3.5 flex flex-wrap items-center justify-between gap-3"
              style={{ boxShadow: 'var(--shadow-popover)' }}
            >
              <div className="flex items-center gap-2.5 text-sm">
                <span className="h-2.5 w-2.5 rounded-full bg-ochre-fill shrink-0" aria-hidden="true" />
                <div>
                  <p className="font-semibold text-ink">You have unsaved setting changes</p>
                  <p className="text-xs text-ink-muted">
                    Changes take effect in Discord as soon as you save.
                  </p>
                </div>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  disabled={saving}
                  onClick={handleReset}
                  className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-semibold bg-inset hover:bg-hover text-ink-secondary hover:text-ink border border-line"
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
      )}
    </PageGuideLayout>
  );
}

export default Configuration;
