import React, { useCallback, useEffect, useState } from 'react';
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
import TimeDisplay from '../components/TimeDisplay';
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
      await apiFetch(`/api/qa/questions/${question.id}/moderate`, {
        method: 'POST',
        body: JSON.stringify({ status, reason }),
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
      toast.error(err.message || 'Failed to moderate question.');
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

  return (
    <PageGuideLayout
      pageKey="qa"
      title="Community Q&A"
      subtitle="Review pending questions and answers, organize topics and tags, and manage the Discord Q&A Hub."
      actions={
        <div className="flex flex-wrap items-center gap-2">
          {canModerate && (
            <button
              type="button"
              onClick={handleSyncAllForumReplies}
              disabled={syncingForumReplies || refreshing}
              title="Catch up any direct Forum replies, edits, or deletions across all Q&A threads"
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-sm bg-indigo-600/20 hover:bg-indigo-600/30 text-indigo-200 border border-indigo-500/40 disabled:opacity-50"
            >
              <ArrowPathIcon
                className={`h-4 w-4 ${syncingForumReplies ? 'animate-spin' : ''}`}
              />
              {syncingForumReplies ? 'Syncing Forum…' : 'Sync Forum Replies'}
            </button>
          )}
          <button
            type="button"
            onClick={refreshAll}
            disabled={refreshing}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-sm bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700 disabled:opacity-50"
          >
            <ArrowPathIcon className={`h-4 w-4 ${refreshing ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>
      }
    >
      <div className="space-y-6">
        {settings && !settings.enabled && (
          <div className="bg-amber-900/40 border border-amber-600/50 rounded-xl px-4 py-3 text-sm text-amber-200">
            Community Q&amp;A is currently <strong>paused</strong> for members in Discord.{' '}
            {isAdmin ? (
              <>
                Re-enable it in the <strong>Settings &amp; Hub Panel</strong> tab whenever you&apos;re ready.
              </>
            ) : (
              <>Ask a server admin to re-enable it in Settings &amp; Hub Panel.</>
            )}
          </div>
        )}

        {/* Navigation Tabs */}
        <div className="flex flex-wrap gap-2 border-b border-gray-800 pb-3" role="tablist">
          {canModerate && (
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'queue'}
              onClick={() => setTab('queue')}
              className={`inline-flex items-center gap-2 px-4 py-2 rounded-lg text-sm font-medium transition ${
                tab === 'queue'
                  ? 'bg-indigo-600 text-white'
                  : 'bg-gray-800/70 text-gray-300 hover:text-white hover:bg-gray-800'
              }`}
            >
              Moderation Queue
              <span
                className={`px-2 py-0.5 rounded-full text-xs font-semibold ${
                  pendingTotal > 0
                    ? 'bg-amber-500 text-gray-950'
                    : 'bg-gray-700 text-gray-300'
                }`}
              >
                {pendingTotal}
              </span>
            </button>
          )}
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'questions'}
            onClick={() => setTab('questions')}
            className={`px-4 py-2 rounded-lg text-sm font-medium transition ${
              tab === 'questions'
                ? 'bg-indigo-600 text-white'
                : 'bg-gray-800/70 text-gray-300 hover:text-white hover:bg-gray-800'
            }`}
          >
            All Questions
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'taxonomy'}
            onClick={() => setTab('taxonomy')}
            className={`px-4 py-2 rounded-lg text-sm font-medium transition ${
              tab === 'taxonomy'
                ? 'bg-indigo-600 text-white'
                : 'bg-gray-800/70 text-gray-300 hover:text-white hover:bg-gray-800'
            }`}
          >
            Categories &amp; Tags
          </button>
          {isAdmin && (
            <button
              type="button"
              role="tab"
              aria-selected={tab === 'settings'}
              onClick={() => setTab('settings')}
              className={`px-4 py-2 rounded-lg text-sm font-medium transition ${
                tab === 'settings'
                  ? 'bg-indigo-600 text-white'
                  : 'bg-gray-800/70 text-gray-300 hover:text-white hover:bg-gray-800'
              }`}
            >
              Settings &amp; Hub Panel
            </button>
          )}
        </div>

        {/* Tab 1: Moderation Queue */}
        {tab === 'queue' && canModerate && (
          <div className="space-y-6">
            {!pendingData && pendingLoading ? (
              <div className="bg-gray-800/40 border border-gray-800 rounded-xl p-8 text-center text-sm text-gray-400">
                Loading moderation queue…
              </div>
            ) : !pendingData && pendingError ? (
              <div className="bg-red-950/40 border border-red-700/60 rounded-xl p-6 flex flex-wrap items-center justify-between gap-3 text-sm text-red-200">
                <span>Could not load moderation queue: {pendingError}</span>
                <button
                  type="button"
                  onClick={() => loadPending().catch((err) => toast.error(err.message))}
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            ) : (
              <>
                {/* Pending Questions */}
                <section className="space-y-3">
                  <h2 className="text-base font-semibold text-white">
                    Pending Questions ({pendingQuestionsTotal})
                  </h2>
                  {!pendingData || pendingData.questions.length === 0 ? (
                    <div className="bg-gray-800/40 border border-gray-800 rounded-xl p-6 text-center text-sm text-gray-400">
                      {pendingOffset > 0 && pendingQuestionsTotal > 0
                        ? 'No pending questions on this page.'
                        : 'All caught up — no questions waiting for review.'}
                    </div>
                  ) : (
                    <div className="space-y-3">
                      {pendingData.questions.map((q) => {
                        const isSelf =
                          currentUserId && String(q.author_id) === String(currentUserId);
                        return (
                          <div
                            key={q.id}
                            className="bg-gray-800/60 border border-gray-700/80 rounded-xl p-4 space-y-3"
                          >
                            <div className="flex flex-wrap items-start justify-between gap-3">
                              <div className="min-w-0 space-y-1">
                                <div className="flex flex-wrap items-center gap-2 text-xs text-gray-400">
                                  <span className="font-mono">#{q.id}</span>
                                  <span className="px-2 py-0.5 rounded bg-gray-900 border border-gray-700 text-gray-300">
                                    {q.category_name}
                                  </span>
                                  {(q.tags || []).map((t) => (
                                    <span
                                      key={t.id}
                                      className="px-2 py-0.5 rounded-full bg-indigo-600/20 text-indigo-200 border border-indigo-500/30"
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
                                        className="text-indigo-300 hover:underline font-medium"
                                      >
                                        {q.author_name}
                                      </button>
                                    ) : (
                                      <span className="text-gray-200 font-medium">{q.author_name}</span>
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
                                  className="text-left text-base font-semibold text-white hover:text-indigo-300"
                                >
                                  {q.title}
                                </button>
                              </div>

                              <div className="flex items-center gap-2 shrink-0">
                                <button
                                  type="button"
                                  onClick={() => openQuestionDetail(q.id)}
                                  className="px-3 py-1.5 rounded-lg text-xs font-medium bg-gray-800 hover:bg-gray-700 text-gray-200 border border-gray-700"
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
                                  className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-40"
                                >
                                  <CheckCircleIcon className="h-4 w-4" /> Approve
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
                                  className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-40"
                                >
                                  <XCircleIcon className="h-4 w-4" /> Reject
                                </button>
                              </div>
                            </div>
                            <p className="text-sm text-gray-200 whitespace-pre-wrap line-clamp-4">
                              {q.body}
                            </p>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>

                {/* Pending Answers */}
                <section className="space-y-3">
                  <h2 className="text-base font-semibold text-white">
                    Pending Answers ({pendingAnswersTotal})
                  </h2>
                  {!pendingData || pendingData.answers.length === 0 ? (
                    <div className="bg-gray-800/40 border border-gray-800 rounded-xl p-6 text-center text-sm text-gray-400">
                      {pendingOffset > 0 && pendingAnswersTotal > 0
                        ? 'No pending answers on this page.'
                        : 'No answers waiting for review.'}
                    </div>
                  ) : (
                    <div className="space-y-3">
                      {pendingData.answers.map((ans) => {
                        const isSelf =
                          currentUserId && String(ans.author_id) === String(currentUserId);
                        return (
                          <div
                            key={ans.id}
                            className="bg-gray-800/60 border border-gray-700/80 rounded-xl p-4 space-y-2.5"
                          >
                            <div className="flex flex-wrap items-start justify-between gap-3">
                              <div className="min-w-0 space-y-1">
                                <p className="text-xs text-gray-400">
                                  Answer <span className="font-mono">#{ans.id}</span> on{' '}
                                  <button
                                    type="button"
                                    onClick={() => openQuestionDetail(ans.question_id)}
                                    className="text-indigo-300 hover:underline font-medium"
                                  >
                                    #{ans.question_id} — {ans.question_title}
                                  </button>
                                </p>
                                <p className="text-xs text-gray-400">
                                  Submitted by{' '}
                                  {canModerate ? (
                                    <button
                                      type="button"
                                      onClick={() => openDossier(ans.author_id)}
                                      className="text-indigo-300 hover:underline font-medium"
                                    >
                                      {ans.author_name}
                                    </button>
                                  ) : (
                                    <span className="text-gray-200 font-medium">{ans.author_name}</span>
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
                                  className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-emerald-600 hover:bg-emerald-500 text-white disabled:opacity-40"
                                >
                                  <CheckCircleIcon className="h-4 w-4" /> Approve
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
                                  className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg text-xs font-medium bg-rose-600 hover:bg-rose-500 text-white disabled:opacity-40"
                                >
                                  <XCircleIcon className="h-4 w-4" /> Reject
                                </button>
                              </div>
                            </div>
                            <p className="text-sm text-gray-100 whitespace-pre-wrap">{ans.body}</p>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>

                {maxPendingTotal > PENDING_PAGE_SIZE && (
                  <div className="flex items-center justify-between px-4 py-3 rounded-xl bg-gray-800/50 border border-gray-800 text-xs text-gray-400">
                    <span>
                      Page {Math.floor(pendingOffset / PENDING_PAGE_SIZE) + 1} of{' '}
                      {Math.ceil(maxPendingTotal / PENDING_PAGE_SIZE)} ({pendingTotal} pending total)
                    </span>
                    <div className="flex gap-2">
                      <button
                        type="button"
                        disabled={pendingOffset === 0 || pendingLoading}
                        onClick={() => setPendingOffset((o) => Math.max(0, o - PENDING_PAGE_SIZE))}
                        className="px-3 py-1 rounded bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
                      >
                        Prev
                      </button>
                      <button
                        type="button"
                        disabled={pendingOffset + PENDING_PAGE_SIZE >= maxPendingTotal || pendingLoading}
                        onClick={() => setPendingOffset((o) => o + PENDING_PAGE_SIZE)}
                        className="px-3 py-1 rounded bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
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
          <div className="space-y-4">
            <div className="flex flex-wrap items-center gap-3 bg-gray-800/50 border border-gray-800 rounded-xl p-3.5">
              <div className="relative flex-1 min-w-[220px]">
                <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2" />
                <input
                  type="search"
                  value={searchText}
                  onChange={(e) => {
                    setSearchText(e.target.value);
                    setOffset(0);
                  }}
                  placeholder="Full-text search titles and details…"
                  className="w-full pl-9 pr-3 py-2 rounded-lg bg-gray-900 border border-gray-700 text-sm text-white placeholder-gray-500 focus-visible:ring-2 focus-visible:ring-accent"
                />
              </div>

              <select
                value={statusFilter}
                onChange={(e) => {
                  setStatusFilter(e.target.value);
                  setOffset(0);
                }}
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white"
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
                className="rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white disabled:opacity-40"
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
              <p className="text-xs text-amber-300/90 px-1">
                Tag filter is temporarily paused while full-text search is active. Clear the search box to filter by tag again.
              </p>
            )}

            {!questionsData && questionsLoading ? (
              <div className="bg-gray-800/40 border border-gray-800 rounded-xl p-8 text-center text-sm text-gray-400">
                Loading questions…
              </div>
            ) : !questionsData && questionsError ? (
              <div className="bg-red-950/40 border border-red-700/60 rounded-xl p-6 flex flex-wrap items-center justify-between gap-3 text-sm text-red-200">
                <span>Could not load questions: {questionsError}</span>
                <button
                  type="button"
                  onClick={() => loadQuestions().catch((err) => toast.error(err.message))}
                  className="px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
                >
                  Retry
                </button>
              </div>
            ) : !questionsData || questionsData.questions.length === 0 ? (
              <div className="bg-gray-800/40 border border-gray-800 rounded-xl p-8 text-center text-sm text-gray-400">
                No questions match the current filters.
              </div>
            ) : (
              <div className="bg-gray-800/50 border border-gray-800 rounded-xl overflow-hidden">
                <div className="divide-y divide-gray-800">
                  {questionsData.questions.map((q) => (
                    <button
                      key={q.id}
                      type="button"
                      onClick={() => openQuestionDetail(q.id)}
                      className="w-full text-left px-4 py-3.5 hover:bg-gray-800/80 transition flex flex-wrap items-center justify-between gap-3"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-xs font-mono text-gray-400">#{q.id}</span>
                          <StatusBadge status={q.status} />
                          <span className="text-xs text-gray-400">{q.category_name}</span>
                          {(q.tags || []).map((t) => (
                            <span
                              key={t.id}
                              className="text-xs px-2 py-0.5 rounded-full bg-indigo-600/20 text-indigo-200 border border-indigo-500/30"
                            >
                              #{t.name}
                            </span>
                          ))}
                        </div>
                        <p className="text-sm font-medium text-white truncate">{q.title}</p>
                        <p className="text-xs text-gray-400">
                          by {q.author_name} ({q.show_author_name ? 'Name shown' : 'Anonymous'}) ·{' '}
                          <TimeDisplay value={q.created_at} />
                        </p>
                      </div>
                      <div className="flex items-center gap-4 text-xs text-gray-300 shrink-0">
                        <span>▲ {q.vote_score}</span>
                        <span>💬 {q.answer_count}</span>
                        <span>👀 {q.view_count}</span>
                        {q.accepted_answer_id && (
                          <span className="text-emerald-400 font-medium">✓ Solved</span>
                        )}
                      </div>
                    </button>
                  ))}
                </div>

                {questionsData.total > PAGE_SIZE && (
                  <div className="flex items-center justify-between px-4 py-3 border-t border-gray-800 text-xs text-gray-400">
                    <span>
                      Showing {offset + 1}–{Math.min(offset + PAGE_SIZE, questionsData.total)} of{' '}
                      {questionsData.total}
                    </span>
                    <div className="flex gap-2">
                      <button
                        type="button"
                        disabled={offset === 0}
                        onClick={() => setOffset((o) => Math.max(0, o - PAGE_SIZE))}
                        className="px-3 py-1 rounded bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
                      >
                        Prev
                      </button>
                      <button
                        type="button"
                        disabled={offset + PAGE_SIZE >= questionsData.total}
                        onClick={() => setOffset((o) => o + PAGE_SIZE)}
                        className="px-3 py-1 rounded bg-gray-800 hover:bg-gray-700 text-gray-200 disabled:opacity-40"
                      >
                        Next
                      </button>
                    </div>
                  </div>
                )}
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
