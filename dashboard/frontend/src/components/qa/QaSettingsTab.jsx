import React, { useEffect, useId, useState } from 'react';
import { PaperAirplaneIcon } from '@heroicons/react/24/outline';
import { ChannelPicker, RolePicker } from '../pickers';

export default function QaSettingsTab({
  settings,
  busy,
  onSaveSettings,
  onPostHubPanel,
}) {
  const [form, setForm] = useState(null);
  const [panelChannelId, setPanelChannelId] = useState('');
  const fieldId = useId();

  useEffect(() => {
    if (settings) {
      setForm({
        enabled: Boolean(settings.enabled),
        public_web_enabled: settings.public_web_enabled ?? true,
        mod_alert_channel_id: settings.mod_alert_channel_id || '',
        helper_channel_id: settings.helper_channel_id || '',
        helper_role_id: settings.helper_role_id || '',
        default_forum_channel_id: settings.default_forum_channel_id || '',
        forum_sync_enabled: settings.forum_sync_enabled ?? true,
        forum_auto_archive_on_close: settings.forum_auto_archive_on_close ?? true,
        escalation_enabled: Boolean(settings.escalation_enabled),
        xp_awards_enabled: Boolean(settings.xp_awards_enabled),
        xp_accepted_answer: settings.xp_accepted_answer ?? 25,
        xp_highly_voted_question: settings.xp_highly_voted_question ?? 10,
        xp_highly_voted_answer: settings.xp_highly_voted_answer ?? 15,
        highly_voted_question_threshold: settings.highly_voted_question_threshold ?? 5,
        highly_voted_answer_threshold: settings.highly_voted_answer_threshold ?? 3,
        questions_per_day: settings.questions_per_day ?? 5,
        answers_per_day: settings.answers_per_day ?? 20,
      });
    }
  }, [settings]);

  if (!form) {
    return <p className="text-sm text-ink-muted py-4">Loading Q&amp;A settings...</p>;
  }

  const update = (key, val) => setForm((prev) => ({ ...prev, [key]: val }));

  const handleSubmit = (e) => {
    e.preventDefault();
    onSaveSettings({
      ...form,
      public_web_enabled: Boolean(form.public_web_enabled),
      mod_alert_channel_id: form.mod_alert_channel_id || null,
      helper_channel_id: form.helper_channel_id || null,
      helper_role_id: form.helper_role_id || null,
      default_forum_channel_id: form.default_forum_channel_id || null,
      forum_sync_enabled: Boolean(form.forum_sync_enabled),
      forum_auto_archive_on_close: Boolean(form.forum_auto_archive_on_close),
      xp_accepted_answer: Number(form.xp_accepted_answer),
      xp_highly_voted_question: Number(form.xp_highly_voted_question),
      xp_highly_voted_answer: Number(form.xp_highly_voted_answer),
      highly_voted_question_threshold: Number(form.highly_voted_question_threshold),
      highly_voted_answer_threshold: Number(form.highly_voted_answer_threshold),
      questions_per_day: Number(form.questions_per_day),
      answers_per_day: Number(form.answers_per_day),
    });
  };

  return (
    <div className="space-y-6">
      {/* Permanent Q&A Hub Panel launcher */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-accent-soft/55 px-5 py-4">
          <h2 className="font-display text-base font-bold text-ink">
            Post Permanent Q&amp;A Hub Panel
          </h2>
          <p className="text-xs text-ink-secondary mt-0.5">
            Posts one standing card in a Discord channel with persistent <strong>Ask a Question</strong>,{' '}
            <strong>Browse Q&amp;A</strong>, and <strong>My Questions</strong> buttons (just like the waiting-room pronoun panel).
          </p>
        </div>
        <div className="bg-card px-5 py-4 flex flex-wrap items-center gap-3">
          <div className="flex-1 min-w-[240px]">
            <ChannelPicker
              ariaLabel="Channel for permanent Q&A Hub Panel"
              value={panelChannelId}
              onChange={setPanelChannelId}
              kind="text"
              preset="qa_panel"
              emptyLabel="Choose a Discord channel..."
            />
          </div>
          <button
            type="button"
            disabled={busy || !panelChannelId}
            onClick={() => onPostHubPanel(panelChannelId)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            <PaperAirplaneIcon className="h-4 w-4" aria-hidden="true" /> Post Hub Panel
          </button>
        </div>
      </section>

      {/* Main Q&A Settings form */}
      <form
        onSubmit={handleSubmit}
        className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line"
      >
        <div className="bg-card px-5 py-4 flex flex-wrap items-center justify-between gap-4">
          <div>
            <h2 className="font-display text-base font-bold text-ink">Q&amp;A System Controls</h2>
            <p className="text-xs text-ink-muted mt-0.5">
              Configure channels, daily limits, stale escalation, and optional XP awards.
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-4">
            <label className="inline-flex items-center gap-2 text-sm font-semibold text-ink cursor-pointer select-none">
              <input
                type="checkbox"
                checked={form.enabled}
                onChange={(e) => update('enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Q&amp;A Enabled
            </label>
            <label className="inline-flex items-center gap-2 text-sm font-semibold text-ink cursor-pointer select-none">
              <input
                type="checkbox"
                checked={form.public_web_enabled}
                onChange={(e) => update('public_web_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Public Q&amp;A API Enabled
            </label>
          </div>
        </div>

        <div className="bg-card p-5 grid grid-cols-1 md:grid-cols-3 gap-4">
          <ChannelPicker
            id={`${fieldId}-mod-alert`}
            label="Staff Moderation Alert Channel"
            value={form.mod_alert_channel_id}
            onChange={(val) => update('mod_alert_channel_id', val)}
            kind="text"
            preset="qa_mod_alert"
            emptyLabel="None (Dashboard queue only)"
            helperText="Posts Approve / Reject cards whenever new questions or answers arrive."
          />

          <ChannelPicker
            id={`${fieldId}-helper-ch`}
            label="Stale Question Helper Channel"
            value={form.helper_channel_id}
            onChange={(val) => update('helper_channel_id', val)}
            kind="text"
            preset="qa_helper"
            emptyLabel="None"
            helperText="Receives 24h / 48h / 72h alerts for unanswered approved questions."
          />

          <RolePicker
            id={`${fieldId}-helper-role`}
            label="Helper Role to Ping (optional)"
            value={form.helper_role_id}
            onChange={(val) => update('helper_role_id', val)}
            filterMode="default"
            preset="qa_helper"
            emptyLabel="No role ping"
            helperText="Pinged at 24h and 72h escalation tiers."
          />
        </div>

        {/* Discord Forum Integration */}
        <div className="bg-card p-5 space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="max-w-2xl">
              <h3 className="font-display text-sm font-bold text-ink">Discord Forum Integration</h3>
              <p className="text-xs text-ink-muted mt-0.5">
                Automatically publishes approved questions as Forum posts with synced status &amp; topic tags, inline vote/answer buttons, bot-posted anonymous answers, and automatic recording of direct member text replies (including edits and deletes). You can also set per-category Forum overrides in <strong>Categories &amp; Tags</strong>.
              </p>
            </div>
            <label className="inline-flex items-center gap-2 text-sm font-semibold text-ink cursor-pointer select-none">
              <input
                type="checkbox"
                checked={form.forum_sync_enabled}
                onChange={(e) => update('forum_sync_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Enable Forum Publishing
            </label>
          </div>

          <div
            className={`grid grid-cols-1 md:grid-cols-2 gap-4 transition-opacity ${
              form.forum_sync_enabled ? 'opacity-100' : 'opacity-50'
            }`}
          >
            <ChannelPicker
              id={`${fieldId}-forum-ch`}
              label="Default Q&A Forum Channel"
              value={form.default_forum_channel_id}
              onChange={(val) => update('default_forum_channel_id', val)}
              kind="forum"
              preset="qa_forum"
              emptyLabel="None (Hub & slash commands only)"
              helperText="Need a Forum channel? Use the bot setup action in the picker to create #community-qa with starter tags and safe thread-reply permissions automatically."
            />

            <div className="flex items-center">
              <label className="inline-flex items-start gap-2.5 text-sm text-ink cursor-pointer">
                <input
                  type="checkbox"
                  checked={form.forum_auto_archive_on_close}
                  onChange={(e) => update('forum_auto_archive_on_close', e.target.checked)}
                  className="mt-0.5 h-4 w-4 rounded border-line bg-card accent-accent"
                />
                <span>
                  Auto-lock &amp; archive Forum thread when a question is closed
                  <span className="block text-xs text-ink-muted">
                    Applies the <code className="font-mono text-accent-ink">Closed</code> tag and prevents new thread replies automatically.
                  </span>
                </span>
              </label>
            </div>
          </div>
        </div>

        <div className="bg-card p-5 grid grid-cols-1 sm:grid-cols-2 gap-4">
          <div>
            <label htmlFor={`${fieldId}-q-per-day`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Max Questions per Member (24h)
            </label>
            <input
              id={`${fieldId}-q-per-day`}
              type="number"
              min={1}
              max={100}
              value={form.questions_per_day}
              onChange={(e) => update('questions_per_day', e.target.value)}
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
          <div>
            <label htmlFor={`${fieldId}-a-per-day`} className="block text-xs font-semibold text-ink-secondary mb-1.5">
              Max Answers per Member (24h)
            </label>
            <input
              id={`${fieldId}-a-per-day`}
              type="number"
              min={1}
              max={200}
              value={form.answers_per_day}
              onChange={(e) => update('answers_per_day', e.target.value)}
              className="w-full rounded-lg bg-canvas border border-line px-3 py-2 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
            />
          </div>
        </div>

        <div className="bg-card p-5 space-y-4">
          <div className="flex flex-wrap gap-6">
            <label className="inline-flex items-center gap-2 text-sm font-medium text-ink cursor-pointer select-none">
              <input
                type="checkbox"
                checked={form.escalation_enabled}
                onChange={(e) => update('escalation_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Enable Stale Question Escalation (24h / 48h / 72h)
            </label>
            <label className="inline-flex items-center gap-2 text-sm font-medium text-ink cursor-pointer select-none">
              <input
                type="checkbox"
                checked={form.xp_awards_enabled}
                onChange={(e) => update('xp_awards_enabled', e.target.checked)}
                className="h-4 w-4 rounded border-line bg-card accent-accent"
              />
              Enable Q&amp;A XP Awards
            </label>
          </div>

          <div
            className={`grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3 transition-opacity ${
              form.xp_awards_enabled ? 'opacity-100' : 'opacity-50'
            }`}
          >
            <div>
              <label htmlFor={`${fieldId}-xp-accepted`} className="block text-xs font-medium text-ink-muted mb-1">
                Accepted Answer XP
              </label>
              <input
                id={`${fieldId}-xp-accepted`}
                type="number"
                min={1}
                max={1000}
                value={form.xp_accepted_answer}
                onChange={(e) => update('xp_accepted_answer', e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-1.5 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <div>
              <label htmlFor={`${fieldId}-xp-top-q`} className="block text-xs font-medium text-ink-muted mb-1">
                Top Question XP
              </label>
              <input
                id={`${fieldId}-xp-top-q`}
                type="number"
                min={1}
                max={1000}
                value={form.xp_highly_voted_question}
                onChange={(e) => update('xp_highly_voted_question', e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-1.5 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <div>
              <label htmlFor={`${fieldId}-vote-q`} className="block text-xs font-medium text-ink-muted mb-1">
                Question Vote Goal
              </label>
              <input
                id={`${fieldId}-vote-q`}
                type="number"
                min={1}
                max={500}
                value={form.highly_voted_question_threshold}
                onChange={(e) => update('highly_voted_question_threshold', e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-1.5 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <div>
              <label htmlFor={`${fieldId}-xp-top-a`} className="block text-xs font-medium text-ink-muted mb-1">
                Top Answer XP
              </label>
              <input
                id={`${fieldId}-xp-top-a`}
                type="number"
                min={1}
                max={1000}
                value={form.xp_highly_voted_answer}
                onChange={(e) => update('xp_highly_voted_answer', e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-1.5 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <div>
              <label htmlFor={`${fieldId}-vote-a`} className="block text-xs font-medium text-ink-muted mb-1">
                Answer Vote Goal
              </label>
              <input
                id={`${fieldId}-vote-a`}
                type="number"
                min={1}
                max={500}
                value={form.highly_voted_answer_threshold}
                onChange={(e) => update('highly_voted_answer_threshold', e.target.value)}
                className="w-full rounded-lg bg-canvas border border-line px-3 py-1.5 text-sm font-mono tabular-nums text-ink focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
          </div>
        </div>

        <div className="bg-inset/35 px-5 py-3.5 flex justify-end">
          <button
            type="submit"
            disabled={busy}
            className="wlm-pressable px-5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
          >
            {busy ? 'Saving...' : 'Save Q&A Settings'}
          </button>
        </div>
      </form>

      {/* Public Q&A API Reference for external websites */}
      <section className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="bg-card px-5 py-4 flex flex-wrap items-start justify-between gap-3">
          <div className="max-w-2xl">
            <h2 className="font-display text-sm font-bold text-ink">
              Public Q&amp;A REST API (External Websites)
            </h2>
            <p className="text-xs text-ink-muted mt-0.5">
              Approved-only, privacy-safe JSON endpoints designed for external community websites.
              Configure{' '}
              <code className="font-mono text-accent-ink">PUBLIC_API_ORIGINS</code> for browser CORS and optional{' '}
              <code className="font-mono text-accent-ink">PUBLIC_QA_API_KEY</code> +{' '}
              <code className="font-mono text-accent-ink">X-WLM-User-Id</code> (or Discord Member OAuth) for member writes.
            </p>
          </div>
          <span
            className={`px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold border shrink-0 ${
              form.enabled && form.public_web_enabled
                ? 'bg-sage-bg text-sage-ink border-sage-border'
                : 'bg-inset text-ink-muted border-line'
            }`}
          >
            {form.enabled && form.public_web_enabled ? 'API ACTIVE' : 'API PAUSED'}
          </span>
        </div>

        <div className="grid grid-cols-1 md:grid-cols-2 divide-y md:divide-y-0 md:divide-x divide-line bg-inset/30 text-xs font-mono">
          <div className="p-4 space-y-1.5 text-ink-secondary">
            <div className="font-sans text-[11px] font-semibold uppercase tracking-[0.08em] text-accent-ink mb-2">
              Public Read-Only (No Auth)
            </div>
            <div>GET /api/public/qa/meta</div>
            <div>GET /api/public/qa/categories</div>
            <div>GET /api/public/qa/tags</div>
            <div className="break-all">
              GET /api/public/qa/questions?q=&amp;category_slug=&amp;tag_slug=&amp;sort=recent|votes|unanswered
            </div>
            <div>GET /api/public/qa/questions/:id?count_view=true</div>
          </div>
          <div className="p-4 space-y-1.5 text-ink-secondary">
            <div className="font-sans text-[11px] font-semibold uppercase tracking-[0.08em] text-sage-ink mb-2">
              Member Auth (OAuth Cookie or Bearer API Key)
            </div>
            <div>GET /api/public/qa/my-questions</div>
            <div>POST /api/public/qa/questions</div>
            <div>PUT /api/public/qa/questions/:id</div>
            <div>POST /api/public/qa/questions/:id/answers</div>
            <div>POST /api/public/qa/questions/:id/accept/:answer_id</div>
            <div>POST /api/public/qa/votes</div>
          </div>
        </div>
      </section>
    </div>
  );
}
