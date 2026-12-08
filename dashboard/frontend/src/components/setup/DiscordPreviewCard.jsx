import React, { useEffect, useMemo, useState } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  LightBulbIcon,
  ShieldCheckIcon,
} from '@heroicons/react/24/outline';
import { testPronounRegex } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { DEFAULT_BOT_NAME, pluralize, resolveServerLabels } from '../../utils/format';
import { SETUP_STEPS, evaluateStepReadiness } from './setupSteps';

const DISCORD_COLORS = {
  shellBg: '#313338',
  headerBg: '#2b2d31',
  embedBg: '#2b2d31',
  insetBg: '#1e1f22',
  borderOuter: '#1e1f22',
  borderInner: '#3f4147',
  textPrimary: '#f2f3f5',
  textBody: '#dbdee1',
  textMuted: '#949ba4',
  mention: '#a3b1ff',
  blurple: '#5865f2',
  btnSecondary: '#4e5058',
  success: '#57f287',
  successBtn: '#248046',
  warning: '#fee75c',
  danger: '#f38688',
};

function DiscordFrame({
  channelName,
  botName = DEFAULT_BOT_NAME,
  botAvatarUrl = null,
  accentColor = '#5865f2',
  children,
}) {
  return (
    <div
      data-theme="dark"
      className="rounded-xl overflow-hidden border"
      style={{
        backgroundColor: DISCORD_COLORS.shellBg,
        borderColor: DISCORD_COLORS.borderOuter,
        color: DISCORD_COLORS.textBody,
      }}
    >
      <div
        className="px-3.5 py-2 border-b flex items-center justify-between text-xs"
        style={{
          backgroundColor: DISCORD_COLORS.headerBg,
          borderColor: DISCORD_COLORS.borderOuter,
        }}
      >
        <span className="font-semibold truncate" style={{ color: DISCORD_COLORS.textPrimary }}>
          <span className="mr-1" style={{ color: DISCORD_COLORS.textMuted }}>
            #
          </span>
          {channelName}
        </span>
        <span
          className="font-mono text-[10px] uppercase tracking-wider shrink-0"
          style={{ color: DISCORD_COLORS.textMuted }}
        >
          Live Discord Preview
        </span>
      </div>
      <div className="p-3.5 flex gap-3">
        {botAvatarUrl ? (
          <img
            src={botAvatarUrl}
            alt={botName}
            className="h-9 w-9 rounded-full object-cover shrink-0 border"
            style={{ borderColor: DISCORD_COLORS.borderInner }}
          />
        ) : (
          <div
            className="h-9 w-9 rounded-full flex items-center justify-center shrink-0 overflow-hidden p-1.5"
            style={{ backgroundColor: DISCORD_COLORS.blurple }}
          >
            <img
              src="/wlmn-mark-white.png"
              alt={botName}
              className="h-full w-full object-contain"
            />
          </div>
        )}
        <div className="flex-1 min-w-0 space-y-2">
          <div className="flex items-center gap-1.5">
            <span
              className="text-sm font-semibold truncate"
              style={{ color: DISCORD_COLORS.textPrimary }}
            >
              {botName}
            </span>
            <span
              className="px-1.5 py-0.5 rounded font-mono text-[10px] font-bold uppercase"
              style={{
                backgroundColor: DISCORD_COLORS.blurple,
                color: DISCORD_COLORS.textPrimary,
              }}
            >
              APP
            </span>
            <span className="text-[11px]" style={{ color: DISCORD_COLORS.textMuted }}>
              Today at 2:15 PM
            </span>
          </div>
          <div
            className="rounded-lg border p-3 text-xs space-y-2"
            style={{
              backgroundColor: DISCORD_COLORS.embedBg,
              borderColor: DISCORD_COLORS.borderInner,
              color: DISCORD_COLORS.textBody,
              borderLeftWidth: '4px',
              borderLeftColor: accentColor,
            }}
          >
            {children}
          </div>
        </div>
      </div>
    </div>
  );
}

function DiscordPreviewCard({
  activeStepId,
  form,
  config,
  discovery = null,
  activeGuild = null,
  sampleNick = 'Alex (she/her)',
  botName = '',
}) {
  const guildMeta = useGuildMetadata();
  const labels = useMemo(
    () => resolveServerLabels({ guildMeta, config: form || config, activeGuild }),
    [guildMeta, form, config, activeGuild]
  );

  const resolvedBotName =
    (botName || '').trim() ||
    guildMeta.botDisplayName ||
    config?.bot_display_name ||
    DEFAULT_BOT_NAME;
  const botAvatarUrl = guildMeta.botAvatarUrl || null;
  const step = SETUP_STEPS.find((s) => s.id === activeStepId) || SETUP_STEPS[0];
  const readiness = evaluateStepReadiness(step.id, form, config, guildMeta, discovery, activeGuild);

  // Evaluate pronoun pattern preview strictly on the server (Rust linear-time regex crate)
  // with debounce and ONLY while viewing the Onboarding step to prevent client-side ReDoS.
  const [sampleMatchState, setSampleMatchState] = useState('idle');

  useEffect(() => {
    if (step.id !== 'onboarding') return undefined;
    const pattern = (form.pronoun_regex || '').trim();
    const nick = (sampleNick || '').trim();
    if (!pattern || !nick) {
      setSampleMatchState('idle');
      return undefined;
    }

    let cancelled = false;
    setSampleMatchState('checking');
    const timer = window.setTimeout(async () => {
      try {
        const res = await testPronounRegex(
          {
            pattern,
            sample_nicknames: [nick],
            dry_run_guild: false,
          },
          guildMeta.guildId
        );
        if (cancelled) return;
        if (!res.valid) {
          setSampleMatchState('invalid');
        } else {
          const hit = res.sample_results?.[0]?.matches;
          setSampleMatchState(hit ? 'match' : 'fail');
        }
      } catch {
        if (!cancelled) setSampleMatchState('idle');
      }
    }, 350);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [step.id, form.pronoun_regex, sampleNick, guildMeta.guildId]);

  const channelLabel = (cid, fallback) => {
    const ch = guildMeta.getChannel(cid);
    return ch ? ch.name : fallback;
  };

  const thresholdNum = Math.max(1, Number(form.welcome_graduation_threshold) || 50);
  const communityDisplay = form.organization_name?.trim() || guildMeta.guildName || 'Your Server';

  return (
    <div className="space-y-4">
      <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
        <div className="px-5 py-4 bg-accent-soft/75 flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5 min-w-0">
            <LightBulbIcon className="h-5 w-5 text-accent-ink shrink-0 mt-0.5" aria-hidden="true" />
            <div className="min-w-0">
              <p className="font-mono text-[11px] uppercase tracking-[0.1em] text-accent-ink font-semibold">
                Step {step.number} of {SETUP_STEPS.length} Guide
              </p>
              <h3 className="font-display text-sm font-bold text-ink mt-0.5">{step.title}</h3>
            </div>
          </div>
          <span
            className={`shrink-0 inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${
              readiness.status === 'ready'
                ? 'bg-sage-bg text-sage-ink border-sage-border'
                : readiness.status === 'attention'
                  ? 'bg-ochre-bg text-ochre-ink border-ochre-border'
                  : 'bg-inset text-ink-secondary border-line'
            }`}
          >
            {readiness.status === 'ready' ? (
              <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
            ) : readiness.status === 'attention' ? (
              <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
            ) : null}
            {readiness.label}
          </span>
        </div>

        <div className="p-5 space-y-4 bg-card">
          <p className="text-xs text-ink-secondary leading-relaxed">{step.whatItDoes}</p>

          {step.id === 'onboarding' && (
            <DiscordFrame
              channelName={channelLabel(
                form.approval_waiting_room_channel_id ?? '',
                'waiting-room'
              )}
              botName={resolvedBotName}
              botAvatarUrl={botAvatarUrl}
              accentColor="#5865f2"
            >
              <p className="text-sm font-bold" style={{ color: DISCORD_COLORS.textPrimary }}>
                👋 Welcome to {communityDisplay}!
              </p>
              <p className="leading-relaxed" style={{ color: DISCORD_COLORS.textBody }}>
                Pick your pronouns below and we&apos;ll update your server nickname and grant{' '}
                <strong style={{ color: DISCORD_COLORS.textPrimary }}>@{labels.memberRole}</strong>{' '}
                right away.
              </p>
              <p className="text-[11px]" style={{ color: DISCORD_COLORS.mention }}>
                Format: {form.pronoun_format_hint?.trim() || 'Name (pronoun/pronoun)'}
              </p>
              <div className="flex flex-wrap gap-1.5 pt-1">
                {['she/her', 'he/him', 'they/them', 'she/they', '✨ Choose / Custom'].map((btn) => (
                  <span
                    key={btn}
                    className="px-2 py-1 rounded text-[11px] font-medium"
                    style={{
                      backgroundColor: btn.includes('Custom')
                        ? DISCORD_COLORS.blurple
                        : DISCORD_COLORS.btnSecondary,
                      color: DISCORD_COLORS.textPrimary,
                    }}
                  >
                    {btn}
                  </span>
                ))}
              </div>
              <div
                className="mt-2 pt-2 border-t text-[11px] flex items-center justify-between gap-2"
                style={{ borderColor: DISCORD_COLORS.borderInner }}
              >
                <span className="truncate" style={{ color: DISCORD_COLORS.textMuted }}>
                  Sample check: {sampleNick}
                </span>
                {sampleMatchState === 'checking' ? (
                  <span className="font-medium shrink-0" style={{ color: DISCORD_COLORS.textMuted }}>
                    Checking...
                  </span>
                ) : sampleMatchState === 'match' ? (
                  <span className="font-semibold shrink-0" style={{ color: DISCORD_COLORS.success }}>
                    ✓ Matches
                  </span>
                ) : sampleMatchState === 'fail' ? (
                  <span className="font-semibold shrink-0" style={{ color: DISCORD_COLORS.danger }}>
                    ✗ Would fail
                  </span>
                ) : sampleMatchState === 'invalid' ? (
                  <span className="font-semibold shrink-0" style={{ color: DISCORD_COLORS.warning }}>
                    Invalid pattern
                  </span>
                ) : (
                  <span className="font-medium shrink-0" style={{ color: DISCORD_COLORS.mention }}>
                    Click Test to check
                  </span>
                )}
              </div>
            </DiscordFrame>
          )}

          {step.id === 'welcome' && (
            <DiscordFrame
              channelName={channelLabel(form.welcome_wagon_report_channel_id, 'welcome-reports')}
              botName={resolvedBotName}
              botAvatarUrl={botAvatarUrl}
              accentColor="#f59e0b"
            >
              <p className="text-sm font-bold" style={{ color: DISCORD_COLORS.textPrimary }}>
                🎓 Daily Graduation Suggestions
              </p>
              <p style={{ color: DISCORD_COLORS.textBody }}>
                Members holding{' '}
                <strong style={{ color: DISCORD_COLORS.textPrimary }}>
                  @{labels.newcomerRole}
                </strong>{' '}
                who hit at least{' '}
                <strong style={{ color: DISCORD_COLORS.textPrimary }}>
                  {pluralize(thresholdNum, 'message')}
                </strong>
                :
              </p>
              <div
                className="rounded px-2.5 py-2 space-y-1 text-[11px]"
                style={{ backgroundColor: DISCORD_COLORS.insetBg }}
              >
                <p>
                  • <strong style={{ color: DISCORD_COLORS.textPrimary }}>Maya (she/her)</strong> ·{' '}
                  {thresholdNum + 14} msgs
                </p>
                <p>
                  •{' '}
                  <strong style={{ color: DISCORD_COLORS.textPrimary }}>Jordan (they/them)</strong>{' '}
                  · {thresholdNum + 3} msgs
                </p>
              </div>
              <p className="text-[11px]" style={{ color: DISCORD_COLORS.textMuted }}>
                {form.welcome_wagon_report_channel_id
                  ? `Posted daily in #${channelLabel(form.welcome_wagon_report_channel_id, 'welcome-reports')}.`
                  : 'No report channel selected yet, so daily posts are paused.'}
                {form.welcome_celebration_channel_id
                  ? ` Graduation celebrations go to #${channelLabel(form.welcome_celebration_channel_id, 'celebrations')}.`
                  : ''}
              </p>
            </DiscordFrame>
          )}

          {step.id === 'moderation' && (
            <DiscordFrame
              channelName={channelLabel(form.mod_log_channel_id, 'mod-log')}
              botName={resolvedBotName}
              botAvatarUrl={botAvatarUrl}
              accentColor="#f59e0b"
            >
              <p className="text-sm font-bold" style={{ color: DISCORD_COLORS.textPrimary }}>
                ⚠️ Member Warned (#42)
              </p>
              <div className="grid grid-cols-2 gap-2 text-[11px]">
                <div>
                  <span className="block" style={{ color: DISCORD_COLORS.textMuted }}>
                    Member
                  </span>
                  <span style={{ color: DISCORD_COLORS.mention }}>@Alex (she/her)</span>
                </div>
                <div>
                  <span className="block" style={{ color: DISCORD_COLORS.textMuted }}>
                    Severity
                  </span>
                  <span className="font-semibold" style={{ color: DISCORD_COLORS.warning }}>
                    YELLOW
                  </span>
                </div>
              </div>
              <div
                className="rounded px-2.5 py-1.5 text-[11px]"
                style={{
                  backgroundColor: DISCORD_COLORS.insetBg,
                  color: DISCORD_COLORS.textBody,
                }}
              >
                Reason: Friendly reminder to keep spoilers inside spoiler tags.
              </div>
              <div className="flex items-center justify-between pt-1 gap-2">
                <span
                  className="px-2.5 py-1 rounded text-[11px] font-medium"
                  style={{
                    backgroundColor: DISCORD_COLORS.successBtn,
                    color: DISCORD_COLORS.textPrimary,
                  }}
                >
                  ✅ Mark Resolved
                </span>
                <span className="text-[11px]" style={{ color: DISCORD_COLORS.textMuted }}>
                  Flags -&gt; #{channelLabel(form.flag_alert_channel_id, 'not set')}
                </span>
              </div>
            </DiscordFrame>
          )}

          {step.id === 'leveling' && (
            <div className="space-y-3">
              <DiscordFrame
                channelName={
                  form.level_up_announcements
                    ? form.level_up_channel_id &&
                      !(form.level_up_overflow_only && form.busy_mode !== 'off')
                      ? channelLabel(form.level_up_channel_id, 'level-ups')
                      : 'general (when calm)'
                    : 'announcements paused'
                }
                botName={resolvedBotName}
                botAvatarUrl={botAvatarUrl}
                accentColor={form.level_up_announcements ? '#5865f2' : '#6b7280'}
              >
                {form.level_up_announcements ? (
                  <>
                    <p className="text-sm font-bold" style={{ color: DISCORD_COLORS.textPrimary }}>
                      ✨ Level Up!
                    </p>
                    <p style={{ color: DISCORD_COLORS.textBody }}>
                      Way to go,{' '}
                      <span className="font-medium" style={{ color: DISCORD_COLORS.mention }}>
                        @Sam (they/them)
                      </span>
                      ! You just reached{' '}
                      <strong style={{ color: DISCORD_COLORS.textPrimary }}>Level 5</strong>!
                    </p>
                    <p className="text-[11px]" style={{ color: DISCORD_COLORS.textMuted }}>
                      {form.level_up_channel_id &&
                      form.level_up_overflow_only &&
                      form.busy_mode !== 'off'
                        ? `Celebrates inline when calm; overflows to #${channelLabel(form.level_up_channel_id, 'level-ups')} when chat is roaring.`
                        : form.level_up_channel_id
                          ? `All celebrations go to #${channelLabel(form.level_up_channel_id, 'level-ups')}.`
                          : 'Posted right in the channel where the member leveled up.'}
                    </p>
                  </>
                ) : (
                  <p className="italic" style={{ color: DISCORD_COLORS.textMuted }}>
                    Level-up announcements are turned off. Members still earn XP and can check /rank
                    anytime.
                  </p>
                )}
              </DiscordFrame>
              <div className="rounded-lg bg-inset/45 border border-line p-3 text-[11px] text-ink-secondary space-y-1">
                <p className="font-semibold text-ink">
                  Busy-Awareness:{' '}
                  <span className="capitalize text-accent-ink">{form.busy_mode || 'balanced'}</span>
                </p>
                <p className="text-ink-muted">
                  Tomato Game:{' '}
                  <strong className="text-ink">{form.tomato_enabled ? 'Enabled' : 'Off (opt-in)'}</strong>
                </p>
              </div>
            </div>
          )}

          {step.id === 'sam' && (
            <DiscordFrame
              channelName={
                form.sam_report_channel_id
                  ? channelLabel(form.sam_report_channel_id, 'channel-health')
                  : 'digest-channel-not-set'
              }
              botName={resolvedBotName}
              botAvatarUrl={botAvatarUrl}
              accentColor="#10b981"
            >
              <p className="text-sm font-bold" style={{ color: DISCORD_COLORS.textPrimary }}>
                🛡️ Channel Health Summary
              </p>
              {!form.sam_enabled ? (
                <p className="italic" style={{ color: DISCORD_COLORS.textMuted }}>
                  Daily Channel Health appraisals are turned off for this server. Enable SAM on the
                  left when ready.
                </p>
              ) : (
                <>
                  <p style={{ color: DISCORD_COLORS.textBody }}>
                    Skipping{' '}
                    <strong style={{ color: DISCORD_COLORS.textPrimary }}>
                      {pluralize(form.sam_excluded_channel_ids?.length || 0, 'channel')}
                    </strong>{' '}
                    and{' '}
                    <strong style={{ color: DISCORD_COLORS.textPrimary }}>
                      {pluralize(
                        form.sam_excluded_category_ids?.length || 0,
                        'category',
                        'categories'
                      )}
                    </strong>
                    .
                  </p>
                  <p className="text-[11px] pt-1" style={{ color: DISCORD_COLORS.textMuted }}>
                    {form.sam_digest_cadence && form.sam_digest_cadence !== 'off'
                      ? form.sam_report_channel_id
                        ? `Automated digest (${form.sam_digest_cadence.replace('_', ' ')}) posts to #${channelLabel(form.sam_report_channel_id, 'digest')}.`
                        : `Digest schedule is "${form.sam_digest_cadence.replace('_', ' ')}". Pick a Digest Channel to enable posting.`
                      : 'Automated digest posts are off (reports still update in the dashboard).'}
                  </p>
                </>
              )}
            </DiscordFrame>
          )}

          {step.id === 'modules' && (
            <div className="rounded-lg bg-inset/45 border border-line p-3.5 space-y-2 text-xs text-ink-secondary">
              <p className="font-display font-bold text-ink">Modular by Default</p>
              <p className="leading-relaxed">
                Each optional module has its own searchable channel and role pickers with inline bot
                setup. You can skip any module you do not need and enable it later without
                re-running setup.
              </p>
            </div>
          )}

          {step.id === 'ops' && (
            <div className="rounded-lg bg-inset/45 border border-line p-3.5 space-y-2 text-xs">
              <p className="font-display font-bold text-ink">Dashboard Access Quick Reference</p>
              <p className="text-ink-secondary leading-relaxed">
                • <strong className="text-sage-ink">@{labels.welcomeTeamRole}:</strong> Overview,
                Members (view &amp; graduate @{labels.newcomerRole}), Welcome Team tools, Channel
                Health, Community Q&amp;A (view), Suggestion Box (view), Community &amp; Games, and
                Roles &amp; Permissions (read-only)
              </p>
              <p className="text-ink-secondary leading-relaxed">
                • <strong className="text-ochre-ink">Moderators:</strong> Everything above (except
                Welcome Team actions unless assigned), plus Member Dossiers &amp; Bulk Roles, Flags
                &amp; Moderation, Automod &amp; Raid Shield, Ask a Mod, and Q&amp;A / Suggestion Box
                moderation
              </p>
              <p className="text-ink-secondary leading-relaxed">
                • <strong className="text-accent-ink">Admins:</strong> Full access to every section,
                plus Supporters &amp; Donations, Privacy &amp; Data Requests, Roles &amp; Channels
                Studios, Setup &amp; Settings, Sessions, Commands &amp; Backups
              </p>
            </div>
          )}

          <div className="rounded-lg bg-sage-bg border border-sage-border p-3 text-xs text-sage-ink flex items-start gap-2">
            <ShieldCheckIcon className="h-4 w-4 text-sage-ink shrink-0 mt-0.5" aria-hidden="true" />
            <span className="leading-relaxed">{step.safetyNote}</span>
          </div>
        </div>
      </div>
    </div>
  );
}

export default DiscordPreviewCard;
