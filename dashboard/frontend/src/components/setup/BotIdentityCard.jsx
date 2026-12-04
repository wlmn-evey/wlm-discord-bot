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

function BotIdentityCard({ config, onUpdated, onDraftChange }) {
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
      toast.success(res.message || `Updated bot name in this server.`);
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
    <section className="bg-gray-800 border border-gray-700 rounded-xl p-4 md:p-5 space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex items-start gap-3 min-w-0">
          {botAvatarUrl ? (
            <img
              src={botAvatarUrl}
              alt={effectiveName}
              className="h-10 w-10 rounded-full object-cover border border-gray-600 shrink-0"
            />
          ) : (
            <div className="h-10 w-10 rounded-full bg-indigo-600/30 border border-indigo-500/50 flex items-center justify-center shrink-0">
              <IdentificationIcon className="h-5 w-5 text-indigo-300" aria-hidden="true" />
            </div>
          )}
          <div className="min-w-0">
            <div className="flex items-center gap-2 flex-wrap">
              <h3 className="text-sm font-bold text-white">Bot Name in This Server</h3>
              <span
                className={`px-2 py-0.5 rounded-full text-[11px] font-medium border ${
                  isCustom
                    ? 'bg-indigo-900/60 text-indigo-200 border-indigo-500/50'
                    : 'bg-gray-900 text-gray-300 border-gray-700'
                }`}
              >
                {isCustom ? `Custom: ${savedNick}` : `Default: ${DEFAULT_BOT_NAME}`}
              </span>
            </div>
            <p className="text-xs text-gray-400 mt-0.5 leading-relaxed">
              Customize {DEFAULT_BOT_NAME}&apos;s Discord server nickname for this server only.
              Applies immediately in Discord, <code>/help</code>, and <code>/about</code> without
              affecting other servers.
            </p>
          </div>
        </div>

        <span
          className={`shrink-0 inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[11px] font-medium border ${
            !botConnected
              ? 'bg-gray-900 text-gray-400 border-gray-700'
              : canChange
                ? 'bg-emerald-900/50 text-emerald-200 border-emerald-700/70'
                : 'bg-amber-950/60 text-amber-200 border-amber-600/70'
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
        <div className="rounded-lg bg-amber-950/50 border border-amber-600/60 px-3.5 py-2.5 text-xs text-amber-100 flex items-start gap-2">
          <ExclamationTriangleIcon className="h-4 w-4 text-amber-400 shrink-0 mt-0.5" aria-hidden="true" />
          <p className="leading-relaxed">
            {DEFAULT_BOT_NAME} does not have the <strong>Change Nickname</strong> permission in
            this server yet. Enable it under <em>Discord Server Settings → Roles</em> to rename the
            bot from here.
          </p>
        </div>
      )}

      <form onSubmit={handleSubmit} className="space-y-2.5">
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
              className="w-full rounded-lg bg-gray-900 border border-gray-700 focus:border-accent focus-visible:ring-2 focus-visible:ring-accent px-3 py-2 text-sm text-white placeholder-gray-500 disabled:opacity-60"
            />
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <button
              type="submit"
              disabled={saving || !canChange || !hasChanged || tooLong || hasReservedMention}
              className="px-4 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-40 transition"
            >
              {saving ? 'Updating...' : trimmedDraft ? 'Save Bot Name' : `Reset to ${DEFAULT_BOT_NAME}`}
            </button>

            {isCustom && (
              <button
                type="button"
                disabled={saving || !canChange}
                onClick={handleReset}
                className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-medium bg-gray-700 hover:bg-gray-600 text-gray-200 disabled:opacity-40 transition"
                title={`Clear custom nickname and return to ${DEFAULT_BOT_NAME}`}
              >
                <ArrowUturnLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                Reset
              </button>
            )}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-gray-400">
          <span>
            {hasReservedMention ? (
              <span className="text-red-300">
                Nickname cannot include @everyone or @here mentions.
              </span>
            ) : globalDiffersFromMain ? (
              <>
                Leave blank or reset to clear the server nickname (Discord global username:{' '}
                <code className="text-gray-300">{globalName}</code>; default embeds use{' '}
                <strong className="text-gray-200">{DEFAULT_BOT_NAME}</strong>).
              </>
            ) : (
              <>
                Leave blank or click Reset to use the main bot name (
                <strong className="text-gray-200">{DEFAULT_BOT_NAME}</strong>).
              </>
            )}
          </span>
          <span className={`font-mono shrink-0 ${tooLong ? 'text-red-400' : 'text-gray-500'}`}>
            {trimmedDraft.length}/{MAX_NICK_LEN}
          </span>
        </div>
      </form>
    </section>
  );
}

export default BotIdentityCard;
