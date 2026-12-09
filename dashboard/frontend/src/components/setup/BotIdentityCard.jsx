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
const MAX_ORG_LEN = 80;

function BotIdentityCard({
  config,
  organizationName = '',
  onOrganizationNameChange = null,
  onUpdated,
  onDraftChange,
  embedded = false,
}) {
  const toast = useToast();
  const {
    botConnected,
    botNickname,
    botDisplayName,
    botGlobalName,
    botAvatarUrl,
    botCanChangeNickname,
    guildName,
    applyBotNicknameUpdate,
  } = useGuildMetadata();

  const savedNick = (botNickname ?? config?.bot_nickname ?? '') || '';
  const globalName = botGlobalName || config?.bot_global_name || DEFAULT_BOT_NAME;
  const effectiveName = savedNick || botDisplayName || config?.bot_display_name || globalName;
  const canChange = Boolean(
    botConnected && (botCanChangeNickname || config?.bot_can_change_nickname)
  );

  const [draft, setDraft] = useState(savedNick);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setDraft(savedNick);
  }, [savedNick]);

  const trimmedDraft = draft.trim();
  const livePreviewName = trimmedDraft || globalName;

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

  return (
    <section
      aria-label="Server Branding & Bot Identity"
      className={
        embedded
          ? 'bg-inset/25 px-5 sm:px-6 py-4 space-y-4'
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
              <h2 className="font-display text-sm font-bold text-ink">
                Bot Name &amp; Community Display Name
              </h2>
              <span
                className={`px-2 py-0.5 rounded-md font-mono text-[11px] font-medium border ${
                  isCustom
                    ? 'bg-accent-soft text-accent-ink border-accent-border'
                    : 'bg-card text-ink-secondary border-line'
                }`}
              >
                {isCustom ? `Nickname: ${savedNick}` : `Default: ${globalName}`}
              </span>
            </div>
            <p className="text-xs text-ink-secondary mt-0.5 leading-relaxed">
              Customize the bot&apos;s server nickname (applies immediately in Discord) and optional
              community name used in member-facing embeds, privacy notices, and portals.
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
            {effectiveName} does not have the <strong>Change Nickname</strong> permission in this
            server yet. Enable it under <em>Discord Server Settings &gt; Roles</em> to rename the
            bot from here.
          </p>
        </div>
      )}

      <div className="grid grid-cols-1 2xl:grid-cols-2 gap-4">
        <form onSubmit={handleSubmit} className="space-y-2">
          <label htmlFor="cfg-bot-nickname" className="block text-xs font-semibold text-ink">
            Server Bot Nickname (Applies Immediately)
          </label>
          <div className="flex flex-wrap items-center gap-2">
            <input
              id="cfg-bot-nickname"
              type="text"
              maxLength={MAX_NICK_LEN}
              value={draft}
              disabled={saving || !canChange}
              onChange={(e) => setDraft(e.target.value)}
              placeholder={`${globalName} (server default)`}
              className="flex-1 min-w-[180px] rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink placeholder:text-ink-muted disabled:opacity-60"
            />

            <div className="flex items-center gap-2 shrink-0">
              <button
                type="submit"
                disabled={saving || !canChange || !hasChanged || tooLong || hasReservedMention}
                className="wlm-pressable px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                {saving ? 'Updating...' : trimmedDraft ? 'Save Name' : 'Reset Name'}
              </button>

              {isCustom && (
                <button
                  type="button"
                  disabled={saving || !canChange}
                  onClick={handleReset}
                  className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-40"
                  title={`Clear custom nickname and return to ${globalName}`}
                >
                  <ArrowUturnLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                  Reset
                </button>
              )}
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 text-[11px] text-ink-muted">
            <span>
              {hasReservedMention ? (
                <span className="text-clay-ink font-medium">
                  Nickname cannot include @everyone or @here mentions.
                </span>
              ) : (
                <>
                  Applies only in this server without affecting other servers.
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

        {typeof onOrganizationNameChange === 'function' && (
          <div className="space-y-2">
            <label htmlFor="cfg-org-name" className="block text-xs font-semibold text-ink">
              Community / Organization Display Name (Saved with Settings)
            </label>
            <input
              id="cfg-org-name"
              type="text"
              maxLength={MAX_ORG_LEN}
              value={organizationName}
              onChange={(e) => onOrganizationNameChange(e.target.value)}
              placeholder={guildName || 'Use Discord server name'}
              className="w-full rounded-lg bg-card border border-line focus:border-accent px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
            />
            <p className="text-[11px] text-ink-muted">
              Shown in member portals, privacy notices, and donation acknowledgments. Leave blank to
              use your Discord server name ({guildName || 'default'}).
            </p>
          </div>
        )}
      </div>
    </section>
  );
}

export default BotIdentityCard;
