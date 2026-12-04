import React, { useEffect, useState } from 'react';
import {
  CheckCircleIcon,
  ExclamationTriangleIcon,
  LightBulbIcon,
  ShieldCheckIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { DEFAULT_BOT_NAME, pluralize } from '../../utils/format';
import { SETUP_STEPS, evaluateStepReadiness } from './setupSteps';

function DiscordFrame({ channelName, botName = DEFAULT_BOT_NAME, botAvatarUrl = null, accentColor = '#5865f2', children }) {
  return (
    <div
      data-theme="dark"
      className="rounded-xl bg-[#313338] border border-[#1e1f22] text-[#dbdee1] shadow-inner overflow-hidden"
    >
      <div className="px-3.5 py-2 bg-[#2b2d31] border-b border-[#1e1f22] flex items-center justify-between text-xs">
        <span className="font-semibold text-[#f2f3f5] truncate">
          <span className="text-[#949ba4] mr-1">#</span>
          {channelName}
        </span>
        <span className="text-[10px] uppercase tracking-wider text-[#949ba4]">
          Live Discord Preview
        </span>
      </div>
      <div className="p-3.5 flex gap-3">
        {botAvatarUrl ? (
          <img
            src={botAvatarUrl}
            alt={botName}
            className="h-9 w-9 rounded-full object-cover shrink-0 border border-[#3f4147]"
          />
        ) : (
          <div className="h-9 w-9 rounded-full bg-[#5865f2] flex items-center justify-center shrink-0 overflow-hidden p-1.5">
            <img
              src="/wlmn-mark-white.png"
              alt={botName}
              className="h-full w-full object-contain"
            />
          </div>
        )}
        <div className="flex-1 min-w-0 space-y-2">
          <div className="flex items-center gap-1.5">
            <span className="text-sm font-semibold text-[#ffffff] truncate">{botName}</span>
            <span className="px-1.5 py-0.5 rounded text-[10px] font-bold uppercase bg-[#5865f2] text-[#ffffff]">
              APP
            </span>
            <span className="text-[11px] text-[#949ba4]">Today at 2:15 PM</span>
          </div>
          <div
            className="rounded-lg bg-[#2b2d31] border border-[#3f4147] p-3 text-xs text-[#dbdee1] space-y-2"
            style={{ borderLeftWidth: '4px', borderLeftColor: accentColor }}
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
  sampleNick = 'Alex (she/her)',
  botName = '',
}) {
  const guildMeta = useGuildMetadata();
  const resolvedBotName =
    (botName || '').trim() || guildMeta.botDisplayName || config?.bot_display_name || DEFAULT_BOT_NAME;
  const botAvatarUrl = guildMeta.botAvatarUrl || null;
  const step = SETUP_STEPS.find((s) => s.id === activeStepId) || SETUP_STEPS[0];
  const readiness = evaluateStepReadiness(step.id, form, config, guildMeta);

  // Evaluate pronoun pattern preview strictly on the server (Rust linear-time regex crate)
  // with debounce and ONLY while viewing the Onboarding step to prevent client-side ReDoS.
  const [sampleMatchState, setSampleMatchState] = useState('idle'); // 'idle' | 'checking' | 'match' | 'fail' | 'invalid'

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
        const res = await apiFetch('/api/config/test-pronoun-regex', {
          method: 'POST',
          body: JSON.stringify({
            pattern,
            sample_nicknames: [nick],
            dry_run_guild: false,
          }),
        });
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
  }, [step.id, form.pronoun_regex, sampleNick]);

  const channelLabel = (cid, fallback) => {
    const ch = guildMeta.getChannel(cid);
    return ch ? ch.name : fallback;
  };

  const thresholdNum = Math.max(1, Number(form.welcome_graduation_threshold) || 50);

  return (
    <div className="space-y-4">
      <div className="bg-gray-800/95 border border-indigo-500/30 rounded-xl shadow-lg overflow-hidden">
        <div className="px-5 py-4 bg-indigo-950/50 border-b border-indigo-500/20 flex items-start justify-between gap-2">
          <div className="flex items-start gap-2.5">
            <LightBulbIcon className="h-5 w-5 text-indigo-300 shrink-0 mt-0.5" aria-hidden="true" />
            <div>
              <p className="text-[11px] uppercase tracking-wider text-indigo-300 font-semibold">
                Step {step.number} of {SETUP_STEPS.length} Guide
              </p>
              <h3 className="text-sm font-semibold text-white mt-0.5">{step.title}</h3>
            </div>
          </div>
          <span
            className={`shrink-0 inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-medium border ${
              readiness.status === 'ready'
                ? 'bg-emerald-900/60 text-emerald-200 border-emerald-700'
                : readiness.status === 'attention'
                  ? 'bg-amber-900/60 text-amber-200 border-amber-600'
                  : 'bg-gray-700 text-gray-300 border-gray-600'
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

        <div className="p-5 space-y-4">
          <p className="text-xs text-gray-200 leading-relaxed">{step.whatItDoes}</p>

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
              <p className="text-sm font-bold text-white">
                👋 Welcome to {guildMeta.guildName || 'Our Community'}!
              </p>
              <p className="text-gray-300 leading-relaxed">
                Pick your pronouns below and we&apos;ll update your server nickname and unlock all channels right away.
              </p>
              <p className="text-[11px] text-indigo-300">
                Format: {form.pronoun_format_hint?.trim() || 'Name (pronoun/pronoun)'}
              </p>
              <div className="flex flex-wrap gap-1.5 pt-1">
                {['she/her', 'he/him', 'they/them', 'she/they', '✨ Choose / Custom'].map((btn) => (
                  <span
                    key={btn}
                    className={`px-2 py-1 rounded text-[11px] font-medium ${
                      btn.includes('Custom')
                        ? 'bg-[#5865f2] text-[#ffffff]'
                        : 'bg-[#4e5058] text-[#f2f3f5]'
                    }`}
                  >
                    {btn}
                  </span>
                ))}
              </div>
              <div className="mt-2 pt-2 border-t border-[#3f4147] text-[11px] flex items-center justify-between gap-2">
                <span className="text-gray-400 truncate">Sample check: {sampleNick}</span>
                {sampleMatchState === 'checking' ? (
                  <span className="text-gray-400 font-medium shrink-0">Checking...</span>
                ) : sampleMatchState === 'match' ? (
                  <span className="text-emerald-400 font-semibold shrink-0">✓ Matches</span>
                ) : sampleMatchState === 'fail' ? (
                  <span className="text-red-400 font-semibold shrink-0">✗ Would fail</span>
                ) : sampleMatchState === 'invalid' ? (
                  <span className="text-amber-300 font-semibold shrink-0">Invalid pattern</span>
                ) : (
                  <span className="text-indigo-300 font-medium shrink-0">Click Test to check</span>
                )}
              </div>
            </DiscordFrame>
          )}

          {step.id === 'welcome' && (
            <DiscordFrame
              channelName={channelLabel(form.welcome_wagon_report_channel_id, 'welcome-wagon')}
              botName={resolvedBotName}
              botAvatarUrl={botAvatarUrl}
              accentColor="#f59e0b"
            >
              <p className="text-sm font-bold text-white">🎓 Daily Graduation Suggestions</p>
              <p className="text-gray-300">
                These New In Town members hit at least{' '}
                <strong className="text-white">{pluralize(thresholdNum, 'message')}</strong>:
              </p>
              <div className="rounded bg-[#1e1f22]/70 px-2.5 py-2 space-y-1 text-[11px]">
                <p>• <strong className="text-white">Maya (she/her)</strong> · {thresholdNum + 14} msgs</p>
                <p>• <strong className="text-white">Jordan (they/them)</strong> · {thresholdNum + 3} msgs</p>
              </div>
              <p className="text-[11px] text-gray-400">
                {form.welcome_wagon_report_channel_id
                  ? `Posted daily in #${channelLabel(form.welcome_wagon_report_channel_id, 'welcome-wagon')}.`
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
              <p className="text-sm font-bold text-white">⚠️ Member Warned (#42)</p>
              <div className="grid grid-cols-2 gap-2 text-[11px]">
                <div>
                  <span className="text-gray-400 block">Member</span>
                  <span className="text-indigo-300">@Alex (she/her)</span>
                </div>
                <div>
                  <span className="text-gray-400 block">Severity</span>
                  <span className="text-amber-300 font-semibold">YELLOW</span>
                </div>
              </div>
              <div className="rounded bg-[#1e1f22]/70 px-2.5 py-1.5 text-[11px] text-gray-300">
                Reason: Friendly reminder to keep spoilers inside spoiler tags.
              </div>
              <div className="flex items-center justify-between pt-1">
                <span className="px-2.5 py-1 rounded bg-emerald-600 text-white text-[11px] font-medium">
                  ✅ Mark Resolved
                </span>
                <span className="text-[11px] text-gray-400">
                  Flags → #{channelLabel(form.flag_alert_channel_id, 'not set')}
                </span>
              </div>
            </DiscordFrame>
          )}

          {step.id === 'leveling' && (
            <div className="space-y-2.5">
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
                accentColor={form.level_up_announcements ? '#6366f1' : '#6b7280'}
              >
                {form.level_up_announcements ? (
                  <>
                    <p className="text-sm font-bold text-white">✨ Level Up!</p>
                    <p className="text-gray-200">
                      Way to go, <span className="text-indigo-300 font-medium">@Sam (they/them)</span>!
                      You just reached <strong className="text-white">Level 5</strong>!
                    </p>
                    <p className="text-[11px] text-gray-400">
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
                  <p className="text-gray-400 italic">
                    Level-up announcements are turned off. Members still earn XP and can check /rank anytime.
                  </p>
                )}
              </DiscordFrame>
              <div className="rounded-lg bg-gray-900/80 border border-gray-700 p-3 text-[11px] text-gray-300 space-y-1">
                <p className="font-semibold text-white">
                  🌊 Busy-Awareness: <span className="capitalize text-indigo-300">{form.busy_mode || 'balanced'}</span>
                </p>
                {form.busy_mode === 'off' ? (
                  <p className="text-gray-400">
                    Full cards post regardless of channel speed. Solo screens (/rank, leaderboards) still open privately with a Share button.
                  </p>
                ) : (
                  <>
                    <p>• <strong className="text-emerald-300">Quiet:</strong> Full cards right where people chat</p>
                    <p>• <strong className="text-amber-300">Busy:</strong> Sleek 1-line auto-tidying toasts &amp; compact game recaps</p>
                    <p>• <strong className="text-rose-300">Very Busy:</strong> Silent 🎉 / 🪙 reactions on messages{form.level_up_channel_id && form.level_up_overflow_only ? ' + level-up overflow' : ''}</p>
                  </>
                )}
              </div>
            </div>
          )}

          {step.id === 'sam' && (
            <DiscordFrame
              channelName={
                form.sam_report_channel_id
                  ? channelLabel(form.sam_report_channel_id, 'channel-health-digest')
                  : 'digest-channel-not-set'
              }
              botName={resolvedBotName}
              botAvatarUrl={botAvatarUrl}
              accentColor="#10b981"
            >
              <p className="text-sm font-bold text-white">🛡️ Channel Health Summary</p>
              <p className="text-gray-300">
                Skipping{' '}
                <strong className="text-white">
                  {pluralize(form.sam_excluded_channel_ids?.length || 0, 'channel')}
                </strong>{' '}
                and{' '}
                <strong className="text-white">
                  {pluralize(form.sam_excluded_category_ids?.length || 0, 'category', 'categories')}
                </strong>
                .
              </p>
              <div className="space-y-1 text-[11px]">
                <p className="text-emerald-300">✅ #introductions · 100/100</p>
                <p className="text-amber-300">⚠️ #book-club · 85/100 (missing pins, quiet)</p>
                <p className="text-gray-400">🚫 Skipped channels won&apos;t appear here</p>
              </div>
              <p className="text-[11px] text-gray-400 pt-1">
                {form.sam_digest_cadence && form.sam_digest_cadence !== 'off'
                  ? form.sam_report_channel_id
                    ? `Automated digest (${form.sam_digest_cadence.replace('_', ' ')}) posts to #${channelLabel(form.sam_report_channel_id, 'digest')}.`
                    : `Digest schedule is "${form.sam_digest_cadence.replace('_', ' ')}" — pick a Digest Channel to enable posting.`
                  : 'Automated digest posts are off (reports still update in the dashboard).'}
              </p>
            </DiscordFrame>
          )}

          {step.id === 'ops' && (
            <div className="rounded-lg bg-gray-900/80 border border-gray-700 p-3.5 space-y-2 text-xs">
              <p className="font-semibold text-white">Dashboard Access Quick Reference</p>
              <p className="text-gray-300">
                • <strong className="text-emerald-300">Welcome Wagon:</strong> Overview, Members (view &amp; graduate New In Town), Welcome Wagon, Channel Health, Community Q&amp;A (view), Suggestion Box (view), Community &amp; Games, Goose Events (view), and Roles &amp; Permissions (read-only)
              </p>
              <p className="text-gray-300">
                • <strong className="text-amber-300">Moderators:</strong> Everything above (except Welcome Wagon unless also assigned), plus Member Dossiers &amp; Bulk Roles, Flags &amp; Moderation, Automod &amp; Raid Shield, Ask a Mod, and Q&amp;A / Suggestion Box moderation
              </p>
              <p className="text-gray-300">
                • <strong className="text-indigo-300">Admins:</strong> Full access to every section, plus Supporters &amp; Donations, Privacy &amp; Data Requests, Roles &amp; Permissions editing, Goose/Q&amp;A/Suggestion settings, XP/Tomato adjustments, Setup &amp; Settings, Sessions, Commands &amp; Backups
              </p>
            </div>
          )}

          <div className="rounded-lg bg-emerald-950/40 border border-emerald-700/40 p-3 text-xs text-emerald-100/90 flex items-start gap-2">
            <ShieldCheckIcon className="h-4 w-4 text-emerald-400 shrink-0 mt-0.5" aria-hidden="true" />
            <span className="leading-relaxed">{step.safetyNote}</span>
          </div>
        </div>
      </div>
    </div>
  );
}

export default DiscordPreviewCard;
