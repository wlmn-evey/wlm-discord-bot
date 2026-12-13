import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { useNavigate, useSearchParams } from 'react-router-dom';
import {
  ArrowLeftIcon,
  ArrowPathIcon,
  ArrowRightIcon,
  ArrowUturnLeftIcon,
  CheckBadgeIcon,
  CheckCircleIcon,
  CheckIcon,
  ExclamationTriangleIcon,
  ListBulletIcon,
  Squares2X2Icon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import {
  apiFetch,
  completeOnboardingSetup,
  getOnboardingDiscovery,
  isAbortError,
  setRehearsalMode,
  stageRehearsalAction,
} from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuilds } from '../context/GuildContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { usePreferences } from '../context/PreferencesContext';
import { useToast } from '../context/ToastContext';
import { handleRovingKeyDown } from '../utils/a11y';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ExitRehearsalDialog from '../components/rehearsal/ExitRehearsalDialog';
import BotIdentityCard from '../components/setup/BotIdentityCard';
import ConfigPortabilityCard from '../components/setup/ConfigPortabilityCard';
import DiscordPreviewCard from '../components/setup/DiscordPreviewCard';
import AdminOpsPanel from '../components/setup/AdminOpsPanel';
import OnboardingPreflightCard from '../components/setup/OnboardingPreflightCard';
import SmartDiscoveryBar from '../components/setup/SmartDiscoveryBar';
import StepExplainerCard from '../components/setup/StepExplainerCard';
import ModulesHubPanel from '../components/setup/ModulesHubPanel';
import { normalizeModules, normalizePreflight } from '../components/setup/discoveryUtils';
import {
  LevelingStepPanel,
  ModerationStepPanel,
  OnboardingStepPanel,
  SamSkipListStepPanel,
  WelcomeWagonStepPanel,
} from '../components/setup/SetupStepPanels';
import { SETUP_STEPS, evaluateStepReadiness } from '../components/setup/setupSteps';
import TimeDisplay from '../components/TimeDisplay';
import {
  REHEARSAL_UPDATED_EVENT,
  emitRehearsalUpdated,
  isStagedSyntheticId,
} from '../components/rehearsal/rehearsalUtils';

const SINGLE_STAGED_FIELDS = [
  'approval_waiting_room_channel_id',
  'approval_unapproved_role_id',
  'approval_member_role_id',
  'welcome_wagon_role_id',
  'welcome_new_in_town_role_id',
  'welcome_wagon_report_channel_id',
  'welcome_celebration_channel_id',
  'mod_log_channel_id',
  'flag_alert_channel_id',
  'level_up_channel_id',
  'sam_report_channel_id',
  'tomato_splatted_role_id',
];

const ARRAY_STAGED_FIELDS = [
  'flag_moderator_role_ids',
  'restricted_role_ids',
  'flag_notify_user_ids',
  'sam_excluded_channel_ids',
  'sam_excluded_category_ids',
  'busy_exempt_channel_ids',
  'busy_exempt_category_ids',
];

function readStagedBindingIds(stagedBindings, key) {
  const raw = stagedBindings?.[key];
  if (Array.isArray(raw)) return raw.filter(Boolean);
  return raw ? [raw] : [];
}

function hydrateFormWithStagedBindings(baseForm, stagedBindings = {}) {
  if (!baseForm || !stagedBindings || typeof stagedBindings !== 'object') return baseForm;
  const next = { ...baseForm };
  for (const key of SINGLE_STAGED_FIELDS) {
    const ids = readStagedBindingIds(stagedBindings, key);
    const stagedId = ids[ids.length - 1];
    if (!stagedId) continue;
    const cur = next[key];
    const isEmpty = key === 'tomato_splatted_role_id' ? !cur || cur === 'auto' : !cur;
    if (isEmpty || isStagedSyntheticId(cur)) {
      next[key] = stagedId;
    }
  }
  for (const key of ARRAY_STAGED_FIELDS) {
    const stagedIds = readStagedBindingIds(stagedBindings, key);
    if (stagedIds.length === 0) continue;
    const curArr = Array.isArray(next[key]) ? next[key] : [];
    const missing = stagedIds.filter((id) => !curArr.includes(id));
    if (missing.length > 0) {
      next[key] = [...curArr, ...missing];
    }
  }
  return next;
}

function formFromConfig(cfg) {
  return {
    onboarding_mode: cfg.onboarding_mode || 'existing_server',
    organization_name: cfg.organization_name || '',
    approval_enabled: Boolean(cfg.approval_enabled),
    approval_waiting_room_channel_id: cfg.approval_waiting_room_channel_id || '',
    approval_unapproved_role_id: cfg.approval_unapproved_role_id || '',
    approval_member_role_id: cfg.approval_member_role_id || '',
    approval_existing_member_policy: cfg.approval_existing_member_policy || 'new_joins_only',
    approval_grandfathered_before: cfg.approval_grandfathered_before || null,
    welcome_wagon_enabled: Boolean(cfg.welcome_wagon_enabled),
    welcome_wagon_role_id: cfg.welcome_wagon_role_id || '',
    welcome_new_in_town_role_id: cfg.welcome_new_in_town_role_id || '',
    flag_moderator_role_ids: cfg.flag_moderator_role_ids || [],
    restricted_role_ids: cfg.restricted_role_ids || [],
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
    tomato_enabled: Boolean(cfg.tomato_enabled),
    sam_enabled: Boolean(cfg.sam_enabled),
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

// Server responses may arrive after a second edit. Keep just the fields
// changed since the request began and accept normalized values for the rest.
function keepNewerEdits(latest, sent, incoming) {
  if (!latest || !sent || latest === sent) return incoming;
  const merged = { ...incoming };
  for (const key of Object.keys(latest)) {
    if (JSON.stringify(latest[key]) !== JSON.stringify(sent[key])) {
      merged[key] = latest[key];
    }
  }
  return merged;
}

function Configuration({
  user,
  activeGuild: activeGuildProp = null,
  onSkipSetup = null,
  onDirtyChange,
  onBeforeNavigate,
}) {
  const toast = useToast();
  const navigate = useNavigate();
  const { activeGuild: contextGuild, refreshGuilds } = useGuilds();
  const activeGuild = activeGuildProp || contextGuild;
  const guildMeta = useGuildMetadata();
  const { isCalmMotion } = usePreferences();
  const [searchParams] = useSearchParams();

  const [config, setConfig] = useState(null);
  const configRef = useRef(null);
  const [form, setForm] = useState(null);
  const formRef = useRef(form);
  formRef.current = form;
  const [discovery, setDiscovery] = useState(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [recheckIncomplete, setRecheckIncomplete] = useState(false);
  const [recheckingDiscord, setRecheckingDiscord] = useState(false);
  const [confirmExit, setConfirmExit] = useState(false);
  const [togglingRehearsal, setTogglingRehearsal] = useState(false);
  const [saving, setSaving] = useState(false);
  const [completing, setCompleting] = useState(false);
  const [saveWarnings, setSaveWarnings] = useState([]);
  const [error, setError] = useState(null);

  const urlStep = searchParams.get('step');
  const [activeStepId, setActiveStepId] = useState(() =>
    SETUP_STEPS.some((s) => s.id === urlStep) ? urlStep : 'onboarding'
  );
  const [showAllSettings, setShowAllSettings] = useState(false);
  const [sampleNick, setSampleNick] = useState('Alex (she/her)');
  const [botNamePreview, setBotNamePreview] = useState('');
  const configGuard = useAbortableRequest();
  const discoveryGuard = useAbortableRequest();
  const saveInFlightRef = useRef(false);
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const stepIds = useMemo(() => SETUP_STEPS.map((s) => s.id), []);

  const effectiveGuildId = activeGuild?.guild_id || guildMeta.guildId || null;
  const isFirstRun = Boolean(activeGuild && !activeGuild.setup_completed);
  const stagedBindings = useMemo(
    () => guildMeta.stagedBindings || {},
    [guildMeta.stagedBindings]
  );
  const stagedBindingsRef = useRef(stagedBindings);
  stagedBindingsRef.current = stagedBindings;
  const activeStagedSyntheticIds = useMemo(
    () =>
      new Set(
        (guildMeta.stagedActions || [])
          .map((a) => a?.synthetic_id || (a?.id ? `staged:${a.id}` : null))
          .filter(Boolean)
      ),
    [guildMeta.stagedActions]
  );

  useEffect(() => {
    if (urlStep && SETUP_STEPS.some((s) => s.id === urlStep)) {
      setActiveStepId(urlStep);
    }
  }, [urlStep]);

  const loadDiscovery = useCallback(async () => {
    const { signal, isCurrent } = discoveryGuard.begin();
    try {
      const data = await getOnboardingDiscovery(effectiveGuildId, { signal });
      if (!isCurrent()) return null;
      setDiscovery(data || null);
      return data || null;
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return null;
      // Discard old suggestions rather than continuing to offer stale mappings.
      setDiscovery(null);
      return null;
    }
  }, [discoveryGuard, effectiveGuildId]);

  const loadConfig = useCallback(
    async ({ silent = false } = {}) => {
      const { signal, isCurrent } = configGuard.begin();
      const hasConfig = Boolean(configRef.current);
      const snapshot = formRef.current;
      try {
        if (silent && hasConfig) setRefreshing(true);
        else {
          setLoading(true);
          setError(null);
        }
        const data = await apiFetch('/api/config', {
          signal,
          ...(effectiveGuildId ? { guildId: effectiveGuildId } : {}),
        });
        if (!isCurrent()) return;
        configRef.current = data;
        setConfig(data);
        const incoming = hydrateFormWithStagedBindings(formFromConfig(data), stagedBindingsRef.current);
        setForm((latest) => keepNewerEdits(latest, snapshot, incoming));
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
    [configGuard, effectiveGuildId, toast]
  );

  useEffect(() => {
    loadConfig();
    loadDiscovery();
  }, [loadConfig, loadDiscovery]);

  useEffect(() => {
    setForm((prev) => {
      if (!prev) return prev;
      let changed = false;
      const next = { ...prev };
      for (const key of SINGLE_STAGED_FIELDS) {
        const cur = next[key];
        if (isStagedSyntheticId(cur) && !activeStagedSyntheticIds.has(cur)) {
          next[key] =
            key === 'tomato_splatted_role_id'
              ? configRef.current?.tomato_splatted_role_disabled
                ? '__disabled__'
                : configRef.current?.tomato_splatted_role_id || 'auto'
              : configRef.current?.[key] || '';
          changed = true;
        }
        const boundIds = readStagedBindingIds(stagedBindings, key);
        const bound = boundIds[boundIds.length - 1];
        if (bound) {
          const isEmpty =
            key === 'tomato_splatted_role_id' ? !next[key] || next[key] === 'auto' : !next[key];
          if (isEmpty) {
            next[key] = bound;
            changed = true;
          }
        }
      }
      for (const key of ARRAY_STAGED_FIELDS) {
        const curArr = Array.isArray(next[key]) ? next[key] : [];
        const cleaned = curArr.filter(
          (id) => !isStagedSyntheticId(id) || activeStagedSyntheticIds.has(id)
        );
        const boundIds = readStagedBindingIds(stagedBindings, key);
        const missingBound = boundIds.filter((id) => !cleaned.includes(id));
        const withBound = missingBound.length > 0 ? [...cleaned, ...missingBound] : cleaned;
        if (
          withBound.length !== curArr.length ||
          withBound.some((v, idx) => v !== curArr[idx])
        ) {
          next[key] = withBound;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [stagedBindings, activeStagedSyntheticIds]);

  const initialFormJson = useMemo(
    () =>
      config
        ? JSON.stringify(hydrateFormWithStagedBindings(formFromConfig(config), stagedBindings))
        : '',
    [config, stagedBindings]
  );
  const isDirty = Boolean(form && initialFormJson && JSON.stringify(form) !== initialFormJson);

  useEffect(() => {
    const onRehearsalUpdated = () => {
      loadDiscovery();
      if (!isDirty && !saveInFlightRef.current) {
        loadConfig({ silent: true });
      }
    };
    window.addEventListener(REHEARSAL_UPDATED_EVENT, onRehearsalUpdated);
    return () => window.removeEventListener(REHEARSAL_UPDATED_EVENT, onRehearsalUpdated);
  }, [loadDiscovery, loadConfig, isDirty]);

  useEffect(() => {
    onDirtyChange?.(isDirty);
    return () => onDirtyChange?.(false);
  }, [isDirty, onDirtyChange]);

  const updateField = useCallback((key, value) => {
    setForm((prev) => (prev ? { ...prev, [key]: value } : prev));
  }, []);

  const handleReset = useCallback(() => {
    if (config) {
      setForm(hydrateFormWithStagedBindings(formFromConfig(config), stagedBindings));
      setSaveWarnings([]);
      toast.info('Reverted unsaved changes.');
    }
  }, [config, stagedBindings, toast]);

  const handleToggleRehearsalMode = useCallback(
    async (nextEnabled) => {
      if (!effectiveGuildId || togglingRehearsal) return;
      try {
        setTogglingRehearsal(true);
        const res = await setRehearsalMode(nextEnabled, effectiveGuildId);
        guildMeta.setRehearsalModeLocal?.(res.rehearsal_mode, res.rehearsal_started_at);
        const refreshed = await Promise.allSettled([refreshGuilds?.(), loadDiscovery()]);
        if (refreshed.some((result) => result.status === 'rejected' || result.value === null)) {
          toast.warning('Mode changed. Refresh to see the latest server status.');
        }
        emitRehearsalUpdated();
        if (res?.warning) {
          toast.warning(res.staged_count
            ? 'Rehearsal is off. Staged items are still pending in Rehearsal Studio.'
            : res.warning);
        } else if (res.rehearsal_mode) {
          toast.success(
            'Rehearsal Mode is active. Inline creations will stage safely with zero Discord edits.'
          );
        } else {
          toast.info('Rehearsal Mode turned off.');
        }
      } catch (err) {
        toast.error(err?.message || 'Could not update Rehearsal Mode right now.');
      } finally {
        setTogglingRehearsal(false);
        setConfirmExit(false);
      }
    },
    [effectiveGuildId, togglingRehearsal, guildMeta, refreshGuilds, loadDiscovery, toast]
  );

  const handleRecheckDiscord = useCallback(async () => {
    try {
      setRecheckingDiscord(true);
      const [metadata, discovered] = await Promise.all([
        guildMeta.refreshMetadata?.({ fresh: true }),
        loadDiscovery(),
      ]);
      const incomplete = !metadata?.bot_connected || !discovered?.preflight;
      setRecheckIncomplete(incomplete);
      if (!incomplete) toast.success('Re-checked live Discord channels, roles, and permissions.');
    } catch (err) {
      setRecheckIncomplete(true);
      toast.error(err?.message || 'Could not re-check Discord right now.');
    } finally {
      setRecheckingDiscord(false);
    }
  }, [guildMeta, loadDiscovery, toast]);

  const handleRefresh = useCallback(async () => {
    try {
      setRefreshing(true);
      const [metadata, discovered] = await Promise.all([
        guildMeta.refreshMetadata?.({ fresh: true }),
        loadDiscovery(),
        isDirty ? null : loadConfig({ silent: true }),
      ]);
      setRecheckIncomplete(!metadata?.bot_connected || !discovered?.preflight);
      if (isDirty) toast.info('Your unsaved changes were kept.');
    } catch (err) {
      toast.error(err?.message || 'Could not refresh server settings.');
    } finally {
      setRefreshing(false);
    }
  }, [isDirty, guildMeta, loadConfig, loadDiscovery, toast]);

  const handleApplyDiscoveryMatches = useCallback(
    ({ patch, appliedFields, skippedWarnings }) => {
      if (!patch || Object.keys(patch).length === 0) return;
      setForm((prev) => (prev ? { ...prev, ...patch } : prev));
      toast.success(
        `Applied ${appliedFields.length} suggested ${
          appliedFields.length === 1 ? 'match' : 'matches'
        } to empty setup fields. Review and save when ready.`
      );
      if (skippedWarnings?.length > 0) {
        toast.warning(skippedWarnings[0], 7000);
      }
    },
    [toast]
  );

  const moveToStep = useCallback((id) => {
    setActiveStepId(id);
    // Moving from the bottom of a long step should put the next heading
    // in view and keyboard focus at the beginning of the new section.
    window.requestAnimationFrame(() => {
      const panel = document.getElementById(showAllSettings ? 'setup-step-' + id : tabPrefix + '-panel-' + id);
      panel?.focus({ preventScroll: true });
      panel?.scrollIntoView?.({ behavior: isCalmMotion ? 'auto' : 'smooth', block: 'start' });
    });
  }, [showAllSettings, tabPrefix, isCalmMotion]);

  const handleSave = useCallback(
    async ({ silentSuccess = false } = {}) => {
      if (!form || saveInFlightRef.current) return null;
      const thresholdNum = Number(form.welcome_graduation_threshold);
      if (!Number.isInteger(thresholdNum) || thresholdNum < 1 || thresholdNum > 10000) {
        toast.error('Graduation message goal must be a whole number between 1 and 10,000.');
        moveToStep('welcome');
        return null;
      }
      if (
        form.approval_unapproved_role_id &&
        form.approval_member_role_id &&
        form.approval_unapproved_role_id === form.approval_member_role_id
      ) {
        toast.error('Waiting Room role and Approved Member role cannot be the same role.');
        moveToStep('onboarding');
        return null;
      }
      if (
        form.welcome_wagon_role_id &&
        form.welcome_new_in_town_role_id &&
        form.welcome_wagon_role_id === form.welcome_new_in_town_role_id
      ) {
        toast.error('Welcome Team role and Newcomer role cannot be the same role.');
        moveToStep('welcome');
        return null;
      }
      saveInFlightRef.current = true;
      try {
        configGuard.abort();
        setRefreshing(false);
        setSaving(true);
        // Pass `staged:...` IDs straight through so the backend preserves existing DB
        // bindings without marking fields cleared and honors staged SAM digest channels.
        const singleValue = (key) => form[key] || null;
        const arrayValue = (key) => (Array.isArray(form[key]) ? form[key] : []);
        const splattedRoleValue = () => {
          const val = form.tomato_splatted_role_id;
          if (val === '__disabled__') return null;
          return val || 'auto';
        };

        const payload = {
          onboarding_mode: form.onboarding_mode || 'existing_server',
          organization_name: form.organization_name?.trim() || null,
          approval_enabled: Boolean(form.approval_enabled),
          approval_waiting_room_channel_id: singleValue('approval_waiting_room_channel_id'),
          approval_unapproved_role_id: singleValue('approval_unapproved_role_id'),
          approval_member_role_id: singleValue('approval_member_role_id'),
          approval_existing_member_policy:
            form.approval_existing_member_policy || 'new_joins_only',
          approval_grandfathered_before: form.approval_grandfathered_before || null,
          welcome_wagon_enabled: Boolean(form.welcome_wagon_enabled),
          welcome_wagon_role_id: singleValue('welcome_wagon_role_id'),
          welcome_new_in_town_role_id: singleValue('welcome_new_in_town_role_id'),
          flag_moderator_role_ids: arrayValue('flag_moderator_role_ids'),
          restricted_role_ids: arrayValue('restricted_role_ids'),
          flag_notify_user_ids: arrayValue('flag_notify_user_ids').filter(
            (id) => !isStagedSyntheticId(id)
          ),
          welcome_graduation_threshold: thresholdNum,
          welcome_wagon_report_channel_id: singleValue('welcome_wagon_report_channel_id'),
          welcome_celebration_channel_id: singleValue('welcome_celebration_channel_id'),
          pronoun_regex: form.pronoun_regex,
          pronoun_format_hint: form.pronoun_format_hint.trim() || null,
          mod_log_channel_id: singleValue('mod_log_channel_id'),
          flag_alert_channel_id: singleValue('flag_alert_channel_id'),
          level_up_channel_id: singleValue('level_up_channel_id'),
          level_up_announcements: Boolean(form.level_up_announcements),
          level_up_overflow_only: Boolean(form.level_up_overflow_only),
          tomato_enabled: Boolean(form.tomato_enabled),
          sam_enabled: Boolean(form.sam_enabled),
          sam_excluded_channel_ids: arrayValue('sam_excluded_channel_ids'),
          sam_excluded_category_ids: arrayValue('sam_excluded_category_ids'),
          sam_report_channel_id: singleValue('sam_report_channel_id'),
          sam_digest_cadence: form.sam_digest_cadence || 'off',
          tomato_splatted_role_id: splattedRoleValue(),
          tomato_chat_drops_enabled: Boolean(form.tomato_chat_drops_enabled),
          busy_mode: form.busy_mode || 'balanced',
          busy_exempt_channel_ids: arrayValue('busy_exempt_channel_ids'),
          busy_exempt_category_ids: arrayValue('busy_exempt_category_ids'),
        };
        const updated = await apiFetch('/api/config', {
          method: 'PUT',
          guildId: effectiveGuildId,
          body: JSON.stringify(payload),
        });
        configRef.current = updated;
        setConfig(updated);
        const rehydrated = hydrateFormWithStagedBindings(
          formFromConfig(updated),
          stagedBindingsRef.current
        );
        for (const key of SINGLE_STAGED_FIELDS) {
          if (isStagedSyntheticId(form[key]) && activeStagedSyntheticIds.has(form[key])) {
            rehydrated[key] = form[key];
          }
        }
        for (const key of ARRAY_STAGED_FIELDS) {
          const preservedStaged = (Array.isArray(form[key]) ? form[key] : []).filter(
            (id) => isStagedSyntheticId(id) && activeStagedSyntheticIds.has(id)
          );
          if (preservedStaged.length > 0) {
            rehydrated[key] = Array.from(new Set([...(rehydrated[key] || []), ...preservedStaged]));
          }
        }
        const editedDuringSave = JSON.stringify(formRef.current) !== JSON.stringify(form);
        setForm((latest) => keepNewerEdits(latest, form, rehydrated));
        const warnings = Array.isArray(updated?.warnings) ? updated.warnings.filter(Boolean) : [];
        setSaveWarnings(warnings);
        refreshGuilds();
        loadDiscovery();
        if (editedDuringSave) {
          toast.info('Earlier changes saved. Review and save your newer edits before continuing.');
          return null;
        }
        if (!silentSuccess) {
          if (warnings.length > 0) {
            toast.warning(`Settings saved with ${warnings.length} notice(s) to review.`);
          } else if (guildMeta.rehearsalMode) {
            toast.success(
              'Settings saved! Rehearsal Mode is active, so automated bot actions stay quiet until Go Live.'
            );
          } else {
            toast.success('Settings saved! Changes are live in Discord right away.');
          }
        }
        return updated;
      } catch (err) {
        toast.error(err.message);
        return null;
      } finally {
        saveInFlightRef.current = false;
        setSaving(false);
      }
    },
    [form, moveToStep, configGuard, effectiveGuildId, activeStagedSyntheticIds, guildMeta.rehearsalMode, refreshGuilds, loadDiscovery, toast]
  );

  const handleSaveAndPostPanel = useCallback(async () => {
    if (isDirty) {
      const saved = await handleSave({ silentSuccess: true });
      if (!saved) return;
    }
    try {
      const waitingId = form?.approval_waiting_room_channel_id || null;
      if (guildMeta.rehearsalMode || isStagedSyntheticId(waitingId)) {
        const waitingCh = waitingId ? guildMeta.getChannel?.(waitingId) : null;
        const displayName = waitingCh ? `#${waitingCh.name}` : '#waiting-room';
        const res = await stageRehearsalAction(
          {
            action_type: 'post_panel',
            purpose: 'waiting_room',
            display_name: displayName,
            payload: {
              channel_id: waitingId,
              channel_name: displayName,
              purpose: 'waiting_room',
            },
          },
          effectiveGuildId
        );
        if (res?.staged_action) {
          guildMeta.upsertStagedAction?.(res.staged_action);
        }
        emitRehearsalUpdated();
        toast.success(
          `Staged the pronoun panel for ${displayName} in your Rehearsal Plan (0 Discord messages sent).`
        );
        return;
      }
      const res = await apiFetch('/api/actions/setup-waiting-room', {
        method: 'POST',
        guildId: effectiveGuildId,
        body: JSON.stringify({}),
      });
      toast.success(res.message || 'Posted the pronoun panel in the waiting room!');
    } catch (err) {
      toast.error(err.message);
    }
  }, [isDirty, handleSave, form?.approval_waiting_room_channel_id, guildMeta, effectiveGuildId, toast]);

  const handleCompleteSetup = useCallback(async () => {
    if (completing || saving) return;
    if (isDirty) {
      const saved = await handleSave({ silentSuccess: true });
      if (!saved) return;
    }
    try {
      setCompleting(true);
      await completeOnboardingSetup(
        { onboarding_mode: form?.onboarding_mode || 'existing_server' },
        effectiveGuildId
      );
      const [refresh] = await Promise.allSettled([refreshGuilds()]);
      if (refresh.status === 'rejected' || refresh.value === null) {
        toast.warning('Setup is complete. Refresh the server list to see the latest status.');
        return;
      }
      if (JSON.stringify(formRef.current) !== JSON.stringify(
        hydrateFormWithStagedBindings(formFromConfig(configRef.current), stagedBindingsRef.current)
      )) {
        toast.info('Setup is complete. Save your new edits before leaving this page.');
        return;
      }
      toast.success('Server setup completed! Opening your dashboard.');
      if (effectiveGuildId) {
        navigate(`/g/${effectiveGuildId}`);
      }
    } catch (err) {
      toast.error(err.message || 'Could not mark setup complete right now.');
    } finally {
      setCompleting(false);
    }
  }, [completing, saving, isDirty, handleSave, form?.onboarding_mode, effectiveGuildId, refreshGuilds, toast, navigate]);

  const preflight = useMemo(
    () => normalizePreflight(discovery, guildMeta),
    [discovery, guildMeta]
  );

  const modules = useMemo(
    () => normalizeModules(discovery, effectiveGuildId, activeGuild),
    [discovery, effectiveGuildId, activeGuild]
  );

  const stepIndex = SETUP_STEPS.findIndex((s) => s.id === activeStepId);
  const currentStep = SETUP_STEPS[stepIndex] || SETUP_STEPS[0];

  const stepStates = useMemo(() => {
    if (!form) return [];
    return SETUP_STEPS.map((step) => ({
      step,
      readiness: evaluateStepReadiness(step.id, form, config, guildMeta, discovery, activeGuild),
    }));
  }, [form, config, guildMeta, discovery, activeGuild]);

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
    const preflightIssueCount =
      (preflight.missingPermissions.length > 0 || preflight.permissionChecks.some((p) => p.granted === null)
        || recheckIncomplete ? 1 : 0) +
      (guildMeta.botConnected &&
      (preflight.botCeilingCompressed || preflight.rolesAboveBotCount > 0)
        ? 1
        : 0);
    return {
      readyCount,
      attentionCount,
      optionalCount,
      firstAttentionStepId,
      preflightIssueCount,
      totalChecksToReview: attentionCount + preflightIssueCount,
    };
  }, [stepStates, preflight, guildMeta.botConnected, recheckIncomplete]);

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
          setupStats.totalChecksToReview > 0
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
    if (setupStats.totalChecksToReview > 0) {
      items.splice(1, 0, {
        id: 'attention',
        label: 'Attention',
        value: String(setupStats.totalChecksToReview),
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
          isDirty={isDirty}
          updateField={updateField}
          sampleNick={sampleNick}
          onSampleNickChange={setSampleNick}
          onFocusStep={focus}
          discovery={discovery}
          humanMembers={preflight.humanMembers}
          onSaveAndPostPanel={handleSaveAndPostPanel}
          onGrandfathered={(cutoff) => {
            if (cutoff) {
              setConfig((prev) => {
                const next = prev
                  ? {
                      ...prev,
                      approval_grandfathered_before: cutoff,
                      approval_existing_member_policy: 'new_joins_only',
                    }
                  : prev;
                configRef.current = next;
                return next;
              });
              setForm((prev) =>
                prev
                  ? {
                      ...prev,
                      approval_grandfathered_before: cutoff,
                      approval_existing_member_policy: 'new_joins_only',
                    }
                  : prev
              );
            }
            loadDiscovery();
          }}
        />
      );
    }
    if (stepId === 'welcome') {
      return (
        <WelcomeWagonStepPanel
          form={form}
          updateField={updateField}
          onFocusStep={focus}
          discovery={discovery}
        />
      );
    }
    if (stepId === 'moderation') {
      return (
        <ModerationStepPanel
          form={form}
          updateField={updateField}
          onFocusStep={focus}
          discovery={discovery}
        />
      );
    }
    if (stepId === 'leveling') {
      return (
        <LevelingStepPanel
          form={form}
          updateField={updateField}
          onFocusStep={focus}
          onBeforeNavigate={onBeforeNavigate}
          discovery={discovery}
        />
      );
    }
    if (stepId === 'sam') {
      return (
        <SamSkipListStepPanel
          form={form}
          updateField={updateField}
          onFocusStep={focus}
          discovery={discovery}
        />
      );
    }
    if (stepId === 'modules') {
      return (
        <ModulesHubPanel
          modules={modules}
          onBeforeNavigate={onBeforeNavigate}
          onFocusStep={focus}
        />
      );
    }
    return (
      <AdminOpsPanel
        config={config}
        form={form}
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
      defaultOpen={isFirstRun}
      rightPaneTitle="Live Setup Guide & Discord Preview"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Setup & Settings"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {isFirstRun && onSkipSetup && (
                <button
                  type="button"
                  onClick={onSkipSetup}
                  className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                >
                  Skip to Dashboard
                </button>
              )}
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
                    onClick={() => handleSave()}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-45"
                  >
                    <CheckIcon className="h-3.5 w-3.5" aria-hidden="true" />
                    {saving ? 'Saving...' : 'Save Changes'}
                  </button>
                </>
              )}
              <button
                type="button"
                disabled={loading || refreshing || saving || completing}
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
            discovery={discovery}
            activeGuild={activeGuild}
            sampleNick={sampleNick}
            botName={botNamePreview}
          />
        ) : null
      }
    >
      {loading && !form ? (
        <div className="wlm-ledger rounded-xl p-10 text-center text-sm text-ink-muted">
          Loading your server settings...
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
          {saveWarnings.length > 0 && (
            <div
              role="alert"
              className="rounded-xl bg-ochre-bg border border-ochre-border px-4 py-3 text-xs text-ochre-ink flex items-start justify-between gap-3"
            >
              <div className="flex items-start gap-2 min-w-0">
                <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
                <div className="space-y-1">
                  <p className="font-semibold">Settings saved with notices to review:</p>
                  <ul className="list-disc list-inside space-y-0.5 text-ink-secondary">
                    {saveWarnings.map((w) => (
                      <li key={w}>{w}</li>
                    ))}
                  </ul>
                </div>
              </div>
              <button
                type="button"
                onClick={() => setSaveWarnings([])}
                className="text-ochre-ink hover:text-ink p-1 rounded shrink-0"
                aria-label="Dismiss save notices"
              >
                <XMarkIcon className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>
          )}

          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            {/* Asymmetric Synthesis Dispatch Header */}
            <section
              aria-label="Configuration setup summary"
              className="grid grid-cols-1 2xl:grid-cols-12 divide-y 2xl:divide-y-0 2xl:divide-x divide-line bg-card"
            >
              <div className="2xl:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-3">
                <div>
                  <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                    Setup &amp; Settings
                  </h1>
                  <p className="text-sm text-ink-secondary mt-1 max-w-md leading-relaxed">
                    {isFirstRun
                      ? 'Check Discord permissions, map existing channels and roles or let the bot create missing ones, then activate when ready.'
                      : 'Manage mapped channels, roles, safety policies, and optional modules with live Discord previews.'}
                  </p>
                </div>

                <div className="flex flex-wrap items-center gap-2.5 pt-1">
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
                  {isFirstRun && onSkipSetup && (
                    <button
                      type="button"
                      onClick={onSkipSetup}
                      className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line"
                    >
                      Skip to Dashboard
                    </button>
                  )}
                  {config?.updated_at && (
                    <span className="text-xs text-ink-muted">
                      Last saved <TimeDisplay value={config.updated_at} />
                    </span>
                  )}
                </div>
              </div>

              <div className="2xl:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
                <button
                  type="button"
                  onClick={() =>
                    moveToStep(setupStats.firstAttentionStepId || SETUP_STEPS[0].id)
                  }
                  className="min-w-0 text-left px-3.5 sm:px-4 py-4 hover:bg-hover/70 transition-colors flex flex-col justify-between gap-1.5"
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Steps Ready
                  </span>
                  <span className="font-mono text-xl xl:text-[1.35rem] leading-tight font-bold text-ink tabular-nums">
                    {setupStats.readyCount}/{SETUP_STEPS.length}
                  </span>
                  <span
                    className={`text-xs font-medium ${
                      setupStats.attentionCount > 0
                        ? 'text-ochre-ink'
                        : setupStats.readyCount === 0
                          ? 'text-ink-muted'
                          : 'text-sage-ink'
                    }`}
                  >
                    {setupStats.attentionCount > 0
                      ? `${setupStats.attentionCount} need review`
                      : setupStats.readyCount === 0
                        ? 'Not configured yet'
                        : setupStats.optionalCount > 0
                          ? `${setupStats.optionalCount} optional`
                          : 'All configured'}
                  </span>
                </button>

                <button
                  type="button"
                  onClick={() =>
                    setupStats.firstAttentionStepId
                      ? moveToStep(setupStats.firstAttentionStepId)
                      : document.getElementById('setup-discord-check')?.focus()
                  }
                  className={`min-w-0 text-left px-3.5 sm:px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                    setupStats.totalChecksToReview > 0
                      ? 'bg-ochre-bg/55 hover:bg-ochre-bg/80'
                      : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Setup Checks
                  </span>
                  <span
                    className={`font-mono text-xl xl:text-[1.35rem] leading-tight font-bold tabular-nums ${
                      setupStats.totalChecksToReview > 0
                        ? 'text-ochre-ink'
                        : !guildMeta.botConnected
                          ? 'text-clay-ink'
                          : setupStats.readyCount === 0
                            ? 'text-ink-secondary'
                            : 'text-sage-ink'
                    }`}
                  >
                    {!guildMeta.botConnected
                      ? 'Offline'
                      : setupStats.totalChecksToReview > 0
                        ? setupStats.totalChecksToReview
                        : setupStats.readyCount === 0
                          ? 'Pending'
                          : 'Clear'}
                  </span>
                  <span className="text-xs font-medium text-ink-secondary">
                    {!guildMeta.botConnected
                      ? 'Waiting for Discord'
                      : setupStats.totalChecksToReview > 0
                        ? 'Review warnings'
                        : setupStats.readyCount === 0
                          ? 'Start with Step 1'
                          : 'Checks healthy'}
                  </span>
                </button>

                <div
                  className={`min-w-0 px-3.5 sm:px-4 py-4 flex flex-col justify-between gap-1.5 ${
                    isDirty ? 'bg-ochre-bg/45' : ''
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Config State
                  </span>
                  <span
                    className={`font-mono text-xl xl:text-[1.35rem] leading-tight font-bold ${
                      isDirty ? 'text-ochre-ink' : 'text-ink'
                    }`}
                  >
                    {isDirty ? 'Unsaved' : isFirstRun ? 'Draft' : 'Saved'}
                  </span>
                  <span
                    className={`text-xs font-medium ${
                      isDirty ? 'text-ochre-ink' : isFirstRun ? 'text-ink-muted' : 'text-sage-ink'
                    }`}
                  >
                    {isDirty
                      ? guildMeta.rehearsalMode ? 'Save for rehearsal' : 'Save to apply live'
                      : isFirstRun
                        ? 'Complete setup below'
                        : config?.updated_at
                          ? 'Settings saved'
                          : 'Server defaults'}
                  </span>
                </div>

                <div className="min-w-0 px-3.5 sm:px-4 py-4 flex flex-col justify-between gap-1.5">
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    Discord Link
                  </span>
                  <span
                    className={`font-mono text-xl xl:text-[1.35rem] leading-tight font-bold ${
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

            {/* Stage 0: Mode & Live Bot Permission / Role Hierarchy Preflight */}
            <OnboardingPreflightCard
              mode={form.onboarding_mode || preflight.recommendedMode}
              onChangeMode={(nextMode) => updateField('onboarding_mode', nextMode)}
              preflight={preflight}
              botConnected={guildMeta.botConnected}
              rechecking={recheckingDiscord || refreshing}
              recheckIncomplete={recheckIncomplete}
              onRecheck={handleRecheckDiscord}
              guildId={effectiveGuildId}
              rehearsalMode={Boolean(guildMeta.rehearsalMode)}
              stagedActionCount={guildMeta.stagedActionCount || 0}
              rehearsalBusy={togglingRehearsal}
              onToggleRehearsalMode={(enabled) =>
                enabled ? handleToggleRehearsalMode(true) : setConfirmExit(true)
              }
            />
            <ExitRehearsalDialog
              open={confirmExit && Boolean(guildMeta.rehearsalMode)}
              guildName={activeGuild?.name || guildMeta.guildName}
              isSandbox={guildMeta.isSandbox}
              stagedCount={guildMeta.stagedActionCount || 0}
              busy={togglingRehearsal}
              onConfirm={() => handleToggleRehearsalMode(false)}
              onCancel={() => setConfirmExit(false)}
            />

            {/* Stage 1: Smart Auto-Discovery Review Bar */}
            <SmartDiscoveryBar
              guildName={activeGuild?.name || guildMeta.guildName}
              form={form}
              discovery={discovery}
              guildMeta={guildMeta}
              onApplyMatches={handleApplyDiscoveryMatches}
            />

            {/* Per-Server Bot Identity & Community Display Name */}
            <BotIdentityCard
              embedded
              config={config}
              organizationName={form.organization_name}
              onOrganizationNameChange={(val) => updateField('organization_name', val)}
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

            {/* Either single guided step panel OR all 7 steps separated by hairlines */}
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
                      tabIndex={-1}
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
                      <div className="mb-4">
                        <StepExplainerCard
                          key={`all-${step.id}`}
                          step={step}
                          onboardingMode={form.onboarding_mode || preflight.recommendedMode}
                          humanMembers={preflight.humanMembers}
                          rehearsalMode={Boolean(guildMeta.rehearsalMode)}
                          defaultExpanded={false}
                        />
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
                tabIndex={-1}
                aria-labelledby={`${tabPrefix}-tab-${currentStep.id}`}
                className="scroll-mt-24 divide-y divide-line bg-card"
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

                <div className="px-5 sm:px-6 py-5 bg-card space-y-5">
                  <StepExplainerCard
                    key={`guided-${currentStep.id}`}
                    step={currentStep}
                    onboardingMode={form.onboarding_mode || preflight.recommendedMode}
                    humanMembers={preflight.humanMembers}
                    rehearsalMode={Boolean(guildMeta.rehearsalMode)}
                    defaultExpanded
                  />
                  {renderStepBody(currentStep.id)}
                </div>

                <div className="px-5 sm:px-6 py-3.5 bg-inset/30 flex flex-wrap items-center justify-between gap-3">
                  <button
                    type="button"
                    disabled={stepIndex <= 0}
                    onClick={() => moveToStep(SETUP_STEPS[stepIndex - 1].id)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                  >
                    <ArrowLeftIcon className="h-4 w-4" aria-hidden="true" />
                    Back
                  </button>
                  <div className="flex flex-wrap items-center gap-2">
                    {stepIndex < SETUP_STEPS.length - 1 ? (
                      <button
                        type="button"
                        onClick={() => moveToStep(SETUP_STEPS[stepIndex + 1].id)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-accent hover:bg-accent-hover text-on-accent"
                      >
                        Next: {SETUP_STEPS[stepIndex + 1].shortTitle}
                        <ArrowRightIcon className="h-4 w-4" aria-hidden="true" />
                      </button>
                    ) : (
                      isFirstRun ? (
                        <>
                          {isDirty && (
                            <button
                              type="button"
                              disabled={saving}
                              onClick={() => handleSave()}
                              className="wlm-pressable px-4 py-2 rounded-lg text-sm font-semibold bg-card hover:bg-hover text-ink border border-line disabled:opacity-40"
                            >
                              {saving ? 'Saving...' : 'Save Draft'}
                            </button>
                          )}
                          <button
                            type="button"
                            disabled={completing || saving}
                            onClick={handleCompleteSetup}
                            className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                          >
                            <CheckBadgeIcon className="h-4 w-4" aria-hidden="true" />
                            {completing ? 'Finishing Setup...' : 'Complete Setup & Open Dashboard'}
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          disabled={!isDirty || saving}
                          onClick={() => handleSave()}
                          className="wlm-pressable px-4 py-2 rounded-lg text-sm font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                        >
                          {saving ? 'Saving...' : isDirty ? 'Save All Settings' : 'All Changes Saved'}
                        </button>
                      )
                    )}
                  </div>
                </div>
              </div>
            )}

            {/* Explicit Completion Strip when in Show All Settings mode or first-run */}
            {isFirstRun && showAllSettings && (
              <div className="px-5 sm:px-6 py-4 bg-sage-bg/50 flex flex-wrap items-center justify-between gap-3">
                <div>
                  <p className="text-sm font-semibold text-ink">Ready to finish initial setup?</p>
                  <p className="text-xs text-ink-secondary mt-0.5">
                    This saves any pending changes and marks {activeGuild?.name || 'your server'} as
                    ready on the dashboard.
                  </p>
                </div>
                <button
                  type="button"
                  disabled={completing || saving}
                  onClick={handleCompleteSetup}
                  className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-sm font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-40"
                >
                  <CheckBadgeIcon className="h-4 w-4" aria-hidden="true" />
                  {completing ? 'Finishing Setup...' : 'Complete Setup & Open Dashboard'}
                </button>
              </div>
            )}
          </div>

          {/* Portable Guild JSON Config Export & Import */}
          <ConfigPortabilityCard
            key={effectiveGuildId}
            guildId={effectiveGuildId}
            guildName={activeGuild?.name || guildMeta.guildName}
            rehearsalMode={Boolean(guildMeta.rehearsalMode)}
            onImported={async () => {
              await Promise.all([
                loadConfig({ silent: true }),
                loadDiscovery(),
                refreshGuilds?.(),
              ]);
            }}
          />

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
                    {guildMeta.rehearsalMode
                      ? 'Rehearsal Mode is active. Saving updates your draft plan without touching Discord members or channels.'
                      : 'Changes take effect in Discord as soon as you save.'}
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
                  onClick={() => handleSave()}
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
