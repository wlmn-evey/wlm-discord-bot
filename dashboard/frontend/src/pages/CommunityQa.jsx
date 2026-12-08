import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowPathIcon,
  CheckCircleIcon,
  MagnifyingGlassIcon,
  XCircleIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import TimeDisplay from '../components/TimeDisplay';
import { formatNumber } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import {
  CloseQuestionModal,
  QuestionDetailModal,
  RejectFeedbackModal,
  StatusBadge,
} from '../components/qa/QaModals';
import QaTaxonomyTab from '../components/qa/QaTaxonomyTab';
import QaSettingsTab from '../components/qa/QaSettingsTab';
import QaResponseModerationModal from '../components/qa/QaResponseModerationModal';

const PAGE_SIZE = 25;
const PENDING_PAGE_SIZE = 50;

function CommunityQa({ user }) {
  const toast = useToast();
  const { openDossier, refreshTick, notifyMutation } = useDossier();
  const { textChannels, forumChannels, roles } = useGuildMetadata();

  const caps = user?.capabilities;
  const canModerate = Boolean(caps && (caps.is_admin || caps.is_moderator));
  const isAdmin = Boolean(caps && caps.is_admin);
  const currentUserId = user?.user_id || user?.id;

  const [tab, setTab] = useState(canModerate ? 'queue' : 'questions');
  const tabPrefix = useId();
  const tabRefs = useRef([]);
  const qaTabs = useMemo(
    () => [
      ...(canModerate ? [{ id: 'queue', label: 'Moderation Queue' }] : []),
      { id: 'questions', label: 'All Questions' },
      { id: 'taxonomy', label: 'Categories & Tags' },
      ...(isAdmin ? [{ id: 'settings', label: 'Settings & Hub Panel' }] : []),
    ],
    [canModerate, isAdmin]
  );

  // Shared taxonomy & settings
  const [categories, setCategories] = useState([]);
  const [tags, setTags] = useState([]);
  const [settings, setSettings] = useState(null);

  // Moderation queue state
  const [pendingData, setPendingData] = useState(null);
  const [pendingOffset, setPendingOffset] = useState(0);
  const [pendingLoading, setPendingLoading] = useState(canModerate);
  const [pendingError, setPendingError] = useState(null);

  // All questions browse/search state
  const [questionsData, setQuestionsData] = useState(null);
  const [questionsLoading, setQuestionsLoading] = useState(true);
  const [questionsError, setQuestionsError] = useState(null);
  const [statusFilter, setStatusFilter] = useState('');
  const [categoryFilter, setCategoryFilter] = useState('');
  const [tagFilter, setTagFilter] = useState('');
  const [searchText, setSearchText] = useState('');
  const [offset, setOffset] = useState(0);

  // Detail & action modals
  const [detailData, setDetailData] = useState(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [rejectTarget, setRejectTarget] = useState(null);
  const [closeTarget, setCloseTarget] = useState(null);
  const [responseModAction, setResponseModAction] = useState(null);
  const [busy, setBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [syncingForumReplies, setSyncingForumReplies] = useState(false);
  const taxonomyGuard = useAbortableRequest();
  const pendingGuard = useAbortableRequest();
  const questionsGuard = useAbortableRequest();
  const detailGuard = useAbortableRequest();

  const loadTaxonomyAndSettings = useCallback(async () => {
    const { signal, isCurrent } = taxonomyGuard.begin();
    try {
      const [catRes, tagRes, cfgRes] = await Promise.all([
        apiFetch('/api/qa/categories', { signal }),
        apiFetch('/api/qa/tags', { signal }),
        apiFetch('/api/qa/settings', { signal }),
      ]);
      if (!isCurrent()) return;
      setCategories(catRes.categories || []);
      setTags(tagRes.tags || []);
      setSettings(cfgRes);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      throw err;
    }
  }, [taxonomyGuard]);

  const loadPending = useCallback(async () => {
    if (!canModerate) return;
    const { signal, isCurrent } = pendingGuard.begin();
    setPendingLoading(true);
    try {
      const res = await apiFetch(
        `/api/qa/pending?limit=${PENDING_PAGE_SIZE}&offset=${pendingOffset}`,
        { signal }
      );
      if (!isCurrent()) return;
      const maxTotal = Math.max(
        res.questions_total ?? res.counts?.pending_questions ?? 0,
        res.answers_total ?? res.counts?.pending_answers ?? 0
      );
      if (pendingOffset > 0 && pendingOffset >= maxTotal) {
        const clamped =
          maxTotal > 0 ? Math.floor((maxTotal - 1) / PENDING_PAGE_SIZE) * PENDING_PAGE_SIZE : 0;
        setPendingOffset(clamped);
        return;
      }
      setPendingData(res);
      setPendingError(null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setPendingError(err.message || 'Failed to load pending Q&A queue.');
      throw err;
    } finally {
      if (isCurrent()) setPendingLoading(false);
    }
  }, [canModerate, pendingOffset, pendingGuard]);

  const loadQuestions = useCallback(async () => {
    const { signal, isCurrent } = questionsGuard.begin();
    setQuestionsLoading(true);
    try {
      const params = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(offset),
      });
      const effectiveStatus =
        !canModerate && (statusFilter === 'pending' || statusFilter === 'rejected')
          ? ''
          : statusFilter;
      if (effectiveStatus) params.set('status', effectiveStatus);
      if (categoryFilter) params.set('category_id', categoryFilter);
      if (tagFilter && !searchText.trim()) params.set('tag_id', tagFilter);
      if (searchText.trim()) params.set('q', searchText.trim());
      const res = await apiFetch(`/api/qa/questions?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const total = res.total ?? 0;
      if (offset > 0 && offset >= total) {
        const clamped = total > 0 ? Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE : 0;
        setOffset(clamped);
        return;
      }
      setQuestionsData(res);
      setQuestionsError(null);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setQuestionsError(err.message || 'Failed to load Q&A questions.');
      throw err;
    } finally {
      if (isCurrent()) setQuestionsLoading(false);
    }
  }, [canModerate, statusFilter, categoryFilter, tagFilter, searchText, offset, questionsGuard]);

  const refreshAll = useCallback(async () => {
    setRefreshing(true);
    try {
      await Promise.all([
        loadTaxonomyAndSettings(),
        loadPending(),
        loadQuestions(),
      ]);
    } catch (err) {
      if (!isAbortError(err)) {
        toast.error(err.message || 'Failed to load Community Q&A data.');
      }
    } finally {
      setRefreshing(false);
    }
  }, [loadTaxonomyAndSettings, loadPending, loadQuestions, toast]);

  useEffect(() => {
    loadTaxonomyAndSettings().catch((err) => {
      if (!isAbortError(err)) toast.error(err.message || 'Failed to load Q&A taxonomy.');
    });
  }, [loadTaxonomyAndSettings, toast]);

  useEffect(() => {
    loadPending().catch((err) => {
      if (!isAbortError(err)) toast.error(err.message || 'Failed to load pending Q&A queue.');
    });
  }, [loadPending, toast]);

  useEffect(() => {
    const timer = setTimeout(() => {
      loadQuestions().catch((err) => {
        if (!isAbortError(err)) toast.error(err.message || 'Failed to load Q&A questions.');
      });
    }, 180);
    return () => {
      clearTimeout(timer);
      questionsGuard.abort();
    };
  }, [loadQuestions, toast, questionsGuard]);

  const openQuestionDetail = useCallback(
    async (questionId) => {
      const { signal, isCurrent } = detailGuard.begin();
      setDetailLoading(true);
      try {
        const res = await apiFetch(`/api/qa/questions/${questionId}`, { signal });
        if (!isCurrent()) return;
        setDetailData(res);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        toast.error(err.message || 'Failed to load question details.');
      } finally {
        if (isCurrent()) setDetailLoading(false);
      }
    },
    [toast, detailGuard]
  );

  const handleModerateQuestion = async (question, status, reason = null) => {
    setBusy(true);
    try {
      const payload = { status, reason };
      if (status === 'approved' && question?.revision) {
        payload.expected_revision = question.revision;
      }
      await apiFetch(`/api/qa/questions/${question.id}/moderate`, {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      toast.success(
        status === 'approved'
          ? `Approved Question #${question.id} and notified author.`
          : `Rejected Question #${question.id} and notified author.`
      );
      setRejectTarget(null);
      await Promise.all([loadPending(), loadQuestions()]);
      if (detailData?.question?.id === question.id) {
        await openQuestionDetail(question.id);
      }
    } catch (err) {
      if (err?.status === 409) {
        toast.warning(
          err.message ||
            'This question changed before your approval. Refreshing the queue so you can review the latest version.'
        );
        await Promise.all([loadPending(), loadQuestions()]).catch(() => {});
        if (detailData?.question?.id === question.id) {
          await openQuestionDetail(question.id).catch(() => {});
        }
      } else {
        toast.error(err.message || 'Failed to moderate question.');
      }
    } finally {
      setBusy(false);
    }
  };

  const handleModerateAnswer = async (
    answer,
    status,
    reason = null,
    deleteDiscordMessage = false
  ) => {
    setBusy(true);
    try {
      await apiFetch(`/api/qa/answers/${answer.id}/moderate`, {
        method: 'POST',
        body: JSON.stringify({
          status,
          reason,
          delete_discord_message: Boolean(deleteDiscordMessage),
        }),
      });
      toast.success(
        status === 'approved'
          ? `Approved Answer #${answer.id} and notified author.`
          : `Rejected Answer #${answer.id} and notified author.`
      );
      setRejectTarget(null);
      await Promise.all([loadPending(), loadQuestions()]);
      if (detailData?.question?.id === answer.question_id) {
        await openQuestionDetail(answer.question_id);
      }
    } catch (err) {
      toast.error(err.message || 'Failed to moderate answer.');
    } finally {
      setBusy(false);
    }
  };

  const openQuestionId = detailData?.question?.id;
  useEffect(() => {
    if (refreshTick > 0 && openQuestionId) {
      openQuestionDetail(openQuestionId);
    }
  }, [refreshTick, openQuestionId, openQuestionDetail]);

  const handleResponseModComplete = async () => {
    notifyMutation();
    await Promise.all([loadPending(), loadQuestions()]);
  };

  const handleCloseQuestion = async (reason, internalNote) => {
    if (!closeTarget) return;
    setBusy(true);
    try {
      await apiFetch(`/api/qa/questions/${closeTarget.id}/close`, {
        method: 'POST',
        body: JSON.stringify({ reason, internal_note: internalNote }),
      });
      toast.success(`Closed Question #${closeTarget.id}.`);
      const closedId = closeTarget.id;
      setCloseTarget(null);
      await Promise.all([loadPending(), loadQuestions()]);
      if (detailData?.question?.id === closedId) {
        await openQuestionDetail(closedId);
      }
    } catch (err) {
      toast.error(err.message || 'Failed to close question.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveQuestionTags = async (questionId, tagIds) => {
    setBusy(true);
    try {
      await apiFetch(`/api/qa/questions/${questionId}/tags`, {
        method: 'PUT',
        body: JSON.stringify({ tag_ids: tagIds }),
      });
      toast.success(`Updated tags on Question #${questionId}.`);
      await Promise.all([
        loadTaxonomyAndSettings(),
        loadQuestions(),
        loadPending(),
        openQuestionDetail(questionId),
      ]);
    } catch (err) {
      toast.error(err.message || 'Failed to update tags.');
    } finally {
      setBusy(false);
    }
  };

  const handleSyncAllForumReplies = async () => {
    setSyncingForumReplies(true);
    try {
      const res = await apiFetch('/api/qa/sync-forum-replies', {
        method: 'POST',
      });
      const checked = res.threads_checked ?? 0;
      const added = res.replies_added ?? 0;
      const updated = res.replies_updated ?? 0;
      const deleted = res.replies_deleted ?? 0;
      toast.success(
        `Checked ${checked} Forum thread${checked === 1 ? '' : 's'}: ${added} added, ${updated} edited, ${deleted} removed.`
      );
      await Promise.all([loadPending(), loadQuestions()]);
      if (detailData?.question?.id) {
        await openQuestionDetail(detailData.question.id);
      }
    } catch (err) {
      toast.error(err.message || 'Failed to sync Discord Forum replies.');
    } finally {
      setSyncingForumReplies(false);
    }
  };

  const handleSyncForum = async (question) => {
    setBusy(true);
    try {
      await apiFetch(`/api/qa/questions/${question.id}/sync-forum`, {
        method: 'POST',
      });
      toast.success(
        question.forum_thread_id
          ? `Refreshed Discord Forum post for Question #${question.id}.`
          : `Published Question #${question.id} to Discord Forum.`
      );
      await Promise.all([loadQuestions(), openQuestionDetail(question.id)]);
    } catch (err) {
      toast.error(err.message || 'Failed to sync question to Discord Forum.');
    } finally {
      setBusy(false);
    }
  };

  const handleCreateCategory = async (payload) => {
    setBusy(true);
    try {
      await apiFetch('/api/qa/categories', {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      toast.success(`Created category "${payload.name}".`);
      await loadTaxonomyAndSettings();
      return true;
    } catch (err) {
      toast.error(err.message || 'Failed to create category.');
      return false;
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateCategory = async (id, patch) => {
    setBusy(true);
    try {
      await apiFetch(`/api/qa/categories/${id}`, {
        method: 'PUT',
        body: JSON.stringify(patch),
      });
      toast.success('Updated category.');
      await loadTaxonomyAndSettings();
    } catch (err) {
      toast.error(err.message || 'Failed to update category.');
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteCategory = async (id) => {
    setBusy(true);
    try {
      await apiFetch(`/api/qa/categories/${id}`, { method: 'DELETE' });
      toast.success('Deleted category.');
      await loadTaxonomyAndSettings();
      return true;
    } catch (err) {
      toast.error(err.message || 'Failed to delete category.');
      return false;
    } finally {
      setBusy(false);
    }
  };

  const handleCreateTag = async (payload) => {
    setBusy(true);
    try {
      await apiFetch('/api/qa/tags', {
        method: 'POST',
        body: JSON.stringify(payload),
      });
      toast.success(`Created tag "#${payload.name}".`);
      await loadTaxonomyAndSettings();
      return true;
    } catch (err) {
      toast.error(err.message || 'Failed to create tag.');
      return false;
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteTag = async (id) => {
    setBusy(true);
    try {
      await apiFetch(`/api/qa/tags/${id}`, { method: 'DELETE' });
      toast.success('Deleted tag.');
      await loadTaxonomyAndSettings();
      return true;
    } catch (err) {
      toast.error(err.message || 'Failed to delete tag.');
      return false;
    } finally {
      setBusy(false);
    }
  };

  const handleSaveSettings = async (payload) => {
    setBusy(true);
    try {
      const updated = await apiFetch('/api/qa/settings', {
        method: 'PUT',
        body: JSON.stringify(payload),
      });
      setSettings(updated);
      toast.success('Saved Community Q&A settings.');
    } catch (err) {
      toast.error(err.message || 'Failed to save Q&A settings.');
    } finally {
      setBusy(false);
    }
  };

  const handlePostHubPanel = async (channelId) => {
    setBusy(true);
    try {
      const res = await apiFetch('/api/actions/setup-qa-panel', {
        method: 'POST',
        body: JSON.stringify({ channel_id: channelId }),
      });
      toast.success(res.message || 'Posted the Q&A Hub panel.');
    } catch (err) {
      toast.error(err.message || 'Failed to post Q&A Hub panel.');
    } finally {
      setBusy(false);
    }
  };

  const pendingTotal = pendingData?.counts?.total_pending ?? 0;
  const pendingQuestionsTotal =
    pendingData?.questions_total ?? pendingData?.counts?.pending_questions ?? 0;
  const pendingAnswersTotal =
    pendingData?.answers_total ?? pendingData?.counts?.pending_answers ?? 0;
  const maxPendingTotal = Math.max(pendingQuestionsTotal, pendingAnswersTotal);

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'pending',
        label: 'Queue',
        value: formatNumber(pendingTotal),
        tone: pendingTotal > 0 ? 'warning' : 'success',
      },
      {
        id: 'questions',
        label: 'Questions',
        value: formatNumber(questionsData?.total ?? 0),
        tone: 'accent',
      },
      {
        id: 'categories',
        label: 'Categories',
        value: formatNumber(categories.length),
        tone: 'neutral',
      },
      {
        id: 'tags',
        label: 'Tags',
        value: formatNumber(tags.length),
        tone: 'neutral',
      },
    ],
    [pendingTotal, questionsData?.total, categories.length, tags.length]
  );

  return (
    <PageGuideLayout
      pageKey="qa"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Community Q&A"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              {canModerate && (
                <button
                  type="button"
                  onClick={handleSyncAllForumReplies}
                  disabled={syncingForumReplies || refreshing}
                  title="Catch up any direct Forum replies, edits, or deletions across all Q&A threads"
                  className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent-soft hover:bg-accent-soft-hover text-accent-ink border border-accent-border disabled:opacity-50"
                >
                  <ArrowPathIcon
                    className={`h-3.5 w-3.5 ${syncingForumReplies ? 'animate-spin' : ''}`}
                    aria-hidden="true"
                  />
                  {syncingForumReplies ? 'Syncing Forum...' : 'Sync Forum Replies'}
                </button>
              )}
              <button
                type="button"
                onClick={refreshAll}
                disabled={refreshing}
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
    >
      <div className="space-y-5">
        {/* Dispatch Header */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section className="grid grid-cols-1 xl:grid-cols-12 divide-y xl:divide-y-0 xl:divide-x divide-line bg-card">
            <div className="xl:col-span-5 p-5 sm:p-6 space-y-1.5">
              <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                Community Q&amp;A
              </h1>
              <p className="text-sm text-ink-secondary leading-relaxed">
                Review pending questions and answers, organize topics and tags, and manage the Discord Q&amp;A Hub.
              </p>
            </div>
            <div className="xl:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              {[
                {
                  key: 'q-pending',
                  label: 'Pending Qs',
                  value: formatNumber(pendingQuestionsTotal),
                  cls: pendingQuestionsTotal > 0 ? 'text-ochre-ink' : 'text-sage-ink',
                  onClick: () => canModerate && setTab('queue'),
                },
                {
                  key: 'a-pending',
                  label: 'Pending Ans',
                  value: formatNumber(pendingAnswersTotal),
                  cls: pendingAnswersTotal > 0 ? 'text-ochre-ink' : 'text-sage-ink',
                  onClick: () => canModerate && setTab('queue'),
                },
                {
                  key: 'cats',
                  label: 'Categories',
                  value: formatNumber(categories.length),
                  cls: 'text-ink',
                  onClick: () => setTab('taxonomy'),
                },
                {
                  key: 'tags',
                  label: 'Tags',
                  value: formatNumber(tags.length),
                  cls: 'text-accent-ink',
                  onClick: () => setTab('taxonomy'),
                },
              ].map((cell) => (
                <button
                  key={cell.key}
                  type="button"
                  onClick={cell.onClick}
                  className="text-left px-4 py-4 hover:bg-hover/70 transition-colors flex flex-col justify-between gap-1.5"
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    {cell.label}
                  </span>
                  <span className={`font-mono text-2xl font-bold tabular-nums ${cell.cls}`}>
                    {cell.value}
                  </span>
                </button>
              ))}
            </div>
          </section>

          {settings && !settings.enabled && (
            <div className="bg-ochre-bg px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-xs text-ochre-ink">
              <p>
                Community Q&amp;A is currently <strong>paused</strong> for members in Discord.{' '}
                {isAdmin
                  ? 'Enable it and pick a Forum channel in Settings & Hub Panel whenever you are ready.'
                  : 'Ask a server admin to enable it in Settings & Hub Panel.'}
              </p>
              {isAdmin && (
                <button
                  type="button"
                  onClick={() => setTab('settings')}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-ochre-border"
                >
                  Configure Now →
                </button>
              )}
            </div>
          )}

          {settings && settings.enabled && (!settings.default_forum_channel_id || categories.length === 0) && (
            <div className="bg-ochre-bg px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-xs text-ochre-ink">
              <p>
                <strong>Finish Q&amp;A setup:</strong>{' '}
                {categories.length === 0
                  ? 'Add at least one question category so members can submit questions.'
                  : 'Choose a Default Q&A Forum channel (or let the bot create one) so approved questions publish automatically in Discord.'}
              </p>
              {isAdmin && (
                <button
                  type="button"
                  onClick={() => setTab(categories.length === 0 ? 'taxonomy' : 'settings')}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-ochre-border"
                >
                  {categories.length === 0 ? 'Add Categories →' : 'Configure Forum →'}
                </button>
              )}
            </div>
          )}
        </div>

        {/* Hairline Navigation Tabs */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Community Q&A sections"
        >
          {qaTabs.map((t, idx) => {
            const selected = tab === t.id;
            return (
              <button
                key={t.id}
                id={`${tabPrefix}-tab-${t.id}`}
                ref={(el) => {
                  tabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                tabIndex={selected ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(
                    e,
                    qaTabs,
                    idx,
                    (next) => setTab(next.id),
                    tabRefs
                  )
                }
                onClick={() => setTab(t.id)}
                className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <span>{t.label}</span>
                {t.id === 'queue' && (
                  <span
                    className={`font-mono px-1.5 py-0.5 rounded text-[11px] font-bold tabular-nums ${
                      pendingTotal > 0
                        ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                        : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {formatNumber(pendingTotal)}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {/* Tab 1: Moderation Queue */}
        {tab === 'queue' && canModerate && (
          <div className="space-y-5">
            {!pendingData && pendingLoading ? (
              <div className="wlm-ledger rounded-xl p-8 text-center text-sm text-ink-muted">
                Loading moderation queue...
              </div>
            ) : !pendingData && pendingError ? (
              <div className="bg-clay-bg border border-clay-border rounded-xl p-6 flex flex-wrap items-center justify-between gap-3 text-sm text-clay-ink">
                <span>Could not load moderation queue: {pendingError}</span>
                <button
                  type="button"
                  onClick={() => loadPending().catch((err) => toast.error(err.message))}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            ) : (
              <>
                {/* Pending Questions */}
                <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                  <div className="bg-inset/35 px-5 py-3 flex items-center justify-between">
                    <h2 className="font-display text-sm font-bold uppercase tracking-[0.06em] text-ink">
                      Pending Questions ({formatNumber(pendingQuestionsTotal)})
                    </h2>
                  </div>
                  {!pendingData || pendingData.questions.length === 0 ? (
                    <div className="bg-card p-6 text-center text-sm text-ink-muted">
                      {pendingOffset > 0 && pendingQuestionsTotal > 0
                        ? 'No pending questions on this page.'
                        : 'All caught up. No questions waiting for review.'}
                    </div>
                  ) : (
                    pendingData.questions.map((q) => {
                      const isSelf =
                        currentUserId && String(q.author_id) === String(currentUserId);
                      return (
                        <div
                          key={q.id}
                          className="bg-card px-5 py-4 space-y-3 hover:bg-hover/50 transition-colors"
                        >
                          <div className="flex flex-wrap items-start justify-between gap-3">
                            <div className="min-w-0 space-y-1">
                              <div className="flex flex-wrap items-center gap-2 text-xs text-ink-muted">
                                <span className="font-mono tabular-nums">#{q.id}</span>
                                <span className="px-2 py-0.5 rounded-md bg-inset border border-line text-ink-secondary">
                                  {q.category_name}
                                </span>
                                {(q.tags || []).map((t) => (
                                  <span
                                    key={t.id}
                                    className="px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border"
                                  >
                                    #{t.name}
                                  </span>
                                ))}
                                <span>
                                  by{' '}
                                  {canModerate ? (
                                    <button
                                      type="button"
                                      onClick={() => openDossier(q.author_id)}
                                      className="text-accent-ink hover:underline font-semibold"
                                    >
                                      {q.author_name}
                                    </button>
                                  ) : (
                                    <span className="text-ink font-medium">{q.author_name}</span>
                                  )}{' '}
                                  ({q.show_author_name ? 'Name shown' : 'Anonymous'})
                                </span>
                                <span>
                                  · <TimeDisplay value={q.created_at} />
                                </span>
                              </div>
                              <button
                                type="button"
                                onClick={() => openQuestionDetail(q.id)}
                                className="text-left text-base font-semibold text-ink hover:text-accent-ink"
                              >
                                {q.title}
                              </button>
                            </div>

                            <div className="flex items-center gap-2 shrink-0">
                              <button
                                type="button"
                                onClick={() => openQuestionDetail(q.id)}
                                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                              >
                                Inspect / Tags
                              </button>
                              <button
                                type="button"
                                disabled={busy || isSelf}
                                title={
                                  isSelf
                                    ? 'You cannot moderate your own question.'
                                    : 'Approve and publish'
                                }
                                onClick={() => handleModerateQuestion(q, 'approved')}
                                className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent disabled:opacity-40"
                              >
                                <CheckCircleIcon className="h-4 w-4" aria-hidden="true" /> Approve
                              </button>
                              <button
                                type="button"
                                disabled={busy || isSelf}
                                title={
                                  isSelf
                                    ? 'You cannot moderate your own question.'
                                    : 'Reject with optional feedback'
                                }
                                onClick={() =>
                                  setRejectTarget({ kind: 'question', id: q.id, item: q, preview: q.title })
                                }
                                className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent disabled:opacity-40"
                              >
                                <XCircleIcon className="h-4 w-4" aria-hidden="true" /> Reject
                              </button>
                            </div>
                          </div>
                          <p className="text-sm text-ink-secondary whitespace-pre-wrap line-clamp-4">
                            {q.body}
                          </p>
                        </div>
                      );
                    })
                  )}
                </section>

                {/* Pending Answers */}
                <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
                  <div className="bg-inset/35 px-5 py-3 flex items-center justify-between">
                    <h2 className="font-display text-sm font-bold uppercase tracking-[0.06em] text-ink">
                      Pending Answers ({formatNumber(pendingAnswersTotal)})
                    </h2>
                  </div>
                  {!pendingData || pendingData.answers.length === 0 ? (
                    <div className="bg-card p-6 text-center text-sm text-ink-muted">
                      {pendingOffset > 0 && pendingAnswersTotal > 0
                        ? 'No pending answers on this page.'
                        : 'No answers waiting for review.'}
                    </div>
                  ) : (
                    pendingData.answers.map((ans) => {
                      const isSelf =
                        currentUserId && String(ans.author_id) === String(currentUserId);
                      return (
                        <div
                          key={ans.id}
                          className="bg-card px-5 py-4 space-y-2.5 hover:bg-hover/50 transition-colors"
                        >
                          <div className="flex flex-wrap items-start justify-between gap-3">
                            <div className="min-w-0 space-y-1">
                              <p className="text-xs text-ink-muted">
                                Answer <span className="font-mono tabular-nums">#{ans.id}</span> on{' '}
                                <button
                                  type="button"
                                  onClick={() => openQuestionDetail(ans.question_id)}
                                  className="text-accent-ink hover:underline font-semibold"
                                >
                                  #{ans.question_id} · {ans.question_title}
                                </button>
                              </p>
                              <p className="text-xs text-ink-muted">
                                Submitted by{' '}
                                {canModerate ? (
                                  <button
                                    type="button"
                                    onClick={() => openDossier(ans.author_id)}
                                    className="text-accent-ink hover:underline font-semibold"
                                  >
                                    {ans.author_name}
                                  </button>
                                ) : (
                                  <span className="text-ink font-medium">{ans.author_name}</span>
                                )}{' '}
                                ({ans.show_author_name ? 'Name shown' : 'Anonymous'}) ·{' '}
                                <TimeDisplay value={ans.created_at} />
                              </p>
                            </div>
                            <div className="flex items-center gap-2 shrink-0">
                              <button
                                type="button"
                                disabled={busy || isSelf}
                                title={isSelf ? 'You cannot moderate your own answer.' : 'Approve answer'}
                                onClick={() => handleModerateAnswer(ans, 'approved')}
                                className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill text-on-accent disabled:opacity-40"
                              >
                                <CheckCircleIcon className="h-4 w-4" aria-hidden="true" /> Approve
                              </button>
                              <button
                                type="button"
                                disabled={busy || isSelf}
                                title={isSelf ? 'You cannot moderate your own answer.' : 'Reject answer'}
                                onClick={() =>
                                  setRejectTarget({
                                    kind: 'answer',
                                    id: ans.id,
                                    item: ans,
                                    preview: `On "${ans.question_title}"`,
                                  })
                                }
                                className="wlm-pressable inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent disabled:opacity-40"
                              >
                                <XCircleIcon className="h-4 w-4" aria-hidden="true" /> Reject
                              </button>
                            </div>
                          </div>
                          <p className="text-sm text-ink whitespace-pre-wrap">{ans.body}</p>
                        </div>
                      );
                    })
                  )}
                </section>

                {maxPendingTotal > PENDING_PAGE_SIZE && (
                  <div className="wlm-ledger rounded-xl px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
                    <span className="font-mono tabular-nums">
                      Page {Math.floor(pendingOffset / PENDING_PAGE_SIZE) + 1} of{' '}
                      {Math.ceil(maxPendingTotal / PENDING_PAGE_SIZE)} ({formatNumber(pendingTotal)} pending total)
                    </span>
                    <div className="flex gap-2">
                      <button
                        type="button"
                        disabled={pendingOffset === 0 || pendingLoading}
                        onClick={() => setPendingOffset((o) => Math.max(0, o - PENDING_PAGE_SIZE))}
                        className="wlm-pressable px-3 py-1 rounded-lg bg-canvas hover:bg-hover text-ink border border-line font-semibold disabled:opacity-40"
                      >
                        Prev
                      </button>
                      <button
                        type="button"
                        disabled={pendingOffset + PENDING_PAGE_SIZE >= maxPendingTotal || pendingLoading}
                        onClick={() => setPendingOffset((o) => o + PENDING_PAGE_SIZE)}
                        className="wlm-pressable px-3 py-1 rounded-lg bg-canvas hover:bg-hover text-ink border border-line font-semibold disabled:opacity-40"
                      >
                        Next
                      </button>
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        )}

        {/* Tab 2: All Questions */}
        {tab === 'questions' && (
          <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
            <div className="flex flex-wrap items-center gap-3 bg-inset/40 px-4 sm:px-5 py-3.5">
              <div className="relative flex-1 min-w-[220px]">
                <MagnifyingGlassIcon
                  className="h-4 w-4 text-ink-muted absolute left-3 top-1/2 -translate-y-1/2"
                  aria-hidden="true"
                />
                <input
                  type="search"
                  value={searchText}
                  onChange={(e) => {
                    setSearchText(e.target.value);
                    setOffset(0);
                  }}
                  placeholder="Full-text search titles and details..."
                  className="w-full pl-9 pr-3 py-2 rounded-lg bg-card border border-line text-sm text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <select
                value={statusFilter}
                onChange={(e) => {
                  setStatusFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
              >
                <option value="">All Statuses</option>
                {canModerate && <option value="pending">Pending</option>}
                <option value="approved">Approved</option>
                {canModerate && <option value="rejected">Rejected</option>}
                <option value="closed">Closed</option>
              </select>

              <select
                value={categoryFilter}
                onChange={(e) => {
                  setCategoryFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink"
              >
                <option value="">All Categories</option>
                {categories.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>

              <select
                value={searchText.trim() ? '' : tagFilter}
                disabled={Boolean(searchText.trim())}
                title={
                  searchText.trim()
                    ? 'Tag filtering is paused while full-text search is active.'
                    : 'Filter by tag'
                }
                onChange={(e) => {
                  setTagFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink disabled:opacity-40"
              >
                <option value="">{searchText.trim() ? 'All Tags (paused during search)' : 'All Tags'}</option>
                {tags.map((t) => (
                  <option key={t.id} value={t.id}>
                    #{t.name}
                  </option>
                ))}
              </select>
            </div>
            {searchText.trim() && tagFilter && (
              <p className="bg-ochre-bg px-5 py-2 text-xs text-ochre-ink">
                Tag filter is temporarily paused while full-text search is active. Clear the search box to filter by tag again.
              </p>
            )}

            {!questionsData && questionsLoading ? (
              <div className="bg-card p-8 text-center text-sm text-ink-muted">
                Loading questions...
              </div>
            ) : !questionsData && questionsError ? (
              <div className="bg-clay-bg p-6 flex flex-wrap items-center justify-between gap-3 text-sm text-clay-ink">
                <span>Could not load questions: {questionsError}</span>
                <button
                  type="button"
                  onClick={() => loadQuestions().catch((err) => toast.error(err.message))}
                  className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            ) : !questionsData || questionsData.questions.length === 0 ? (
              <div className="bg-card p-8 text-center text-sm text-ink-muted">
                No questions match the current filters.
              </div>
            ) : (
              <div className="divide-y divide-line bg-card">
                {questionsData.questions.map((q) => (
                  <button
                    key={q.id}
                    type="button"
                    onClick={() => openQuestionDetail(q.id)}
                    className="w-full text-left px-4 sm:px-5 py-3.5 hover:bg-hover/60 transition-colors flex flex-wrap items-center justify-between gap-3"
                  >
                    <div className="min-w-0 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-xs font-mono text-ink-muted tabular-nums">#{q.id}</span>
                        <StatusBadge status={q.status} />
                        <span className="text-xs text-ink-muted">{q.category_name}</span>
                        {(q.tags || []).map((t) => (
                          <span
                            key={t.id}
                            className="text-xs px-2 py-0.5 rounded-md bg-accent-soft text-accent-ink border border-accent-border"
                          >
                            #{t.name}
                          </span>
                        ))}
                      </div>
                      <p className="text-sm font-semibold text-ink truncate">{q.title}</p>
                      <p className="text-xs text-ink-muted">
                        by {q.author_name} ({q.show_author_name ? 'Name shown' : 'Anonymous'}) ·{' '}
                        <TimeDisplay value={q.created_at} />
                      </p>
                    </div>
                    <div className="flex items-center gap-4 font-mono text-xs text-ink-secondary shrink-0 tabular-nums">
                      <span>{q.vote_score} votes</span>
                      <span>{q.answer_count} ans</span>
                      <span>{q.view_count} views</span>
                      {q.accepted_answer_id && (
                        <span className="px-1.5 py-0.5 rounded bg-sage-bg text-sage-ink border border-sage-border font-semibold">
                          SOLVED
                        </span>
                      )}
                    </div>
                  </button>
                ))}
              </div>
            )}

            {questionsData && questionsData.total > PAGE_SIZE && (
              <div className="bg-inset/35 px-4 sm:px-5 py-3 flex items-center justify-between text-xs text-ink-muted">
                <span className="font-mono tabular-nums">
                  Showing {offset + 1}-{Math.min(offset + PAGE_SIZE, questionsData.total)} of{' '}
                  {formatNumber(questionsData.total)}
                </span>
                <div className="flex gap-2">
                  <button
                    type="button"
                    disabled={offset === 0}
                    onClick={() => setOffset((o) => Math.max(0, o - PAGE_SIZE))}
                    className="wlm-pressable px-3 py-1 rounded-lg bg-card hover:bg-hover text-ink border border-line font-semibold disabled:opacity-40"
                  >
                    Prev
                  </button>
                  <button
                    type="button"
                    disabled={offset + PAGE_SIZE >= questionsData.total}
                    onClick={() => setOffset((o) => o + PAGE_SIZE)}
                    className="wlm-pressable px-3 py-1 rounded-lg bg-card hover:bg-hover text-ink border border-line font-semibold disabled:opacity-40"
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* Tab 3: Categories & Tags */}
        {tab === 'taxonomy' && (
          <QaTaxonomyTab
            categories={categories}
            tags={tags}
            forumChannels={forumChannels}
            isAdmin={isAdmin}
            busy={busy}
            onCreateCategory={handleCreateCategory}
            onUpdateCategory={handleUpdateCategory}
            onDeleteCategory={handleDeleteCategory}
            onCreateTag={handleCreateTag}
            onDeleteTag={handleDeleteTag}
          />
        )}

        {/* Tab 4: Settings & Hub Panel */}
        {tab === 'settings' && isAdmin && (
          <QaSettingsTab
            settings={settings}
            textChannels={textChannels}
            forumChannels={forumChannels}
            roles={roles}
            busy={busy}
            onSaveSettings={handleSaveSettings}
            onPostHubPanel={handlePostHubPanel}
          />
        )}
      </div>

      {/* Modals */}
      <QuestionDetailModal
        detail={detailData}
        loading={detailLoading}
        allTags={tags}
        canModerate={canModerate}
        currentUserId={currentUserId}
        busy={busy}
        onClose={() => setDetailData(null)}
        onOpenDossier={canModerate ? openDossier : null}
        onApproveQuestion={(q) => handleModerateQuestion(q, 'approved')}
        onRejectQuestion={(q) =>
          setRejectTarget({ kind: 'question', id: q.id, item: q, preview: q.title })
        }
        onCloseQuestion={(q) => setCloseTarget(q)}
        onSaveTags={handleSaveQuestionTags}
        onSyncForum={handleSyncForum}
        onApproveAnswer={(ans) => handleModerateAnswer(ans, 'approved')}
        onRejectAnswer={(ans) =>
          setRejectTarget({
            kind: 'answer',
            id: ans.id,
            item: ans,
            preview: `Answer #${ans.id}`,
          })
        }
        onModerateResponseAction={(mode, question, answer) =>
          setResponseModAction({ mode, question, answer })
        }
      />

      <RejectFeedbackModal
        target={rejectTarget}
        busy={busy}
        onCancel={() => setRejectTarget(null)}
        onSubmit={(reason, deleteDiscordMessage) => {
          if (rejectTarget.kind === 'question') {
            handleModerateQuestion(rejectTarget.item, 'rejected', reason);
          } else {
            handleModerateAnswer(
              rejectTarget.item,
              'rejected',
              reason,
              deleteDiscordMessage
            );
          }
        }}
      />

      <CloseQuestionModal
        question={closeTarget}
        busy={busy}
        onCancel={() => setCloseTarget(null)}
        onSubmit={handleCloseQuestion}
      />

      <QaResponseModerationModal
        action={responseModAction}
        onClose={() => setResponseModAction(null)}
        onComplete={handleResponseModComplete}
      />
    </PageGuideLayout>
  );
}

export default CommunityQa;
