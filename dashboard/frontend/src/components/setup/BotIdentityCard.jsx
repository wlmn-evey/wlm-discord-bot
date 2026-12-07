import React, { useEffect, useState } from 'react';
import {
  ArrowUturnLeftIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  IdentificationIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { DEFAULT_BOT_NAME } from '../../utils/format';

const MAX_NICK_LEN = 32;

function BotIdentityCard({ config, onUpdated, onDraftChange, embedded = false }) {
  const toast = useToast();
  const {
    botConnected,
    botNickname,
    botDisplayName,
    botGlobalName,
    botAvatarUrl,
    botCanChangeNickname,
    applyBotNicknameUpdate,
  } = useGuildMetadata();

  const savedNick = (botNickname ?? config?.bot_nickname ?? '') || '';
  const globalName = botGlobalName || config?.bot_global_name || DEFAULT_BOT_NAME;
  const effectiveName = savedNick || botDisplayName || config?.bot_display_name || DEFAULT_BOT_NAME;
  const canChange = Boolean(
    botConnected && (botCanChangeNickname || config?.bot_can_change_nickname)
  );

  const [draft, setDraft] = useState(savedNick);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setDraft(savedNick);
  }, [savedNick]);

  const trimmedDraft = draft.trim();
  const livePreviewName = trimmedDraft || DEFAULT_BOT_NAME;

  useEffect(() => {
    onDraftChange?.(livePreviewName);
  }, [livePreviewName, onDraftChange]);

  const tooLong = trimmedDraft.length > MAX_NICK_LEN;
  const hasReservedMention = /@(everyone|here)/i.test(trimmedDraft);
  const hasChanged = trimmedDraft !== savedNick;
  const isCustom = Boolean(savedNick);

  const submitNickname = async (nextNick) => {
    try {
      setSaving(true);
      const res = await apiFetch('/api/config/bot-nickname', {
        method: 'PUT',
        body: JSON.stringify({ nickname: nextNick }),
      });
      applyBotNicknameUpdate(res);
      setDraft(res.bot_nickname || '');
      onUpdated?.(res);
      toast.success(res.message || 'Updated bot name in this server.');
    } catch (err) {
      toast.error(err.message || 'Could not update bot nickname right now.');
    } finally {
      setSaving(false);
    }
  };

  const handleSubmit = async (e) => {
    e.preventDefault();
    if (tooLong) {
      toast.error(`Bot nickname must be ${MAX_NICK_LEN} characters or fewer.`);
      return;
    }
    if (hasReservedMention) {
      toast.error('Bot nickname cannot contain @everyone or @here mentions.');
      return;
    }
    await submitNickname(trimmedDraft || null);
  };

  const handleReset = async () => {
    await submitNickname(null);
  };

  const globalDiffersFromMain =
    globalName.toLowerCase() !== DEFAULT_BOT_NAME.toLowerCase();

  return (
    <section
      aria-label="Bot Name in This Server"
      className={
        embedded
          ? 'bg-inset/25 px-5 sm:px-6 py-4 space-y-3.5'
          : 'wlm-ledger rounded-xl p-5 space-y-4'
      }
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-3 min-w-0">
          {botAvatarUrl ? (
            <img
              src={botAvatarUrl}
              alt={effectiveName}
              className="h-10 w-10 rounded-full object-cover border border-line-strong shrink-0"
            />
          ) : (
            <div className="h-10 w-10 rounded-full bg-accent-soft border border-accent-border flex items-center justify-center shrink-0">
              <IdentificationIcon className="h-5 w-5 text-accent-ink" aria-hidden="true" />
            </div>
          )}
          <div className="min-w-0">
            <div className="flex items-center gap-2 flex-wrap">
              <h2 className="font-display text-sm font-bold text-ink">Bot Name in This Server</h2>
              <span
                className={`px-2 py-0.5 rounded-md font-mono text-[11px] font-medium border ${
                  isCustom
                    ? 'bg-accent-soft text-accent-ink border-accent-border'
                    : 'bg-card text-ink-secondary border-line'
                }`}
              >
                {isCustom ? `Custom: ${savedNick}` : `Default: ${DEFAULT_BOT_NAME}`}
              </span>
            </div>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Customize {DEFAULT_BOT_NAME}&apos;s Discord server nickname for this server only.
              Applies immediately in Discord, <code className="font-mono text-ink">/help</code>, and{' '}
              <code className="font-mono text-ink">/about</code> without affecting other servers.
            </p>
          </div>
        </div>

        <span
          className={`shrink-0 inline-flex items-center gap-1 px-2.5 py-1 rounded-md font-mono text-[11px] font-semibold border ${
            !botConnected
              ? 'bg-inset text-ink-muted border-line'
              : canChange
                ? 'bg-sage-bg text-sage-ink border-sage-border'
                : 'bg-ochre-bg text-ochre-ink border-ochre-border'
          }`}
        >
          {!botConnected ? (
            'Bot offline'
          ) : canChange ? (
            <>
              <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
              Ready to rename
            </>
          ) : (
            <>
              <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
              Missing Change Nickname perm
            </>
          )}
        </span>
      </div>

      {botConnected && !canChange && (
        <div className="rounded-lg bg-ochre-bg border border-ochre-border px-3.5 py-2.5 text-xs text-ochre-ink flex items-start gap-2">
          <ExclamationTriangleIcon className="h-4 w-4 text-ochre-ink shrink-0 mt-0.5" aria-hidden="true" />
          <p className="leading-relaxed">
            {DEFAULT_BOT_NAME} does not have the <strong>Change Nickname</strong> permission in
            this server yet. Enable it under <em>Discord Server Settings → Roles</em> to rename the
            bot from here.
          </p>
        </div>
      )}

      <form onSubmit={handleSubmit} className="space-y-2">
        <div className="flex flex-col sm:flex-row gap-2.5">
          <div className="flex-1 min-w-0">
            <label htmlFor="cfg-bot-nickname" className="sr-only">
              Server Bot Nickname
            </label>
            <input
              id="cfg-bot-nickname"
              type="text"
              maxLength={MAX_NICK_LEN}
              value={draft}
              disabled={saving || !canChange}
              onChange={(e) => setDraft(e.target.value)}
              placeholder={`${DEFAULT_BOT_NAME} (server default)`}
              className="w-full rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink placeholder:text-ink-muted disabled:opacity-60"
            />
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <button
              type="submit"
              disabled={saving || !canChange || !hasChanged || tooLong || hasReservedMention}
              className="wlm-pressable px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
            >
              {saving ? 'Updating...' : trimmedDraft ? 'Save Bot Name' : `Reset to ${DEFAULT_BOT_NAME}`}
            </button>

            {isCustom && (
              <button
                type="button"
                disabled={saving || !canChange}
                onClick={handleReset}
                className="wlm-pressable inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-40"
                title={`Clear custom nickname and return to ${DEFAULT_BOT_NAME}`}
              >
                <ArrowUturnLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                Reset
              </button>
            )}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-ink-muted">
          <span>
            {hasReservedMention ? (
              <span className="text-clay-ink font-medium">
                Nickname cannot include @everyone or @here mentions.
              </span>
            ) : globalDiffersFromMain ? (
              <>
                Leave blank or reset to clear the server nickname (Discord global username:{' '}
                <code className="font-mono text-ink">{globalName}</code>; default embeds use{' '}
                <strong className="text-ink">{DEFAULT_BOT_NAME}</strong>).
              </>
            ) : (
              <>
                Leave blank or click Reset to use the main bot name (
                <strong className="text-ink">{DEFAULT_BOT_NAME}</strong>).
              </>
            )}
          </span>
          <span
            className={`font-mono tabular-nums shrink-0 ${
              tooLong ? 'text-clay-ink font-semibold' : 'text-ink-muted'
            }`}
          >
            {trimmedDraft.length}/{MAX_NICK_LEN}
          </span>
        </div>
      </form>
    </section>
  );
}

export default BotIdentityCard;
